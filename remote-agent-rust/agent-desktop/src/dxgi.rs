//! Spike DXGI + encode de hardware (issue #34).
//!
//! Direção definida pelo Natan (2026-12-26): captura DXGI e encode de
//! hardware são o caminho **nativo e sempre ativo** do agent, com
//! fallback automático em cadeia (DXGI → GDI → xcap; H.264 hardware
//! com device manager → hardware sem manager → H.264 software →
//! JPEG SIMD) quando o hardware não suportar. Não é um "modo game":
//! a ideia futura de modo game (otimizar o PC pro jogo + biblioteca de
//! jogos no client) é outra feature, fora daqui.
//!
//! Neste spike, atrás de `ORBITA_DXGI=1`: captura Desktop
//! Duplication preferida e cadeia de encoders H.264 direta via
//! IMFTransform entregando Annex-B pra track de vídeo WebRTC
//! (medido no notebook: captura bruta 2–17 ms, mas o encode JPEG
//! de 18–42 ms virou o teto em vídeo). `ORBITA_DXGI_ENCODE=1`
//! sozinho roda a mesma cadeia em modo bench (mede e descarta,
//! tiles JPEG entregues). Qualquer falha aqui devolve o controle
//! pro GDI/tiles na mesma volta, sem derrubar a sessão.

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

fn wide_to_string(wide: &[u16]) -> String {
    let end = wide.iter().position(|c| *c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}

fn hr_text(error: &windows::core::Error) -> String {
    format!("HRESULT=0x{:08X} ({error})", error.code().0 as u32)
}

fn stage_error(stage: &str, error: &windows::core::Error) -> String {
    format!("etapa={stage} {}", hr_text(error))
}

/// COM da thread de captura/sessão. Media Foundation e o MFT
/// assíncrono trabalham com objetos COM e filas próprias; a thread
/// que cria o encoder precisa estar inicializada explicitamente.
/// Se outro componente já escolheu STA nesta thread, registramos e
/// seguimos no apartamento existente em vez de derrubar a sessão.
pub struct ComGuard {
    initialized: bool,
    pub diagnostic: Option<String>,
}

impl ComGuard {
    pub fn new() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Self {
                initialized: true,
                diagnostic: None,
            }
        } else {
            Self {
                initialized: false,
                diagnostic: Some(format!(
                    "[dxgi] CoInitializeEx(MTA) etapa=com-init HRESULT=0x{:08X} ({hr}); seguindo no apartamento COM atual",
                    hr.0 as u32
                )),
            }
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe { CoUninitialize() };
        }
    }
}

/// Sondagem completa, só leitura + criação temporária da duplicação:
/// adaptadores, saídas, Desktop Duplication disponível e encoders
/// Media Foundation (H.264 primeiro, HEVC como bônus). É o log que
/// diz o teto real do notebook antes de qualquer compromisso.
pub fn probe() -> Vec<String> {
    let mut lines = Vec::new();
    unsafe {
        let factory: IDXGIFactory1 = match CreateDXGIFactory1() {
            Ok(f) => f,
            Err(e) => {
                lines.push(format!("[dxgi] sondagem: CreateDXGIFactory1 falhou: {e}"));
                lines.extend(probe_encoders());
                return lines;
            }
        };
        let mut adapter_index = 0;
        loop {
            let adapter: IDXGIAdapter1 = match factory.EnumAdapters1(adapter_index) {
                Ok(a) => a,
                Err(_) => break,
            };
            adapter_index += 1;
            let desc = adapter.GetDesc1().ok();
            let name = desc
                .as_ref()
                .map(|d| wide_to_string(&d.Description))
                .unwrap_or_else(|| "?".into());
            let vram_mb = desc
                .as_ref()
                .map(|d| d.DedicatedVideoMemory / (1024 * 1024))
                .unwrap_or(0);
            lines.push(format!(
                "[dxgi] adaptador {}: {name} (VRAM dedicada {vram_mb} MB)",
                adapter_index - 1
            ));
            let mut output_index = 0;
            loop {
                let output = match adapter.EnumOutputs(output_index) {
                    Ok(o) => o,
                    Err(_) => break,
                };
                output_index += 1;
                let Ok(output1) = output.cast::<IDXGIOutput1>() else {
                    lines.push(format!(
                        "[dxgi]   saída {}: sem IDXGIOutput1 (sem duplicação)",
                        output_index - 1
                    ));
                    continue;
                };
                let (attached, coords) = match output1.GetDesc() {
                    Ok(d) => (
                        d.AttachedToDesktop.as_bool(),
                        format!(
                            "{}x{}",
                            d.DesktopCoordinates.right - d.DesktopCoordinates.left,
                            d.DesktopCoordinates.bottom - d.DesktopCoordinates.top
                        ),
                    ),
                    Err(_) => (false, "?".into()),
                };
                // Tenta criar a duplicação de verdade (e solta): é a
                // única prova de que o Desktop Duplication abre aqui.
                let dup = create_device(&adapter).and_then(|(device, _)| {
                    output1.DuplicateOutput(&device).map_err(|e| e.to_string())
                });
                match dup {
                    Ok(duplication) => {
                        let d = duplication.GetDesc();
                        lines.push(format!(
                            "[dxgi]   saída {}: {coords}, anexada={attached}, duplicação OK ({}x{}, imagem em memória do sistema={})",
                            output_index - 1,
                            d.ModeDesc.Width,
                            d.ModeDesc.Height,
                            d.DesktopImageInSystemMemory.as_bool()
                        ));
                    }
                    Err(e) => lines.push(format!(
                        "[dxgi]   saída {}: {coords}, anexada={attached}, duplicação indisponível: {e}",
                        output_index - 1
                    )),
                }
            }
        }
        if adapter_index == 0 {
            lines.push("[dxgi] sondagem: nenhum adaptador DXGI".into());
        }
    }
    lines.extend(probe_encoders());
    lines
}

fn create_device(adapter: &IDXGIAdapter1) -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    unsafe {
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        let levels = [
            D3D_FEATURE_LEVEL_11_1,
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_0,
        ];
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            None,
            // VIDEO_SUPPORT é necessário para o mesmo device da
            // duplicação poder ser entregue ao encoder de hardware
            // via IMFDXGIDeviceManager. Sem ele, o Quick Sync pode
            // recusar a configuração de vídeo mesmo com a captura
            // DXGI funcionando.
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .map_err(|e| stage_error("D3D11CreateDevice", &e))?;
        match (device, context) {
            (Some(d), Some(c)) => {
                // O MFT assíncrono pode tocar o device a partir das
                // threads do Media Foundation enquanto a captura usa
                // o contexto imediato nesta thread.
                if let Ok(multithread) = d.cast::<ID3D11Multithread>() {
                    let _ = multithread.SetMultithreadProtected(true);
                }
                Ok((d, c))
            }
            _ => Err("etapa=D3D11CreateDevice sem device/contexto".into()),
        }
    }
}

pub enum DxgiOutcome {
    /// Frame novo copiado pra `out` (BGRA, tamanho do preset).
    Frame,
    /// Nada mudou desde o último frame (timeout do AcquireNextFrame):
    /// o chamador reaproveita o frame anterior — tela parada custa ~0.
    NoChange,
    /// Falha (access lost em UAC/lock/troca de resolução etc.):
    /// chamador cai pro GDI nesta volta e tenta recriar depois.
    Failed(String),
}

/// Captura Desktop Duplication já reduzida pro tamanho do preset.
/// A cópia pra CPU é inevitável enquanto o encode é JPEG em CPU;
/// quando o H.264 de hardware virar o caminho, a textura fica na GPU.
pub struct DxgiCapture {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    staging: Option<ID3D11Texture2D>,
    staging_size: (u32, u32),
    dst_w: u32,
    dst_h: u32,
    pub source_size: (u32, u32),
}

impl DxgiCapture {
    pub fn new(dst_w: u32, dst_h: u32) -> Result<Self, String> {
        unsafe {
            let factory: IDXGIFactory1 =
                CreateDXGIFactory1().map_err(|e| format!("CreateDXGIFactory1: {e}"))?;
            let mut last_error = "nenhuma saída com duplicação".to_string();
            let mut adapter_index = 0;
            loop {
                let adapter = match factory.EnumAdapters1(adapter_index) {
                    Ok(a) => a,
                    Err(_) => break,
                };
                adapter_index += 1;
                let mut output_index = 0;
                loop {
                    let output = match adapter.EnumOutputs(output_index) {
                        Ok(o) => o,
                        Err(_) => break,
                    };
                    output_index += 1;
                    let Ok(output1) = output.cast::<IDXGIOutput1>() else {
                        continue;
                    };
                    if let Ok(desc) = output1.GetDesc() {
                        if !desc.AttachedToDesktop.as_bool() {
                            continue;
                        }
                    }
                    let (device, context) = match create_device(&adapter) {
                        Ok(pair) => pair,
                        Err(e) => {
                            last_error = e;
                            continue;
                        }
                    };
                    match output1.DuplicateOutput(&device) {
                        Ok(duplication) => {
                            let desc = duplication.GetDesc();
                            if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY {
                                last_error = "saída rotacionada (fallback GDI)".into();
                                continue;
                            }
                            return Ok(Self {
                                device,
                                context,
                                duplication,
                                staging: None,
                                staging_size: (0, 0),
                                dst_w,
                                dst_h,
                                source_size: (desc.ModeDesc.Width, desc.ModeDesc.Height),
                            });
                        }
                        Err(e) => last_error = format!("DuplicateOutput: {e}"),
                    }
                }
            }
            Err(last_error)
        }
    }

    /// Device da duplicação, para a primeira tentativa do encoder
    /// compartilhar exatamente o mesmo adaptador/contexto D3D11 via
    /// `IMFDXGIDeviceManager`.
    pub fn device(&self) -> ID3D11Device {
        self.device.clone()
    }

    fn ensure_staging(&mut self, width: u32, height: u32) -> Result<(), String> {
        if self.staging.is_some() && self.staging_size == (width, height) {
            return Ok(());
        }
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut texture: Option<ID3D11Texture2D> = None;
            self.device
                .CreateTexture2D(&desc, None, Some(&mut texture))
                .map_err(|e| format!("CreateTexture2D staging: {e}"))?;
            self.staging = texture;
            self.staging_size = (width, height);
            Ok(())
        }
    }

    pub fn capture(&mut self, out: &mut Vec<u8>) -> DxgiOutcome {
        unsafe {
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            match self
                .duplication
                .AcquireNextFrame(0, &mut frame_info, &mut resource)
            {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    return DxgiOutcome::NoChange;
                }
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                    return DxgiOutcome::Failed("access lost (UAC/lock/troca de resolução)".into());
                }
                Err(e) => return DxgiOutcome::Failed(format!("AcquireNextFrame: {e}")),
            }
            let result = (|| -> Result<(), String> {
                let resource = resource.ok_or("frame sem recurso")?;
                let texture: ID3D11Texture2D = resource
                    .cast()
                    .map_err(|e| format!("recurso não é textura 2D: {e}"))?;
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                texture.GetDesc(&mut desc);
                self.source_size = (desc.Width, desc.Height);
                self.ensure_staging(desc.Width, desc.Height)?;
                let staging = self.staging.as_ref().ok_or("staging ausente")?;
                self.context.CopyResource(staging, &texture);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .map_err(|e| format!("Map staging: {e}"))?;
                // Downscale nearest BGRA pro tamanho do preset,
                // respeitando o RowPitch da textura mapeada.
                let (src_w, src_h) = (desc.Width, desc.Height);
                let pitch = mapped.RowPitch as usize;
                let src =
                    std::slice::from_raw_parts(mapped.pData as *const u8, pitch * src_h as usize);
                out.resize((self.dst_w * self.dst_h * 4) as usize, 0);
                if src_w == self.dst_w && src_h == self.dst_h {
                    for y in 0..src_h as usize {
                        let row = &src[y * pitch..y * pitch + (src_w * 4) as usize];
                        out[y * (src_w * 4) as usize..(y + 1) * (src_w * 4) as usize]
                            .copy_from_slice(row);
                    }
                } else {
                    for dy in 0..self.dst_h {
                        let sy = (dy as u64 * src_h as u64 / self.dst_h as u64) as usize;
                        let src_row = &src[sy * pitch..];
                        let dst_row = (dy * self.dst_w * 4) as usize;
                        for dx in 0..self.dst_w {
                            let sx = (dx as u64 * src_w as u64 / self.dst_w as u64) as usize;
                            out[dst_row + (dx * 4) as usize..dst_row + (dx * 4) as usize + 4]
                                .copy_from_slice(&src_row[sx * 4..sx * 4 + 4]);
                        }
                    }
                }
                self.context.Unmap(staging, 0);
                Ok(())
            })();
            let _ = self.duplication.ReleaseFrame();
            match result {
                Ok(()) => DxgiOutcome::Frame,
                Err(e) => DxgiOutcome::Failed(e),
            }
        }
    }
}

// ---------------------------------------------------------------------
// Media Foundation: sondagem de encoders + encoder H.264 de hardware
// direto via IMFTransform (issue #34).
//
// O bench anterior usava IMFSinkWriter (arquivo temporário, depois
// sink MP4 em memória) e quebrou duas vezes no notebook
// (0x80070002 no MFCreateFile, 0x80070057 no BeginWriting): o sink
// writer esconde o transform e adiciona container/mux que a gente
// não quer. Aqui o encoder é usado direto — o mesmo código mede e
// entrega Annex-B pra track de vídeo WebRTC, sem arquivo, sem
// container. Qualquer falha devolve Err e o chamador segue nos
// tiles JPEG: a sessão nunca cai por causa do encoder.
// ---------------------------------------------------------------------

use windows::core::{IUnknown, VARIANT};
use windows::Win32::Media::MediaFoundation::{
    eAVEncCommonRateControlMode_CBR, eAVEncH264VProfile_Base, CODECAPI_AVEncCommonBufferSize,
    CODECAPI_AVEncCommonLowLatency, CODECAPI_AVEncCommonMeanBitRate,
    CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVDefaultBPictureCount,
    CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode,
    ICodecAPI, IMFActivate, IMFDXGIDeviceManager, IMFMediaEventGenerator, IMFMediaType,
    IMFShutdown, IMFTransform, MEError, METransformDrainComplete, METransformHaveOutput,
    METransformMarker, METransformNeedInput, MFCreateAlignedMemoryBuffer,
    MFCreateDXGIDeviceManager, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFMediaType_Video, MFNominalRange_16_235, MFSampleExtension_CleanPoint, MFStartup, MFTEnumEx,
    MFT_FRIENDLY_NAME_Attribute, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12,
    MFVideoTransferMatrix_BT601, MFSTARTUP_FULL, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG,
    MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
    MFT_MESSAGE_NOTIFY_END_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_DATA_BUFFER_FORMAT_CHANGE,
    MFT_OUTPUT_DATA_BUFFER_INCOMPLETE, MFT_OUTPUT_DATA_BUFFER_NO_SAMPLE,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_REGISTER_TYPE_INFO, MF_EVENT_FLAG_NO_WAIT, MF_EVENT_MFT_INPUT_STREAM_ID, MF_E_NOTACCEPTING,
    MF_E_NO_EVENTS_AVAILABLE, MF_E_NO_MORE_TYPES, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_STREAM_CHANGE, MF_LOW_LATENCY, MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_AVG_BITRATE,
    MF_MT_COMPRESSED, MF_MT_DEFAULT_STRIDE, MF_MT_FIXED_SIZE_SAMPLES, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE,
    MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SAMPLE_SIZE, MF_MT_SUBTYPE,
    MF_MT_VIDEO_LEVEL, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_YUV_MATRIX, MF_SA_D3D11_AWARE,
    MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
};
fn mf_startup() -> Result<(), String> {
    static STARTED: std::sync::Once = std::sync::Once::new();
    let mut result = Ok(());
    STARTED.call_once(|| unsafe {
        result = MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(|e| format!("MFStartup: {e}"));
    });
    result
}

/// Enumera os IMFActivate de encoder de vídeo pro subtipo pedido.
/// Quem chama é dono do array (liberar com CoTaskMemFree depois de
/// tomar os itens que interessam).
fn enum_encoder_activates(subtype: windows::core::GUID, hardware: bool) -> Vec<IMFActivate> {
    unsafe {
        if mf_startup().is_err() {
            return Vec::new();
        }
        let output = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: subtype,
        };
        let flags = if hardware {
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER
        } else {
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER
        };
        let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count: u32 = 0;
        if MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG(flags.0),
            None,
            Some(&output),
            &mut activates,
            &mut count,
        )
        .is_err()
            || activates.is_null()
        {
            return Vec::new();
        }
        let mut taken = Vec::new();
        for i in 0..count as isize {
            if let Some(activate) = (*activates.offset(i)).take() {
                taken.push(activate);
            }
        }
        windows::Win32::System::Com::CoTaskMemFree(Some(activates as *const _));
        taken
    }
}

fn activate_name(activate: &IMFActivate) -> String {
    unsafe {
        let mut buf = [0u16; 256];
        match activate.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, None) {
            Ok(()) => wide_to_string(&buf),
            Err(_) => "(sem nome)".into(),
        }
    }
}

fn probe_encoders() -> Vec<String> {
    let mut lines = Vec::new();
    for (label, subtype) in [("H.264", MFVideoFormat_H264), ("HEVC", MFVideoFormat_HEVC)] {
        for (kind, hardware) in [("hardware", true), ("software", false)] {
            let names: Vec<String> = enum_encoder_activates(subtype, hardware)
                .iter()
                .map(activate_name)
                .collect();
            lines.push(format!(
                "[dxgi] encoders {label} {kind}: {}",
                if names.is_empty() {
                    "nenhum".into()
                } else {
                    names.join(", ")
                }
            ));
        }
    }
    lines
}

/// Um frame H.264 pronto pra track: Annex-B (start codes), com
/// SPS/PPS na frente quando é keyframe.
pub struct EncodedFrame {
    pub data: Vec<u8>,
    pub keyframe: bool,
    /// Conversão NV12 + espera/encode + drenagem, em ms.
    pub ms: f64,
    pub hardware: bool,
}

#[derive(Clone, Copy)]
struct AttemptSpec {
    label: &'static str,
    hardware: bool,
    use_d3d_manager: bool,
}

/// Cadeia pedida para diagnosticar o Quick Sync sem prender a sessão
/// a uma única topologia. A falha original não era falta de manager:
/// o código chamava `ProcessOutput` sem `METransformHaveOutput`, o
/// que o modelo assíncrono define como `E_UNEXPECTED` (0x8000FFFF).
/// Mesmo corrigido o protocolo, mantemos as três tentativas porque
/// drivers Intel variam entre manager D3D11 e memória do sistema.
const ENCODER_ATTEMPTS: [AttemptSpec; 3] = [
    AttemptSpec {
        label: "1/3 hardware com IMFDXGIDeviceManager",
        hardware: true,
        use_d3d_manager: true,
    },
    AttemptSpec {
        label: "2/3 hardware sem device manager (NV12 em memória do sistema)",
        hardware: true,
        use_d3d_manager: false,
    },
    AttemptSpec {
        label: "3/3 H.264 software",
        hardware: false,
        use_d3d_manager: false,
    },
];

/// Encoder H.264 com fallback entre topologias. Construção ou encode
/// falhando numa tentativa avança para a próxima e reapresenta o
/// mesmo frame; só devolve `Err` quando todas falham, caso em que o
/// chamador segue nos tiles JPEG sem derrubar a sessão.
pub struct H264EncoderChain {
    width: u32,
    height: u32,
    bitrate: u32,
    fps: u32,
    device: Option<ID3D11Device>,
    device_source: String,
    attempt_index: usize,
    current: Option<MftH264Encoder>,
    diagnostics: Vec<String>,
    failures: Vec<String>,
    nv12: Vec<u8>,
    force_next_keyframe: bool,
}

impl H264EncoderChain {
    pub fn new(
        width: u32,
        height: u32,
        bitrate: u32,
        fps: u32,
        device: Option<ID3D11Device>,
        device_source: impl Into<String>,
    ) -> Self {
        // NV12 pede dimensões pares.
        let width = width & !1;
        let height = height & !1;
        let mut chain = Self {
            width,
            height,
            bitrate,
            fps: fps.max(1),
            device,
            device_source: device_source.into(),
            attempt_index: 0,
            current: None,
            diagnostics: Vec::new(),
            failures: Vec::new(),
            nv12: Vec::new(),
            force_next_keyframe: true,
        };
        if width == 0 || height == 0 {
            chain.failures.push(
                "etapa=validar-dimensões NV12 exige largura/altura pares maiores que zero".into(),
            );
            chain.attempt_index = ENCODER_ATTEMPTS.len();
        } else {
            chain.ensure_current();
        }
        chain
    }

    pub fn is_available(&self) -> bool {
        self.current.is_some()
    }

    pub fn description(&self) -> Option<String> {
        self.current.as_ref().map(|encoder| {
            format!(
                "{} — {} ({})",
                encoder.spec.label,
                encoder.name,
                if encoder.events.is_some() {
                    "MFT assíncrono"
                } else {
                    "MFT síncrono"
                }
            )
        })
    }

    pub fn take_diagnostics(&mut self) -> Vec<String> {
        std::mem::take(&mut self.diagnostics)
    }

    pub fn failure_summary(&self) -> String {
        if self.failures.is_empty() {
            "nenhuma tentativa H.264 disponível".into()
        } else {
            self.failures.join(" | ")
        }
    }

    fn ensure_current(&mut self) {
        while self.current.is_none() && self.attempt_index < ENCODER_ATTEMPTS.len() {
            let spec = ENCODER_ATTEMPTS[self.attempt_index];
            self.diagnostics.push(format!(
                "[dxgi] encoder H.264 tentativa {}: iniciando ({}x{}, {} bps, {} fps)",
                spec.label, self.width, self.height, self.bitrate, self.fps
            ));
            match MftH264Encoder::new(
                spec,
                self.width,
                self.height,
                self.bitrate,
                self.fps,
                self.device.clone(),
                &self.device_source,
            ) {
                Ok(mut encoder) => {
                    self.diagnostics.extend(encoder.take_diagnostics());
                    self.diagnostics.push(format!(
                        "[dxgi] encoder H.264 tentativa {}: ativa — {} ({})",
                        spec.label,
                        encoder.name,
                        if encoder.events.is_some() {
                            "assíncrono, créditos NeedInput/HaveOutput"
                        } else {
                            "síncrono"
                        }
                    ));
                    self.current = Some(encoder);
                }
                Err((error, diagnostics)) => {
                    self.diagnostics.extend(diagnostics);
                    self.diagnostics.push(format!(
                        "[dxgi] encoder H.264 tentativa {}: falhou na inicialização: {error}",
                        spec.label
                    ));
                    self.failures.push(format!("{}: {error}", spec.label));
                    self.attempt_index += 1;
                    if self.attempt_index < ENCODER_ATTEMPTS.len() {
                        self.diagnostics.push(format!(
                            "[dxgi] encoder H.264: tentando {}",
                            ENCODER_ATTEMPTS[self.attempt_index].label
                        ));
                    }
                }
            }
        }
    }

    /// Encoda um frame BGRA/RGBA. `Ok(None)` significa encoder vivo
    /// aguardando crédito/saída (frame atual descartado para não
    /// acumular latência); a próxima chamada coleta a saída anterior
    /// e/ou alimenta um frame novo. Falha de uma tentativa reapresenta
    /// este mesmo frame na próxima, sempre forçando keyframe.
    pub fn encode(
        &mut self,
        frame: &[u8],
        frame_width: u32,
        bgra: bool,
        force_keyframe: bool,
    ) -> Result<Option<EncodedFrame>, String> {
        let started = std::time::Instant::now();
        let stride = frame_width as usize * 4;
        let needed = stride
            .saturating_mul(self.height.saturating_sub(1) as usize)
            .saturating_add(self.width as usize * 4);
        if frame_width < self.width || frame.len() < needed {
            return Err(format!(
                "etapa=validar-frame frame {}x{} com {} bytes, esperado pelo menos {needed}",
                frame_width,
                self.height,
                frame.len()
            ));
        }
        bgra_to_nv12(
            frame,
            frame_width,
            self.width,
            self.height,
            bgra,
            &mut self.nv12,
        );

        let mut force = force_keyframe || self.force_next_keyframe;
        loop {
            self.ensure_current();
            let Some(mut encoder) = self.current.take() else {
                return Err(self.failure_summary());
            };
            let spec = encoder.spec;
            let result = encoder.encode_nv12(&self.nv12, force);
            self.diagnostics.extend(encoder.take_diagnostics());
            match result {
                Ok(Some(mut encoded)) => {
                    encoded.ms = started.elapsed().as_secs_f64() * 1000.0;
                    self.force_next_keyframe = false;
                    self.current = Some(encoder);
                    return Ok(Some(encoded));
                }
                Ok(None) => {
                    self.current = Some(encoder);
                    return Ok(None);
                }
                Err(error) => {
                    self.diagnostics.push(format!(
                        "[dxgi] encoder H.264 tentativa {}: falhou no encode: {error}",
                        spec.label
                    ));
                    self.failures.push(format!("{}: {error}", spec.label));
                    drop(encoder);
                    self.attempt_index += 1;
                    self.force_next_keyframe = true;
                    force = true;
                    if self.attempt_index >= ENCODER_ATTEMPTS.len() {
                        self.diagnostics.push(
                            "[dxgi] encoder H.264: todas as tentativas falharam; voltando pros tiles JPEG"
                                .into(),
                        );
                        return Err(self.failure_summary());
                    }
                    self.diagnostics.push(format!(
                        "[dxgi] encoder H.264: tentando {} com o mesmo frame",
                        ENCODER_ATTEMPTS[self.attempt_index].label
                    ));
                }
            }
        }
    }
}

impl H264EncoderChain {
    pub fn has_pending_output(&self) -> bool {
        self.current
            .as_ref()
            .map(|encoder| encoder.submitted_frames > encoder.delivered_frames)
            .unwrap_or(false)
    }

    /// Coleta saída já submetida sem alimentar frame novo. Usado
    /// quando a tela para: sem isto, um encoder com um frame de
    /// atraso deixaria a última mudança fora da track até o próximo
    /// movimento/keyframe.
    pub fn poll_output(&mut self) -> Result<Option<EncodedFrame>, String> {
        self.ensure_current();
        let Some(mut encoder) = self.current.take() else {
            return Err(self.failure_summary());
        };
        let spec = encoder.spec;
        let result = encoder.poll_output();
        self.diagnostics.extend(encoder.take_diagnostics());
        match result {
            Ok(frame) => {
                if frame.is_some() {
                    self.force_next_keyframe = false;
                }
                self.current = Some(encoder);
                Ok(frame)
            }
            Err(error) => {
                self.diagnostics.push(format!(
                    "[dxgi] encoder H.264 tentativa {}: falhou ao coletar saída pendente: {error}",
                    spec.label
                ));
                self.failures.push(format!("{}: {error}", spec.label));
                drop(encoder);
                self.attempt_index += 1;
                self.force_next_keyframe = true;
                self.ensure_current();
                if self.current.is_some() {
                    self.diagnostics.push(
                        "[dxgi] encoder H.264: próxima tentativa entra no próximo frame com keyframe"
                            .into(),
                    );
                    Ok(None)
                } else {
                    Err(self.failure_summary())
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WaitFor {
    None,
    AnyCredit,
    OutputCredit,
}

enum FeedResult {
    Accepted,
    NotAccepting,
}

enum OutputOnce {
    Sample {
        data: Vec<u8>,
        keyframe: bool,
        incomplete: bool,
    },
    NoSample,
    NeedMoreInput,
    StreamChange,
}

/// Um IMFTransform H.264 concreto (hardware ou software).
///
/// Protocolo assíncrono, sem atalhos:
/// - `START_OF_STREAM` antes de esperar qualquer evento;
/// - `ProcessInput` somente consumindo um `METransformNeedInput`;
/// - `ProcessOutput` somente consumindo um `METransformHaveOutput`
///   (exceto continuação explicitamente marcada `INCOMPLETE`).
///
/// Chamar `ProcessOutput` fora disso retorna `E_UNEXPECTED`, que era
/// exatamente o 0x8000FFFF visto no notebook.
struct MftH264Encoder {
    spec: AttemptSpec,
    transform: IMFTransform,
    events: Option<IMFMediaEventGenerator>,
    // Mantidos vivos enquanto o MFT pode usar o device nas threads
    // do Media Foundation.
    _device_manager: Option<IMFDXGIDeviceManager>,
    _d3d_device: Option<ID3D11Device>,
    name: String,
    width: u32,
    height: u32,
    bitrate: u32,
    fps: u32,
    input_stream_id: u32,
    output_stream_id: u32,
    frame_index: i64,
    frame_duration: i64, // unidades de 100 ns
    sequence_header: Vec<u8>,
    provides_samples: bool,
    can_provide_samples: bool,
    input_buffer_size: u32,
    input_alignment: u32,
    output_buffer_size: u32,
    output_alignment: u32,
    need_input_credits: u32,
    have_output_credits: u32,
    submitted_frames: u64,
    delivered_frames: u64,
    zero_length_outputs: u64,
    first_encode_at: Option<std::time::Instant>,
    last_encode_call_at: Option<std::time::Instant>,
    first_submitted_at: Option<std::time::Instant>,
    last_output_at: Option<std::time::Instant>,
    first_output_logged: bool,
    keyframe_request_failure_logged: bool,
    unknown_event_logged: bool,
    output_events_logged: bool,
    diagnostics: Vec<String>,
}

impl MftH264Encoder {
    fn new(
        spec: AttemptSpec,
        width: u32,
        height: u32,
        bitrate: u32,
        fps: u32,
        supplied_device: Option<ID3D11Device>,
        device_source: &str,
    ) -> Result<Self, (String, Vec<String>)> {
        let mut diagnostics = Vec::new();
        let result = Self::new_inner(
            spec,
            width,
            height,
            bitrate,
            fps,
            supplied_device,
            device_source,
            &mut diagnostics,
        );
        match result {
            Ok(mut encoder) => {
                encoder.diagnostics.splice(0..0, diagnostics);
                Ok(encoder)
            }
            Err(error) => Err((error, diagnostics)),
        }
    }

    fn new_inner(
        spec: AttemptSpec,
        width: u32,
        height: u32,
        bitrate: u32,
        fps: u32,
        supplied_device: Option<ID3D11Device>,
        device_source: &str,
        diagnostics: &mut Vec<String>,
    ) -> Result<Self, String> {
        mf_startup()?;
        let activates = enum_encoder_activates(MFVideoFormat_H264, spec.hardware);
        let Some(activate) = activates.into_iter().next() else {
            return Err(format!(
                "etapa=MFTEnumEx nenhum encoder H.264 {} encontrado",
                if spec.hardware {
                    "de hardware"
                } else {
                    "software"
                }
            ));
        };
        let name = activate_name(&activate);
        diagnostics.push(format!(
            "[dxgi] encoder H.264 tentativa {}: MFTEnumEx escolheu {name:?}",
            spec.label
        ));

        unsafe {
            let transform: IMFTransform = activate
                .ActivateObject()
                .map_err(|e| stage_error("ActivateObject", &e))?;

            // Atributos decidem unlock assíncrono e se é permitido
            // enviar o device manager. Hardware MFT deve expor os
            // dois; software antigo pode não implementar atributos,
            // caso em que tratamos como síncrono sem D3D.
            let attributes = match transform.GetAttributes() {
                Ok(attributes) => Some(attributes),
                Err(e) if !spec.hardware => {
                    diagnostics.push(format!(
                        "[dxgi] encoder H.264 tentativa {}: GetAttributes indisponível ({}); assumindo MFT síncrono",
                        spec.label,
                        hr_text(&e)
                    ));
                    None
                }
                Err(e) => return Err(stage_error("GetAttributes", &e)),
            };
            let is_async = attributes
                .as_ref()
                .and_then(|attrs| attrs.GetUINT32(&MF_TRANSFORM_ASYNC).ok())
                .map(|value| value != 0)
                .unwrap_or(false);
            let d3d11_aware = attributes
                .as_ref()
                .and_then(|attrs| attrs.GetUINT32(&MF_SA_D3D11_AWARE).ok())
                .map(|value| value != 0)
                .unwrap_or(false);
            diagnostics.push(format!(
                "[dxgi] encoder H.264 tentativa {}: MF_TRANSFORM_ASYNC={} MF_SA_D3D11_AWARE={}",
                spec.label, is_async as u32, d3d11_aware as u32
            ));

            let mut events = None;
            if is_async {
                let Some(attributes) = attributes.as_ref() else {
                    return Err("etapa=async-unlock MFT assíncrono sem IMFAttributes".into());
                };
                attributes
                    .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                    .map_err(|e| stage_error("MF_TRANSFORM_ASYNC_UNLOCK", &e))?;
                diagnostics.push(format!(
                    "[dxgi] encoder H.264 tentativa {}: etapa=async-unlock ok",
                    spec.label
                ));
                events = Some(
                    transform
                        .cast::<IMFMediaEventGenerator>()
                        .map_err(|e| stage_error("QueryInterface-IMFMediaEventGenerator", &e))?,
                );
            }
            if let Some(attributes) = attributes.as_ref() {
                match attributes.SetUINT32(&MF_LOW_LATENCY, 1) {
                    Ok(()) => diagnostics.push(format!(
                        "[dxgi] encoder H.264 tentativa {}: etapa=MF_LOW_LATENCY ok",
                        spec.label
                    )),
                    Err(e) => diagnostics.push(format!(
                        "[dxgi] encoder H.264 tentativa {}: etapa=MF_LOW_LATENCY recusado ({})",
                        spec.label,
                        hr_text(&e)
                    )),
                }
            }

            let (input_stream_id, output_stream_id) =
                Self::stream_ids(&transform, spec, diagnostics)?;

            // Device manager antes da negociação de tipos e do
            // streaming, somente se o MFT declarou D3D11-aware.
            let mut device_manager = None;
            let mut d3d_device = None;
            if spec.use_d3d_manager {
                if !d3d11_aware {
                    return Err(
                        "etapa=d3d11-aware MF_SA_D3D11_AWARE=0; não enviar MFT_MESSAGE_SET_D3D_MANAGER"
                            .into(),
                    );
                }
                let (device, source) = match supplied_device {
                    Some(device) => (device, device_source.to_string()),
                    None => create_encoder_device()?,
                };
                let multithread = device
                    .cast::<ID3D11Multithread>()
                    .map_err(|e| stage_error("QueryInterface-ID3D11Multithread", &e))?;
                let _ = multithread.SetMultithreadProtected(true);
                let mut reset_token = 0u32;
                let mut manager: Option<IMFDXGIDeviceManager> = None;
                MFCreateDXGIDeviceManager(&mut reset_token, &mut manager)
                    .map_err(|e| stage_error("MFCreateDXGIDeviceManager", &e))?;
                let manager = manager
                    .ok_or("etapa=MFCreateDXGIDeviceManager retornou manager nulo".to_string())?;
                let unknown = device
                    .cast::<IUnknown>()
                    .map_err(|e| stage_error("QueryInterface-IUnknown-device", &e))?;
                manager
                    .ResetDevice(&unknown, reset_token)
                    .map_err(|e| stage_error("IMFDXGIDeviceManager-ResetDevice", &e))?;
                transform
                    .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
                    .map_err(|e| stage_error("MFT_MESSAGE_SET_D3D_MANAGER", &e))?;
                diagnostics.push(format!(
                    "[dxgi] encoder H.264 tentativa {}: etapa=device-manager ok ({source}; VIDEO_SUPPORT + multithread protected)",
                    spec.label
                ));
                device_manager = Some(manager);
                d3d_device = Some(device);
            }

            // ICodecAPI antes dos tipos: várias propriedades de
            // encoder só são honradas nessa ordem.
            diagnostics.extend(Self::configure_codec_api(&transform, spec, bitrate, fps));

            Self::negotiate_output_type(
                &transform,
                output_stream_id,
                spec,
                width,
                height,
                bitrate,
                fps,
                diagnostics,
            )?;
            Self::negotiate_input_type(
                &transform,
                input_stream_id,
                spec,
                width,
                height,
                fps,
                diagnostics,
            )?;

            if let Ok(current) = transform.GetOutputCurrentType(output_stream_id) {
                diagnostics.push(format!(
                    "[dxgi] encoder H.264 tentativa {}: tipo de saída vigente {}",
                    spec.label,
                    describe_media_type(&current)
                ));
            }
            if let Ok(current) = transform.GetInputCurrentType(input_stream_id) {
                diagnostics.push(format!(
                    "[dxgi] encoder H.264 tentativa {}: tipo de entrada vigente {}",
                    spec.label,
                    describe_media_type(&current)
                ));
            }

            let mut input_info = Default::default();
            transform
                .GetInputStreamInfo(input_stream_id, &mut input_info)
                .map_err(|e| stage_error("GetInputStreamInfo", &e))?;
            let output_info = transform
                .GetOutputStreamInfo(output_stream_id)
                .map_err(|e| stage_error("GetOutputStreamInfo", &e))?;
            let provides_samples =
                output_info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
            let can_provide_samples =
                output_info.dwFlags & MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32 != 0;
            let nv12_size = width * height * 3 / 2;
            let input_buffer_size = input_info.cbSize.max(nv12_size);
            let output_buffer_size = if output_info.cbSize > 0 {
                output_info.cbSize
            } else {
                // Sem cbSize informado, folga pra um keyframe 1080p não
                // estourar o buffer alocado pelo cliente.
                width * height
            };
            diagnostics.push(format!(
                "[dxgi] encoder H.264 tentativa {}: streams entrada={} saída={}; input flags=0x{:X} cbSize={} cbAlignment={} buffer={}; output flags=0x{:X} providesSamples={} canProvideSamples={} cbSize={} cbAlignment={} buffer={}",
                spec.label,
                input_stream_id,
                output_stream_id,
                input_info.dwFlags,
                input_info.cbSize,
                input_info.cbAlignment,
                input_buffer_size,
                output_info.dwFlags,
                provides_samples,
                can_provide_samples,
                output_info.cbSize,
                output_info.cbAlignment,
                output_buffer_size
            ));
            if !provides_samples && !can_provide_samples {
                diagnostics.push(format!(
                    "[dxgi] encoder H.264 tentativa {}: aviso: output sem PROVIDES_SAMPLES/CAN_PROVIDE_SAMPLES; alocando amostra do cliente mesmo assim",
                    spec.label
                ));
            }

            let sequence_header = Self::read_sequence_header(&transform, output_stream_id);
            diagnostics.push(format!(
                "[dxgi] encoder H.264 tentativa {}: MF_MT_MPEG_SEQUENCE_HEADER {} bytes",
                spec.label,
                sequence_header.len()
            ));

            // BEGIN_STREAMING prepara recursos; START_OF_STREAM é o
            // que autoriza o MFT assíncrono a enviar NeedInput.
            // Sem o segundo, não existe crédito válido de entrada.
            match transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0) {
                Ok(()) => diagnostics.push(format!(
                    "[dxgi] encoder H.264 tentativa {}: etapa=BEGIN_STREAMING ok",
                    spec.label
                )),
                Err(e) if is_async => {
                    return Err(stage_error("MFT_MESSAGE_NOTIFY_BEGIN_STREAMING", &e));
                }
                Err(e) => diagnostics.push(format!(
                    "[dxgi] encoder H.264 tentativa {}: etapa=BEGIN_STREAMING recusado no MFT síncrono ({})",
                    spec.label,
                    hr_text(&e)
                )),
            }
            match transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0) {
                Ok(()) => diagnostics.push(format!(
                    "[dxgi] encoder H.264 tentativa {}: etapa=START_OF_STREAM ok",
                    spec.label
                )),
                Err(e) if is_async => {
                    return Err(stage_error("MFT_MESSAGE_NOTIFY_START_OF_STREAM", &e));
                }
                Err(e) => diagnostics.push(format!(
                    "[dxgi] encoder H.264 tentativa {}: etapa=START_OF_STREAM recusado no MFT síncrono ({})",
                    spec.label,
                    hr_text(&e)
                )),
            }

            Ok(Self {
                spec,
                transform,
                events,
                _device_manager: device_manager,
                _d3d_device: d3d_device,
                name,
                width,
                height,
                bitrate,
                fps,
                input_stream_id,
                output_stream_id,
                frame_index: 0,
                frame_duration: 10_000_000 / fps.max(1) as i64,
                sequence_header,
                provides_samples,
                can_provide_samples,
                input_buffer_size,
                input_alignment: input_info.cbAlignment,
                output_buffer_size,
                output_alignment: output_info.cbAlignment,
                need_input_credits: 0,
                have_output_credits: 0,
                submitted_frames: 0,
                delivered_frames: 0,
                zero_length_outputs: 0,
                first_encode_at: None,
                last_encode_call_at: None,
                first_submitted_at: None,
                last_output_at: None,
                first_output_logged: false,
                keyframe_request_failure_logged: false,
                unknown_event_logged: false,
                output_events_logged: false,
                diagnostics: Vec::new(),
            })
        }
    }

    fn stream_ids(
        transform: &IMFTransform,
        spec: AttemptSpec,
        diagnostics: &mut Vec<String>,
    ) -> Result<(u32, u32), String> {
        unsafe {
            let mut input_count = 0u32;
            let mut output_count = 0u32;
            transform
                .GetStreamCount(&mut input_count, &mut output_count)
                .map_err(|e| stage_error("GetStreamCount", &e))?;
            if input_count != 1 || output_count != 1 {
                return Err(format!(
                    "etapa=GetStreamCount esperado 1 entrada/1 saída, veio {input_count}/{output_count}"
                ));
            }
            let mut input_ids = [0u32; 1];
            let mut output_ids = [0u32; 1];
            match transform.GetStreamIDs(&mut input_ids, &mut output_ids) {
                Ok(()) => Ok((input_ids[0], output_ids[0])),
                Err(e) => {
                    diagnostics.push(format!(
                        "[dxgi] encoder H.264 tentativa {}: GetStreamIDs recusado ({}); assumindo IDs 0/0",
                        spec.label,
                        hr_text(&e)
                    ));
                    Ok((0, 0))
                }
            }
        }
    }

    fn configure_codec_api(
        transform: &IMFTransform,
        spec: AttemptSpec,
        bitrate: u32,
        fps: u32,
    ) -> Vec<String> {
        let codec = match transform.cast::<ICodecAPI>() {
            Ok(codec) => codec,
            Err(e) => {
                return vec![format!(
                    "[dxgi] encoder H.264 tentativa {}: ICodecAPI indisponível ({})",
                    spec.label,
                    hr_text(&e)
                )];
            }
        };
        // Buffer de rate control de aproximadamente dois frames:
        // suficiente para CBR sem transformar o encoder numa fila.
        let buffer_size = (bitrate / fps.max(1) / 8 * 2).max(16_384);
        let properties: [(&str, windows::core::GUID, VARIANT); 7] = [
            (
                "AVEncCommonRateControlMode=CBR",
                CODECAPI_AVEncCommonRateControlMode,
                VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32),
            ),
            (
                "AVEncCommonMeanBitRate",
                CODECAPI_AVEncCommonMeanBitRate,
                VARIANT::from(bitrate),
            ),
            (
                "AVEncCommonBufferSize",
                CODECAPI_AVEncCommonBufferSize,
                VARIANT::from(buffer_size),
            ),
            (
                "AVEncMPVGOPSize",
                CODECAPI_AVEncMPVGOPSize,
                VARIANT::from(fps * 10),
            ),
            (
                "AVEncMPVDefaultBPictureCount=0",
                CODECAPI_AVEncMPVDefaultBPictureCount,
                VARIANT::from(0u32),
            ),
            (
                "AVEncCommonLowLatency=true",
                CODECAPI_AVEncCommonLowLatency,
                VARIANT::from(true),
            ),
            (
                "AVLowLatencyMode=true",
                CODECAPI_AVLowLatencyMode,
                VARIANT::from(true),
            ),
        ];
        let mut results = Vec::new();
        for (label, guid, value) in properties {
            let supported = unsafe { codec.IsSupported(&guid) };
            let result = unsafe { codec.SetValue(&guid, &value) };
            match (supported, result) {
                (Ok(()), Ok(())) => results.push(format!("{label}:ok")),
                (Err(support_error), Err(set_error)) => results.push(format!(
                    "{label}:não-suportado[{}]/recusado[{}]",
                    hr_text(&support_error),
                    hr_text(&set_error)
                )),
                (_, Err(set_error)) => {
                    results.push(format!("{label}:recusado[{}]", hr_text(&set_error)))
                }
                (Err(support_error), Ok(())) => results.push(format!(
                    "{label}:ok-apos-IsSupported-recusar[{}]",
                    hr_text(&support_error)
                )),
            }
        }
        vec![format!(
            "[dxgi] encoder H.264 tentativa {}: etapa=ICodecAPI-antes-dos-tipos {}",
            spec.label,
            results.join(" ")
        )]
    }

    fn available_types(
        transform: &IMFTransform,
        stream_id: u32,
        output: bool,
        spec: AttemptSpec,
        diagnostics: &mut Vec<String>,
    ) -> Vec<IMFMediaType> {
        let mut types = Vec::new();
        for index in 0..32 {
            let result = unsafe {
                if output {
                    transform.GetOutputAvailableType(stream_id, index)
                } else {
                    transform.GetInputAvailableType(stream_id, index)
                }
            };
            match result {
                Ok(media_type) => types.push(media_type),
                Err(e) if e.code() == MF_E_NO_MORE_TYPES => break,
                Err(e) => {
                    diagnostics.push(format!(
                        "[dxgi] encoder H.264 tentativa {}: etapa={} índice={index} {}",
                        spec.label,
                        if output {
                            "GetOutputAvailableType"
                        } else {
                            "GetInputAvailableType"
                        },
                        hr_text(&e)
                    ));
                    break;
                }
            }
        }
        types
    }

    fn negotiate_output_type(
        transform: &IMFTransform,
        stream_id: u32,
        spec: AttemptSpec,
        width: u32,
        height: u32,
        bitrate: u32,
        fps: u32,
        diagnostics: &mut Vec<String>,
    ) -> Result<(), String> {
        let available = Self::available_types(transform, stream_id, true, spec, diagnostics);
        diagnostics.push(format!(
            "[dxgi] encoder H.264 tentativa {}: tipos de saída disponíveis: {}",
            spec.label,
            available
                .iter()
                .map(describe_media_type)
                .collect::<Vec<_>>()
                .join(" | ")
        ));
        let mut errors = Vec::new();
        if let Some(candidate) = available.into_iter().find(|media_type| {
            unsafe { media_type.GetGUID(&MF_MT_SUBTYPE) }.ok() == Some(MFVideoFormat_H264)
        }) {
            match Self::configure_output_type(&candidate, width, height, bitrate, fps).and_then(
                |()| unsafe {
                    transform
                        .SetOutputType(stream_id, &candidate, 0)
                        .map_err(|e| stage_error("SetOutputType-disponível", &e))
                },
            ) {
                Ok(()) => {
                    diagnostics.push(format!(
                        "[dxgi] encoder H.264 tentativa {}: etapa=SetOutputType ok (tipo disponível negociado)",
                        spec.label
                    ));
                    return Ok(());
                }
                Err(error) => errors.push(error),
            }
        } else {
            errors.push("etapa=GetOutputAvailableType nenhum subtipo H264".into());
        }

        let constructed = Self::output_type(width, height, bitrate, fps)?;
        unsafe { transform.SetOutputType(stream_id, &constructed, 0) }.map_err(|e| {
            format!(
                "{}; fallback construído: {}",
                errors.join("; "),
                stage_error("SetOutputType-construído", &e)
            )
        })?;
        diagnostics.push(format!(
            "[dxgi] encoder H.264 tentativa {}: etapa=SetOutputType ok (fallback construído após: {})",
            spec.label,
            errors.join("; ")
        ));
        Ok(())
    }

    fn negotiate_input_type(
        transform: &IMFTransform,
        stream_id: u32,
        spec: AttemptSpec,
        width: u32,
        height: u32,
        fps: u32,
        diagnostics: &mut Vec<String>,
    ) -> Result<(), String> {
        let available = Self::available_types(transform, stream_id, false, spec, diagnostics);
        diagnostics.push(format!(
            "[dxgi] encoder H.264 tentativa {}: tipos de entrada disponíveis após saída: {}",
            spec.label,
            available
                .iter()
                .map(describe_media_type)
                .collect::<Vec<_>>()
                .join(" | ")
        ));
        let mut errors = Vec::new();
        if let Some(candidate) = available.into_iter().find(|media_type| {
            unsafe { media_type.GetGUID(&MF_MT_SUBTYPE) }.ok() == Some(MFVideoFormat_NV12)
        }) {
            match Self::configure_input_type(&candidate, width, height, fps).and_then(|()| unsafe {
                transform
                    .SetInputType(stream_id, &candidate, 0)
                    .map_err(|e| stage_error("SetInputType-disponível-NV12", &e))
            }) {
                Ok(()) => {
                    diagnostics.push(format!(
                        "[dxgi] encoder H.264 tentativa {}: etapa=SetInputType ok (NV12 disponível negociado)",
                        spec.label
                    ));
                    return Ok(());
                }
                Err(error) => errors.push(error),
            }
        } else {
            errors.push("etapa=GetInputAvailableType nenhum subtipo NV12".into());
        }

        let constructed = Self::input_type(width, height, fps)?;
        unsafe { transform.SetInputType(stream_id, &constructed, 0) }.map_err(|e| {
            format!(
                "{}; fallback construído: {}",
                errors.join("; "),
                stage_error("SetInputType-construído-NV12", &e)
            )
        })?;
        diagnostics.push(format!(
            "[dxgi] encoder H.264 tentativa {}: etapa=SetInputType ok (fallback construído após: {})",
            spec.label,
            errors.join("; ")
        ));
        Ok(())
    }

    fn configure_output_type(
        output: &IMFMediaType,
        width: u32,
        height: u32,
        bitrate: u32,
        fps: u32,
    ) -> Result<(), String> {
        unsafe {
            output
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| stage_error("output-MF_MT_MAJOR_TYPE", &e))?;
            output
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .map_err(|e| stage_error("output-MF_MT_SUBTYPE", &e))?;
            output
                .SetUINT32(&MF_MT_AVG_BITRATE, bitrate)
                .map_err(|e| stage_error("output-MF_MT_AVG_BITRATE", &e))?;
            output
                .SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64)
                .map_err(|e| stage_error("output-MF_MT_FRAME_SIZE", &e))?;
            output
                .SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1)
                .map_err(|e| stage_error("output-MF_MT_FRAME_RATE", &e))?;
            output
                .SetUINT32(&MF_MT_INTERLACE_MODE, 2)
                .map_err(|e| stage_error("output-MF_MT_INTERLACE_MODE", &e))?;
            // Atributos desejáveis, mas alguns MFTs só os preenchem
            // no tipo vigente; recusar aqui não deve matar a tentativa.
            let _ = output.SetUINT32(&MF_MT_COMPRESSED, 1);
            let _ = output.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1);
            let _ = output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32);
            let _ = output.SetUINT32(&MF_MT_VIDEO_LEVEL, 41);
            Ok(())
        }
    }

    fn configure_input_type(
        input: &IMFMediaType,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Result<(), String> {
        unsafe {
            input
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| stage_error("input-MF_MT_MAJOR_TYPE", &e))?;
            input
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                .map_err(|e| stage_error("input-MF_MT_SUBTYPE", &e))?;
            input
                .SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64)
                .map_err(|e| stage_error("input-MF_MT_FRAME_SIZE", &e))?;
            input
                .SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1)
                .map_err(|e| stage_error("input-MF_MT_FRAME_RATE", &e))?;
            input
                .SetUINT32(&MF_MT_INTERLACE_MODE, 2)
                .map_err(|e| stage_error("input-MF_MT_INTERLACE_MODE", &e))?;
            input
                .SetUINT32(&MF_MT_DEFAULT_STRIDE, width)
                .map_err(|e| stage_error("input-MF_MT_DEFAULT_STRIDE", &e))?;
            input
                .SetUINT32(&MF_MT_SAMPLE_SIZE, width * height * 3 / 2)
                .map_err(|e| stage_error("input-MF_MT_SAMPLE_SIZE", &e))?;
            let _ = input.SetUINT32(&MF_MT_COMPRESSED, 0);
            let _ = input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1);
            let _ = input.SetUINT32(&MF_MT_FIXED_SIZE_SAMPLES, 1);
            let _ = input.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1);
            // A conversão BGRA→NV12 daqui é BT.601 faixa limitada.
            let _ = input.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT601.0 as u32);
            let _ = input.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
            Ok(())
        }
    }

    fn output_type(
        width: u32,
        height: u32,
        bitrate: u32,
        fps: u32,
    ) -> Result<IMFMediaType, String> {
        let output = unsafe { MFCreateMediaType() }
            .map_err(|e| stage_error("MFCreateMediaType-output", &e))?;
        Self::configure_output_type(&output, width, height, bitrate, fps)?;
        Ok(output)
    }

    fn input_type(width: u32, height: u32, fps: u32) -> Result<IMFMediaType, String> {
        let input = unsafe { MFCreateMediaType() }
            .map_err(|e| stage_error("MFCreateMediaType-input", &e))?;
        Self::configure_input_type(&input, width, height, fps)?;
        Ok(input)
    }

    fn read_sequence_header(transform: &IMFTransform, stream_id: u32) -> Vec<u8> {
        unsafe {
            let Ok(current) = transform.GetOutputCurrentType(stream_id) else {
                return Vec::new();
            };
            let Ok(len) = current.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) else {
                return Vec::new();
            };
            if len == 0 {
                return Vec::new();
            }
            let mut buf = vec![0u8; len as usize];
            match current.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut buf, None) {
                Ok(()) => to_annex_b(&buf),
                Err(_) => Vec::new(),
            }
        }
    }

    fn take_diagnostics(&mut self) -> Vec<String> {
        std::mem::take(&mut self.diagnostics)
    }

    fn encode_nv12(
        &mut self,
        nv12: &[u8],
        force_keyframe: bool,
    ) -> Result<Option<EncodedFrame>, String> {
        let started = std::time::Instant::now();
        if self
            .last_encode_call_at
            .map(|last| last.elapsed() > std::time::Duration::from_secs(1))
            .unwrap_or(true)
        {
            // Primeira chamada ou retomada após tela parada: o
            // relógio de "sem saída" começa agora, não na criação.
            self.first_encode_at = Some(started);
            if self.delivered_frames > 0 {
                self.last_output_at = Some(started);
            }
        }
        self.last_encode_call_at = Some(started);

        if force_keyframe || self.submitted_frames == 0 {
            self.request_keyframe();
        }

        let (data, keyframe) = if self.events.is_some() {
            self.encode_async(nv12, started)?
        } else {
            self.encode_sync(nv12)?
        };

        self.finalize_output(data, keyframe, started)
    }

    fn poll_output(&mut self) -> Result<Option<EncodedFrame>, String> {
        let started = std::time::Instant::now();
        if self
            .last_encode_call_at
            .map(|last| last.elapsed() > std::time::Duration::from_secs(1))
            .unwrap_or(true)
        {
            self.first_encode_at = Some(started);
            if self.delivered_frames > 0 {
                self.last_output_at = Some(started);
            }
        }
        self.last_encode_call_at = Some(started);
        let mut data = Vec::new();
        let mut keyframe = false;
        if self.events.is_some() {
            self.poll_events(None, WaitFor::None)?;
            if self.have_output_credits == 0 {
                self.poll_events(
                    Some(started + std::time::Duration::from_millis(12)),
                    WaitFor::OutputCredit,
                )?;
            }
            if self.have_output_credits > 0 {
                self.collect_outputs(&mut data, &mut keyframe)?;
            }
        } else {
            self.collect_outputs(&mut data, &mut keyframe)?;
        }
        self.finalize_output(data, keyframe, started)
    }

    fn finalize_output(
        &mut self,
        mut data: Vec<u8>,
        mut keyframe: bool,
        started: std::time::Instant,
    ) -> Result<Option<EncodedFrame>, String> {
        if data.is_empty() {
            self.check_no_progress()?;
            return Ok(None);
        }

        data = to_annex_b(&data);
        keyframe = keyframe || annex_b_has_nal(&data, 5);
        if keyframe && !annex_b_has_nal(&data, 7) {
            if self.sequence_header.is_empty() {
                self.sequence_header =
                    Self::read_sequence_header(&self.transform, self.output_stream_id);
            }
            if !self.sequence_header.is_empty() {
                let mut with_header = self.sequence_header.clone();
                with_header.extend_from_slice(&data);
                data = with_header;
            } else if !self.first_output_logged {
                self.diagnostics.push(format!(
                    "[dxgi] encoder H.264 tentativa {}: aviso: keyframe sem SPS e sem MF_MT_MPEG_SEQUENCE_HEADER",
                    self.spec.label
                ));
            }
        }
        if !self.first_output_logged {
            self.first_output_logged = true;
            self.diagnostics.push(format!(
                "[dxgi] encoder H.264 tentativa {}: primeira saída ok ({} bytes, keyframe={}, SPS={}, submetidos={}, entregues={})",
                self.spec.label,
                data.len(),
                keyframe,
                annex_b_has_nal(&data, 7),
                self.submitted_frames,
                self.delivered_frames
            ));
        }
        Ok(Some(EncodedFrame {
            data,
            keyframe,
            ms: started.elapsed().as_secs_f64() * 1000.0,
            hardware: self.spec.hardware,
        }))
    }

    fn encode_async(
        &mut self,
        nv12: &[u8],
        started: std::time::Instant,
    ) -> Result<(Vec<u8>, bool), String> {
        // Primeiro drena eventos já enfileirados. Se não há crédito
        // algum, espera pouco: bloquear a captura por um período
        // inteiro transformaria latência do encoder em queda de FPS.
        self.poll_events(None, WaitFor::None)?;
        if self.need_input_credits == 0 && self.have_output_credits == 0 {
            let wait_ms = if self.submitted_frames == 0 { 100 } else { 10 };
            self.poll_events(
                Some(started + std::time::Duration::from_millis(wait_ms)),
                WaitFor::AnyCredit,
            )?;
        }

        let mut fed = false;
        if self.need_input_credits > 0 {
            match self.feed(nv12)? {
                FeedResult::Accepted => fed = true,
                FeedResult::NotAccepting => {
                    return Err(format!(
                        "etapa=ProcessInput MF_E_NOTACCEPTING apesar de METransformNeedInput (créditos entrada restantes={}, saída={}, submetidos={}, entregues={})",
                        self.need_input_credits,
                        self.have_output_credits,
                        self.submitted_frames,
                        self.delivered_frames
                    ));
                }
            }
        }

        let mut data = Vec::new();
        let mut keyframe = false;
        let mut stream_changed = false;
        if self.have_output_credits > 0 {
            stream_changed = self.collect_outputs(&mut data, &mut keyframe)?;
        }

        // Depois de alimentar, espera curta pela saída deste frame.
        // Se ela atrasar, a próxima chamada coleta sem perder a
        // cadeia de predição. Stream change também pode gerar um
        // novo HaveOutput logo após renegociar o tipo.
        if data.is_empty() && (fed || stream_changed) {
            let wait_ms = if self.delivered_frames == 0 { 100 } else { 12 };
            self.poll_events(
                Some(std::time::Instant::now() + std::time::Duration::from_millis(wait_ms)),
                WaitFor::OutputCredit,
            )?;
            if self.have_output_credits > 0 {
                self.collect_outputs(&mut data, &mut keyframe)?;
            }
        }
        Ok((data, keyframe))
    }

    fn encode_sync(&mut self, nv12: &[u8]) -> Result<(Vec<u8>, bool), String> {
        let mut data = Vec::new();
        let mut keyframe = false;
        match self.feed(nv12)? {
            FeedResult::Accepted => {}
            FeedResult::NotAccepting => {
                self.collect_outputs(&mut data, &mut keyframe)?;
                match self.feed(nv12)? {
                    FeedResult::Accepted => {}
                    FeedResult::NotAccepting => {
                        return Err(
                            "etapa=ProcessInput MF_E_NOTACCEPTING mesmo após drenar a saída do MFT síncrono"
                                .into(),
                        );
                    }
                }
            }
        }
        self.collect_outputs(&mut data, &mut keyframe)?;
        Ok((data, keyframe))
    }

    fn check_no_progress(&self) -> Result<(), String> {
        let since = if self.delivered_frames == 0 {
            self.first_submitted_at.or(self.first_encode_at)
        } else {
            self.last_output_at
        };
        if let Some(since) = since {
            if since.elapsed() > std::time::Duration::from_secs(1) {
                return Err(format!(
                    "etapa=sem-saída nenhum frame H.264 há {:.0} ms (créditos entrada={}, saída={}, submetidos={}, entregues={}, saídas vazias={})",
                    since.elapsed().as_secs_f64() * 1000.0,
                    self.need_input_credits,
                    self.have_output_credits,
                    self.submitted_frames,
                    self.delivered_frames,
                    self.zero_length_outputs
                ));
            }
        }
        Ok(())
    }

    fn request_keyframe(&mut self) {
        unsafe {
            if let Ok(codec) = self.transform.cast::<ICodecAPI>() {
                if let Err(e) =
                    codec.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32))
                {
                    if !self.keyframe_request_failure_logged {
                        self.keyframe_request_failure_logged = true;
                        self.diagnostics.push(format!(
                            "[dxgi] encoder H.264 tentativa {}: etapa=AVEncVideoForceKeyFrame recusado ({})",
                            self.spec.label,
                            hr_text(&e)
                        ));
                    }
                }
            }
        }
    }

    fn make_input_sample(
        &self,
        nv12: &[u8],
    ) -> Result<windows::Win32::Media::MediaFoundation::IMFSample, String> {
        unsafe {
            let buffer_len = self.input_buffer_size.max(nv12.len() as u32);
            let buffer = create_aligned_buffer(buffer_len, self.input_alignment)
                .map_err(|e| stage_error("MFCreateMemoryBuffer-input", &e))?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            buffer
                .Lock(&mut ptr, None, None)
                .map_err(|e| stage_error("Lock-input-NV12", &e))?;
            if ptr.is_null() {
                let _ = buffer.Unlock();
                return Err("etapa=Lock-input-NV12 ponteiro nulo".into());
            }
            std::ptr::copy_nonoverlapping(nv12.as_ptr(), ptr, nv12.len());
            if (buffer_len as usize) > nv12.len() {
                std::ptr::write_bytes(ptr.add(nv12.len()), 0, buffer_len as usize - nv12.len());
            }
            buffer
                .Unlock()
                .map_err(|e| stage_error("Unlock-input-NV12", &e))?;
            buffer
                .SetCurrentLength(buffer_len)
                .map_err(|e| stage_error("SetCurrentLength-input", &e))?;
            let sample = MFCreateSample().map_err(|e| stage_error("MFCreateSample-input", &e))?;
            sample
                .AddBuffer(&buffer)
                .map_err(|e| stage_error("AddBuffer-input", &e))?;
            sample
                .SetSampleTime(self.frame_index * self.frame_duration)
                .map_err(|e| stage_error("SetSampleTime-input", &e))?;
            sample
                .SetSampleDuration(self.frame_duration)
                .map_err(|e| stage_error("SetSampleDuration-input", &e))?;
            Ok(sample)
        }
    }

    fn feed(&mut self, nv12: &[u8]) -> Result<FeedResult, String> {
        if self.events.is_some() {
            if self.need_input_credits == 0 {
                return Err(
                    "etapa=ProcessInput tentativa interna sem crédito METransformNeedInput".into(),
                );
            }
            self.need_input_credits -= 1;
        }
        let sample = self.make_input_sample(nv12)?;
        match unsafe {
            self.transform
                .ProcessInput(self.input_stream_id, &sample, 0)
        } {
            Ok(()) => {
                if self.first_submitted_at.is_none() {
                    self.first_submitted_at = Some(std::time::Instant::now());
                }
                self.submitted_frames += 1;
                self.frame_index += 1;
                Ok(FeedResult::Accepted)
            }
            Err(e) if e.code() == MF_E_NOTACCEPTING => Ok(FeedResult::NotAccepting),
            Err(e) => Err(format!(
                "{} (stream={}, amostra NV12={} bytes, timestamp={})",
                stage_error("ProcessInput", &e),
                self.input_stream_id,
                self.input_buffer_size.max(nv12.len() as u32),
                self.frame_index * self.frame_duration
            )),
        }
    }

    fn wait_satisfied(&self, wait_for: WaitFor) -> bool {
        match wait_for {
            WaitFor::None => false,
            WaitFor::AnyCredit => self.need_input_credits > 0 || self.have_output_credits > 0,
            WaitFor::OutputCredit => self.have_output_credits > 0,
        }
    }

    fn poll_events(
        &mut self,
        deadline: Option<std::time::Instant>,
        wait_for: WaitFor,
    ) -> Result<(), String> {
        let Some(events) = self.events.clone() else {
            return Ok(());
        };
        loop {
            if self.wait_satisfied(wait_for) {
                return Ok(());
            }
            match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(event) => {
                    let kind = unsafe { event.GetType() }
                        .map_err(|e| stage_error("IMFMediaEvent-GetType", &e))?;
                    let status = unsafe { event.GetStatus() }
                        .map_err(|e| stage_error("IMFMediaEvent-GetStatus", &e))?;
                    if status.is_err() {
                        return Err(format!(
                            "etapa=evento-MFT tipo={kind} HRESULT=0x{:08X} ({status})",
                            status.0 as u32
                        ));
                    }
                    if kind == METransformNeedInput.0 as u32 {
                        let stream_id =
                            unsafe { event.GetUINT32(&MF_EVENT_MFT_INPUT_STREAM_ID) }.ok();
                        if stream_id
                            .map(|id| id == self.input_stream_id)
                            .unwrap_or(true)
                        {
                            self.need_input_credits =
                                self.need_input_credits.saturating_add(1).min(64);
                        } else {
                            self.diagnostics.push(format!(
                                "[dxgi] encoder H.264 tentativa {}: METransformNeedInput de stream inesperado {:?} (esperado {})",
                                self.spec.label, stream_id, self.input_stream_id
                            ));
                        }
                    } else if kind == METransformHaveOutput.0 as u32 {
                        self.have_output_credits =
                            self.have_output_credits.saturating_add(1).min(64);
                    } else if kind == MEError.0 as u32 {
                        return Err(format!(
                            "etapa=evento-MFT MEError status HRESULT=0x{:08X} ({status})",
                            status.0 as u32
                        ));
                    } else if kind == METransformDrainComplete.0 as u32
                        || kind == METransformMarker.0 as u32
                    {
                        self.diagnostics.push(format!(
                            "[dxgi] encoder H.264 tentativa {}: evento MFT tipo={kind}",
                            self.spec.label
                        ));
                    } else if !self.unknown_event_logged {
                        self.unknown_event_logged = true;
                        self.diagnostics.push(format!(
                            "[dxgi] encoder H.264 tentativa {}: evento MFT desconhecido tipo={kind} status=0x{:08X}",
                            self.spec.label, status.0 as u32
                        ));
                    }
                }
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    if let Some(deadline) = deadline {
                        if std::time::Instant::now() < deadline {
                            std::thread::sleep(std::time::Duration::from_millis(1));
                            continue;
                        }
                    }
                    return Ok(());
                }
                Err(e) => return Err(stage_error("IMFMediaEventGenerator-GetEvent", &e)),
            }
        }
    }

    /// Coleta somente saídas autorizadas. No assíncrono, cada
    /// `METransformHaveOutput` autoriza um `ProcessOutput`; a única
    /// continuação sem novo evento é `INCOMPLETE`, em que a própria
    /// flag manda chamar de novo. Retorna se houve stream change.
    fn collect_outputs(&mut self, data: &mut Vec<u8>, keyframe: &mut bool) -> Result<bool, String> {
        if self.events.is_some() {
            while self.have_output_credits > 0 {
                self.have_output_credits -= 1;
                match self.process_output_once()? {
                    OutputOnce::Sample {
                        data: sample_data,
                        keyframe: sample_keyframe,
                        incomplete,
                    } => {
                        self.accept_output(data, keyframe, sample_data, sample_keyframe);
                        let mut incomplete = incomplete;
                        let mut guard = 0;
                        while incomplete && guard < 16 {
                            guard += 1;
                            match self.process_output_once()? {
                                OutputOnce::Sample {
                                    data: more,
                                    keyframe: more_keyframe,
                                    incomplete: still_incomplete,
                                } => {
                                    self.accept_output(data, keyframe, more, more_keyframe);
                                    incomplete = still_incomplete;
                                }
                                OutputOnce::StreamChange => {
                                    self.renegotiate_output()?;
                                    return Ok(true);
                                }
                                OutputOnce::NoSample | OutputOnce::NeedMoreInput => break,
                            }
                        }
                    }
                    OutputOnce::NoSample => {
                        self.zero_length_outputs += 1;
                        if self.zero_length_outputs == 1 {
                            self.diagnostics.push(format!(
                                "[dxgi] encoder H.264 tentativa {}: ProcessOutput autorizado retornou amostra vazia/sem amostra",
                                self.spec.label
                            ));
                        }
                    }
                    OutputOnce::NeedMoreInput => {
                        self.diagnostics.push(format!(
                            "[dxgi] encoder H.264 tentativa {}: aviso de protocolo: ProcessOutput após HaveOutput retornou MF_E_TRANSFORM_NEED_MORE_INPUT",
                            self.spec.label
                        ));
                        break;
                    }
                    OutputOnce::StreamChange => {
                        self.renegotiate_output()?;
                        return Ok(true);
                    }
                }
            }
            Ok(false)
        } else {
            for _ in 0..16 {
                match self.process_output_once()? {
                    OutputOnce::Sample {
                        data: sample_data,
                        keyframe: sample_keyframe,
                        ..
                    } => self.accept_output(data, keyframe, sample_data, sample_keyframe),
                    OutputOnce::NoSample => {
                        self.zero_length_outputs += 1;
                        break;
                    }
                    OutputOnce::NeedMoreInput => break,
                    OutputOnce::StreamChange => self.renegotiate_output()?,
                }
            }
            Ok(false)
        }
    }

    fn accept_output(
        &mut self,
        data: &mut Vec<u8>,
        keyframe: &mut bool,
        sample_data: Vec<u8>,
        sample_keyframe: bool,
    ) {
        data.extend_from_slice(&sample_data);
        *keyframe = *keyframe || sample_keyframe;
        self.delivered_frames += 1;
        self.last_output_at = Some(std::time::Instant::now());
    }

    fn process_output_once(&mut self) -> Result<OutputOnce, String> {
        unsafe {
            let sample_in = if self.provides_samples {
                None
            } else {
                let buffer = create_aligned_buffer(self.output_buffer_size, self.output_alignment)
                    .map_err(|e| stage_error("MFCreateMemoryBuffer-output", &e))?;
                let sample =
                    MFCreateSample().map_err(|e| stage_error("MFCreateSample-output", &e))?;
                sample
                    .AddBuffer(&buffer)
                    .map_err(|e| stage_error("AddBuffer-output", &e))?;
                Some(sample)
            };
            let output = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: self.output_stream_id,
                pSample: std::mem::ManuallyDrop::new(sample_in),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            };
            let mut outputs = [output];
            let mut status = 0u32;
            let result = self.transform.ProcessOutput(0, &mut outputs, &mut status);
            let sample = std::mem::ManuallyDrop::take(&mut outputs[0].pSample);
            let output_events = std::mem::ManuallyDrop::take(&mut outputs[0].pEvents);
            let buffer_status = outputs[0].dwStatus;
            if output_events.is_some() && !self.output_events_logged {
                self.output_events_logged = true;
                self.diagnostics.push(format!(
                    "[dxgi] encoder H.264 tentativa {}: ProcessOutput retornou pEvents (status=0x{status:X}, bufferStatus=0x{buffer_status:X})",
                    self.spec.label
                ));
            }
            match result {
                Ok(()) => {
                    if buffer_status == MFT_OUTPUT_DATA_BUFFER_NO_SAMPLE.0 as u32 {
                        return Ok(OutputOnce::NoSample);
                    }
                    let Some(sample) = sample else {
                        return Ok(OutputOnce::NoSample);
                    };
                    let (data, keyframe) = extract_sample(&sample)?;
                    if data.is_empty() {
                        return Ok(OutputOnce::NoSample);
                    }
                    Ok(OutputOnce::Sample {
                        data,
                        keyframe,
                        incomplete: buffer_status
                            & MFT_OUTPUT_DATA_BUFFER_INCOMPLETE.0 as u32
                            != 0,
                    })
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                    Ok(OutputOnce::NeedMoreInput)
                }
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    self.diagnostics.push(format!(
                        "[dxgi] encoder H.264 tentativa {}: etapa=ProcessOutput MF_E_TRANSFORM_STREAM_CHANGE status=0x{status:X} bufferStatus=0x{buffer_status:X} formatChange={}",
                        self.spec.label,
                        buffer_status & MFT_OUTPUT_DATA_BUFFER_FORMAT_CHANGE.0 as u32 != 0
                    ));
                    Ok(OutputOnce::StreamChange)
                }
                Err(e) => Err(format!(
                    "{} (stream={}, assíncrono={}, créditos restantes entrada={}, saída={}, providesSamples={}, canProvideSamples={}, buffer={})",
                    stage_error("ProcessOutput", &e),
                    self.output_stream_id,
                    self.events.is_some(),
                    self.need_input_credits,
                    self.have_output_credits,
                    self.provides_samples,
                    self.can_provide_samples,
                    self.output_buffer_size
                )),
            }
        }
    }

    fn renegotiate_output(&mut self) -> Result<(), String> {
        let mut diagnostics = Vec::new();
        Self::negotiate_output_type(
            &self.transform,
            self.output_stream_id,
            self.spec,
            self.width,
            self.height,
            self.bitrate,
            self.fps,
            &mut diagnostics,
        )?;
        self.diagnostics.extend(diagnostics);
        let header = Self::read_sequence_header(&self.transform, self.output_stream_id);
        if !header.is_empty() {
            self.sequence_header = header;
        }
        if let Ok(info) = unsafe { self.transform.GetOutputStreamInfo(self.output_stream_id) } {
            self.provides_samples = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
            self.can_provide_samples =
                info.dwFlags & MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32 != 0;
            if info.cbSize > 0 {
                self.output_buffer_size = info.cbSize;
            }
            self.output_alignment = info.cbAlignment;
            self.diagnostics.push(format!(
                "[dxgi] encoder H.264 tentativa {}: stream change renegociado; output flags=0x{:X} providesSamples={} canProvideSamples={} cbSize={} cbAlignment={}",
                self.spec.label,
                info.dwFlags,
                self.provides_samples,
                self.can_provide_samples,
                info.cbSize,
                info.cbAlignment
            ));
        }
        Ok(())
    }
}

impl Drop for MftH264Encoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if self._device_manager.is_some() {
                let _ = self
                    .transform
                    .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
            }
            if self.events.is_some() {
                if let Ok(shutdown) = self.transform.cast::<IMFShutdown>() {
                    let _ = shutdown.Shutdown();
                }
            }
        }
        // Sem MFShutdown: o MF é do processo (sondagem e sessões
        // compartilham) e o mf_startup só roda uma vez.
    }
}

fn create_aligned_buffer(
    size: u32,
    alignment: u32,
) -> windows::core::Result<windows::Win32::Media::MediaFoundation::IMFMediaBuffer> {
    unsafe {
        if alignment > 1 && alignment.is_power_of_two() {
            MFCreateAlignedMemoryBuffer(size, alignment - 1)
        } else {
            MFCreateMemoryBuffer(size)
        }
    }
}

fn extract_sample(
    sample: &windows::Win32::Media::MediaFoundation::IMFSample,
) -> Result<(Vec<u8>, bool), String> {
    unsafe {
        let keyframe = sample
            .GetUINT32(&MFSampleExtension_CleanPoint)
            .map(|value| value != 0)
            .unwrap_or(false);
        let count = sample
            .GetBufferCount()
            .map_err(|e| stage_error("IMFSample-GetBufferCount", &e))?;
        if count == 0 {
            return Ok((Vec::new(), keyframe));
        }
        let mut data = Vec::new();
        for index in 0..count {
            let buffer = sample
                .GetBufferByIndex(index)
                .map_err(|e| stage_error("IMFSample-GetBufferByIndex", &e))?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            let mut len = 0u32;
            buffer
                .Lock(&mut ptr, None, Some(&mut len))
                .map_err(|e| stage_error("Lock-output", &e))?;
            if !ptr.is_null() && len > 0 {
                data.extend_from_slice(std::slice::from_raw_parts(ptr, len as usize));
            }
            buffer
                .Unlock()
                .map_err(|e| stage_error("Unlock-output", &e))?;
        }
        Ok((data, keyframe))
    }
}

fn create_encoder_device() -> Result<(ID3D11Device, String), String> {
    unsafe {
        let factory: IDXGIFactory1 =
            CreateDXGIFactory1().map_err(|e| stage_error("CreateDXGIFactory1-encoder", &e))?;
        let mut fallback: Option<(IDXGIAdapter1, String)> = None;
        let mut adapter_index = 0;
        loop {
            let adapter = match factory.EnumAdapters1(adapter_index) {
                Ok(adapter) => adapter,
                Err(_) => break,
            };
            adapter_index += 1;
            let name = adapter
                .GetDesc1()
                .map(|desc| wide_to_string(&desc.Description))
                .unwrap_or_else(|_| "?".into());
            if fallback.is_none() {
                fallback = Some((adapter.clone(), name.clone()));
            }
            let mut output_index = 0;
            loop {
                let output = match adapter.EnumOutputs(output_index) {
                    Ok(output) => output,
                    Err(_) => break,
                };
                output_index += 1;
                if let Ok(output1) = output.cast::<IDXGIOutput1>() {
                    if output1
                        .GetDesc()
                        .map(|desc| desc.AttachedToDesktop.as_bool())
                        .unwrap_or(false)
                    {
                        let (device, _context) = create_device(&adapter)?;
                        return Ok((
                            device,
                            format!("device próprio do adaptador anexado {name:?}"),
                        ));
                    }
                }
            }
        }
        if let Some((adapter, name)) = fallback {
            let (device, _context) = create_device(&adapter)?;
            return Ok((device, format!("device próprio do adaptador {name:?}")));
        }
        Err("etapa=criar-device-encoder nenhum adaptador DXGI".into())
    }
}

fn subtype_name(guid: windows::core::GUID) -> String {
    if guid == MFVideoFormat_H264 {
        "H264".into()
    } else if guid == MFVideoFormat_NV12 {
        "NV12".into()
    } else if guid == MFVideoFormat_HEVC {
        "HEVC".into()
    } else {
        format!("{guid:?}")
    }
}

fn describe_media_type(media_type: &IMFMediaType) -> String {
    unsafe {
        let subtype = media_type
            .GetGUID(&MF_MT_SUBTYPE)
            .map(subtype_name)
            .unwrap_or_else(|_| "?".into());
        let size = media_type.GetUINT64(&MF_MT_FRAME_SIZE).ok();
        let rate = media_type.GetUINT64(&MF_MT_FRAME_RATE).ok();
        let profile = media_type.GetUINT32(&MF_MT_MPEG2_PROFILE).ok();
        let level = media_type.GetUINT32(&MF_MT_VIDEO_LEVEL).ok();
        let bitrate = media_type.GetUINT32(&MF_MT_AVG_BITRATE).ok();
        let stride = media_type.GetUINT32(&MF_MT_DEFAULT_STRIDE).ok();
        let sample_size = media_type.GetUINT32(&MF_MT_SAMPLE_SIZE).ok();
        format!(
            "{subtype} size={} rate={} profile={profile:?} level={level:?} bitrate={bitrate:?} stride={stride:?} sampleSize={sample_size:?}",
            size.map(|value| format!("{}x{}", value >> 32, value & 0xffff_ffff))
                .unwrap_or_else(|| "?".into()),
            rate.map(|value| format!("{}/{}", value >> 32, value & 0xffff_ffff))
                .unwrap_or_else(|| "?".into())
        )
    }
}

/// Normaliza a saída do encoder pra Annex-B. O MFT H.264 entrega
/// Annex-B por padrão; se vier length-prefixed (AVCC, 4 bytes BE
/// por NAL), converte. Idempotente.
fn to_annex_b(data: &[u8]) -> Vec<u8> {
    if data.starts_with(&[0, 0, 0, 1]) || data.starts_with(&[0, 0, 1]) {
        return data.to_vec();
    }
    let mut out = Vec::with_capacity(data.len() + 16);
    let mut rest = data;
    while rest.len() >= 4 {
        let len = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        if len == 0 || len > rest.len() - 4 {
            // Não é AVCC válido: devolve como veio (o decoder do
            // navegador descarta; keyframe seguinte recompõe).
            return data.to_vec();
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&rest[4..4 + len]);
        rest = &rest[4 + len..];
    }
    if out.is_empty() {
        data.to_vec()
    } else {
        out
    }
}

/// Existe NAL do tipo dado (5=IDR, 7=SPS) no Annex-B?
fn annex_b_has_nal(data: &[u8], nal_type: u8) -> bool {
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            if data[i + 3] & 0x1f == nal_type {
                return true;
            }
            i += 3;
        } else if i + 4 < data.len()
            && data[i] == 0
            && data[i + 1] == 0
            && data[i + 2] == 0
            && data[i + 3] == 1
        {
            if data[i + 4] & 0x1f == nal_type {
                return true;
            }
            i += 4;
        } else {
            i += 1;
        }
    }
    false
}

/// BGRA/RGBA → NV12 (BT.601 faixa limitada), o formato de entrada
/// típico dos encoders de hardware. Custo de CPU medido junto no
/// bench; na versão nativa, a conversão acontece na GPU.
fn bgra_to_nv12(
    frame: &[u8],
    frame_width: u32,
    width: u32,
    height: u32,
    bgra: bool,
    out: &mut Vec<u8>,
) {
    let (w, h) = (width as usize, height as usize);
    out.resize(w * h * 3 / 2, 0);
    let stride = frame_width as usize * 4;
    let rgb = |x: usize, y: usize| -> (i32, i32, i32) {
        let i = y * stride + x * 4;
        if bgra {
            (frame[i + 2] as i32, frame[i + 1] as i32, frame[i] as i32)
        } else {
            (frame[i] as i32, frame[i + 1] as i32, frame[i + 2] as i32)
        }
    };
    for y in 0..h {
        for x in 0..w {
            let (r, g, b) = rgb(x, y);
            let yv = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
            out[y * w + x] = yv.clamp(16, 235) as u8;
        }
    }
    let uv_base = w * h;
    for y in (0..h).step_by(2) {
        for x in (0..w).step_by(2) {
            // Média do bloco 2×2 pra crominância.
            let mut r = 0;
            let mut g = 0;
            let mut b = 0;
            for dy in 0..2 {
                for dx in 0..2 {
                    let (pr, pg, pb) = rgb(x + dx, y + dy);
                    r += pr;
                    g += pg;
                    b += pb;
                }
            }
            let (r, g, b) = (r / 4, g / 4, b / 4);
            let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
            let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
            let i = uv_base + (y / 2) * w + x;
            out[i] = u.clamp(16, 240) as u8;
            out[i + 1] = v.clamp(16, 240) as u8;
        }
    }
}

#[cfg(test)]
mod annex_b_tests {
    use super::{annex_b_has_nal, to_annex_b, ENCODER_ATTEMPTS};

    #[test]
    fn annex_b_passa_intacto() {
        let data = [0, 0, 0, 1, 0x67, 0x42, 0, 0, 0, 1, 0x65, 0x88];
        assert_eq!(to_annex_b(&data), data);
        assert!(annex_b_has_nal(&data, 7));
        assert!(annex_b_has_nal(&data, 5));
        assert!(!annex_b_has_nal(&data, 8));
    }

    #[test]
    fn avcc_length_prefixed_vira_annex_b() {
        // SPS (3 bytes) + IDR (2 bytes) em AVCC.
        let data = [0, 0, 0, 3, 0x67, 0x42, 0xe0, 0, 0, 0, 2, 0x65, 0x88];
        let out = to_annex_b(&data);
        assert_eq!(out, [0, 0, 0, 1, 0x67, 0x42, 0xe0, 0, 0, 0, 1, 0x65, 0x88]);
        assert!(annex_b_has_nal(&out, 5));
    }

    #[test]
    fn cadeia_h264_tem_ordem_manager_sem_manager_software() {
        assert_eq!(ENCODER_ATTEMPTS.len(), 3);
        assert!(ENCODER_ATTEMPTS[0].hardware);
        assert!(ENCODER_ATTEMPTS[0].use_d3d_manager);
        assert!(ENCODER_ATTEMPTS[1].hardware);
        assert!(!ENCODER_ATTEMPTS[1].use_d3d_manager);
        assert!(!ENCODER_ATTEMPTS[2].hardware);
        assert!(!ENCODER_ATTEMPTS[2].use_d3d_manager);
    }

    #[test]
    fn lixo_nao_quebra() {
        assert_eq!(to_annex_b(&[]), Vec::<u8>::new());
        assert_eq!(to_annex_b(&[1, 2, 3]), vec![1, 2, 3]);
        assert!(!annex_b_has_nal(&[0, 0, 1], 5));
    }
}
