//! Spike DXGI + encode de hardware (issue #34).
//!
//! Direção definida pelo Natan (2026-12-26): captura DXGI e encode de
//! hardware são o caminho **nativo e sempre ativo** do agent, com
//! fallback automático em cadeia (DXGI → GDI → xcap; H.264 hardware →
//! JPEG SIMD) quando o hardware não suportar. Não é um "modo game":
//! a ideia futura de modo game (otimizar o PC pro jogo + biblioteca de
//! jogos no client) é outra feature, fora daqui.
//!
//! Neste spike, atrás de `ORBITA_DXGI=1`: captura Desktop
//! Duplication preferida e encoder H.264 de hardware direto via
//! IMFTransform entregando Annex-B pra track de vídeo WebRTC
//! (medido no notebook: captura bruta 2–17 ms, mas o encode JPEG
//! de 18–42 ms virou o teto em vídeo). `ORBITA_DXGI_ENCODE=1`
//! sozinho roda o mesmo encoder em modo bench (mede e descarta,
//! tiles JPEG entregues). Qualquer falha aqui devolve o controle
//! pro GDI/tiles na mesma volta, sem derrubar a sessão.

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};

fn wide_to_string(wide: &[u16]) -> String {
    let end = wide.iter().position(|c| *c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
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
        let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_0];
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            None,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .map_err(|e| format!("D3D11CreateDevice: {e}"))?;
        match (device, context) {
            (Some(d), Some(c)) => Ok((d, c)),
            _ => Err("D3D11CreateDevice sem device/contexto".into()),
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

use windows::core::VARIANT;
use windows::Win32::Media::MediaFoundation::{
    eAVEncCommonRateControlMode_CBR, eAVEncH264VProfile_Base, CODECAPI_AVEncCommonLowLatency,
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVGOPSize,
    CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode, ICodecAPI, IMFActivate,
    IMFMediaEventGenerator, IMFMediaType, IMFTransform, METransformHaveOutput,
    METransformNeedInput, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFMediaType_Video, MFNominalRange_16_235, MFSampleExtension_CleanPoint, MFStartup, MFTEnumEx,
    MFT_FRIENDLY_NAME_Attribute, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12,
    MFVideoTransferMatrix_BT601, MFSTARTUP_FULL, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG,
    MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MF_EVENT_FLAG_NO_WAIT,
    MF_E_NOTACCEPTING, MF_E_NO_EVENTS_AVAILABLE, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_MPEG_SEQUENCE_HEADER,
    MF_MT_SUBTYPE, MF_MT_VIDEO_LEVEL, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_YUV_MATRIX,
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
    /// Conversão NV12 + encode + drenagem, em ms.
    pub ms: f64,
}

/// Encoder H.264 de hardware via IMFTransform direto (Quick Sync no
/// notebook). Entrada NV12 convertida em CPU nesta etapa (a textura
/// DXGI já nasce na GPU; conversão lá é otimização posterior, se a
/// medição pedir). Sem B-frames (low latency), CBR no bitrate do
/// preset, GOP longo com keyframe sob demanda (PLI/reconexão).
pub struct HwH264Encoder {
    transform: IMFTransform,
    /// MFT assíncrono (típico de hardware): ProcessInput só aceita
    /// após METransformNeedInput e a saída vem com
    /// METransformHaveOutput. `None` = MFT síncrono.
    events: Option<IMFMediaEventGenerator>,
    name: String,
    width: u32,
    height: u32,
    frame_index: i64,
    frame_duration: i64, // unidades de 100 ns
    nv12: Vec<u8>,
    /// SPS/PPS (Annex-B) do MF_MT_MPEG_SEQUENCE_HEADER, pra
    /// prependar em keyframe que venha sem eles.
    sequence_header: Vec<u8>,
    provides_samples: bool,
    output_buffer_size: u32,
}

impl HwH264Encoder {
    pub fn new(width: u32, height: u32, bitrate: u32, fps: u32) -> Result<Self, String> {
        // NV12 pede dimensões pares.
        let width = width & !1;
        let height = height & !1;
        if width == 0 || height == 0 {
            return Err("dimensões inválidas pro NV12".into());
        }
        mf_startup()?;
        let activates = enum_encoder_activates(MFVideoFormat_H264, true);
        let Some(activate) = activates.into_iter().next() else {
            return Err("nenhum encoder H.264 de hardware (MFTEnumEx)".into());
        };
        let name = activate_name(&activate);
        unsafe {
            let transform: IMFTransform = activate
                .ActivateObject()
                .map_err(|e| format!("ActivateObject {name}: {e}"))?;

            // MFT assíncrono precisa ser desbloqueado antes de
            // qualquer uso; sem isto o ProcessInput recusa tudo.
            let mut events = None;
            if let Ok(attributes) = transform.GetAttributes() {
                let is_async = attributes
                    .GetUINT32(&MF_TRANSFORM_ASYNC)
                    .map(|v| v != 0)
                    .unwrap_or(false);
                if is_async {
                    attributes
                        .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                        .map_err(|e| format!("desbloquear MFT assíncrono: {e}"))?;
                    events = transform.cast::<IMFMediaEventGenerator>().ok();
                    if events.is_none() {
                        return Err("MFT assíncrono sem IMFMediaEventGenerator".into());
                    }
                }
            }

            // Tipo de saída primeiro (ordem que os encoders de
            // hardware esperam), depois o de entrada NV12.
            let output = Self::output_type(width, height, bitrate, fps)?;
            transform
                .SetOutputType(0, &output, 0)
                .map_err(|e| format!("SetOutputType H.264 {width}x{height}: {e}"))?;
            let input = Self::input_type(width, height, fps)?;
            transform
                .SetInputType(0, &input, 0)
                .map_err(|e| format!("SetInputType NV12 {width}x{height}: {e}"))?;

            // CodecAPI: CBR no bitrate alvo, low latency (sem
            // B-frames/lookahead), GOP longo — keyframe é sob
            // demanda (PLI), não por relógio. Tudo best-effort:
            // propriedade não suportada não derruba o encoder.
            if let Ok(codec) = transform.cast::<ICodecAPI>() {
                let set = |guid: &windows::core::GUID, value: VARIANT| {
                    let _ = codec.SetValue(guid, &value);
                };
                set(
                    &CODECAPI_AVEncCommonRateControlMode,
                    VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32),
                );
                set(&CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(bitrate));
                set(&CODECAPI_AVEncMPVGOPSize, VARIANT::from(fps * 10));
                set(&CODECAPI_AVEncCommonLowLatency, VARIANT::from(true));
                set(&CODECAPI_AVLowLatencyMode, VARIANT::from(true));
            }

            let info = transform
                .GetOutputStreamInfo(0)
                .map_err(|e| format!("GetOutputStreamInfo: {e}"))?;
            let provides_samples = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
            let output_buffer_size = if info.cbSize > 0 {
                info.cbSize
            } else {
                width * height / 2
            };
            let sequence_header = Self::read_sequence_header(&transform);
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(|e| format!("BEGIN_STREAMING: {e}"))?;

            Ok(Self {
                transform,
                events,
                name,
                width,
                height,
                frame_index: 0,
                frame_duration: 10_000_000 / fps.max(1) as i64,
                nv12: Vec::new(),
                sequence_header,
                provides_samples,
                output_buffer_size,
            })
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    fn output_type(
        width: u32,
        height: u32,
        bitrate: u32,
        fps: u32,
    ) -> Result<IMFMediaType, String> {
        unsafe {
            let output = MFCreateMediaType().map_err(|e| e.to_string())?;
            output
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| e.to_string())?;
            output
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .map_err(|e| e.to_string())?;
            output
                .SetUINT32(&MF_MT_AVG_BITRATE, bitrate)
                .map_err(|e| e.to_string())?;
            output
                .SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64)
                .map_err(|e| e.to_string())?;
            output
                .SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1)
                .map_err(|e| e.to_string())?;
            output
                .SetUINT32(&MF_MT_INTERLACE_MODE, 2) // progressivo
                .map_err(|e| e.to_string())?;
            // Constrained Baseline, casando com o profile-level-id
            // 42e01f negociado na track WebRTC; nível 4.1 cobre
            // 1080p30 (o SDP anuncia level-asymmetry-allowed=1).
            let _ = output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32);
            let _ = output.SetUINT32(&MF_MT_VIDEO_LEVEL, 41);
            Ok(output)
        }
    }

    fn input_type(width: u32, height: u32, fps: u32) -> Result<IMFMediaType, String> {
        unsafe {
            let input = MFCreateMediaType().map_err(|e| e.to_string())?;
            input
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| e.to_string())?;
            input
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                .map_err(|e| e.to_string())?;
            input
                .SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64)
                .map_err(|e| e.to_string())?;
            input
                .SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1)
                .map_err(|e| e.to_string())?;
            input
                .SetUINT32(&MF_MT_INTERLACE_MODE, 2)
                .map_err(|e| e.to_string())?;
            // A conversão BGRA→NV12 daqui é BT.601 faixa limitada:
            // declarar evita o encoder reinterpretar as cores.
            let _ = input.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT601.0 as u32);
            let _ = input.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
            Ok(input)
        }
    }

    fn read_sequence_header(transform: &IMFTransform) -> Vec<u8> {
        unsafe {
            let Ok(current) = transform.GetOutputCurrentType(0) else {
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

    /// Encoda um frame BGRA/RGBA (stride = largura do preset × 4).
    /// `Ok(None)` = encoder ainda segurando o frame (buffering de
    /// um frame, típico no primeiro): o chamador não entrega nada
    /// nesta volta e o próximo frame destrava. `Err` = encoder
    /// quebrado: chamador desliga e volta pros tiles JPEG.
    pub fn encode(
        &mut self,
        frame: &[u8],
        frame_width: u32,
        bgra: bool,
        force_keyframe: bool,
    ) -> Result<Option<EncodedFrame>, String> {
        let started = std::time::Instant::now();
        if force_keyframe {
            self.request_keyframe();
        }
        bgra_to_nv12(
            frame,
            frame_width,
            self.width,
            self.height,
            bgra,
            &mut self.nv12,
        );
        let sample = self.make_input_sample()?;

        let mut data = Vec::new();
        let mut keyframe = false;
        // Entrega a entrada; MFT assíncrono pode recusar até pedir
        // (METransformNeedInput) — drena a saída e espera o pedido,
        // com teto curto pra não segurar a thread de captura.
        let deadline = started + std::time::Duration::from_millis(100);
        let mut delivered = false;
        while !delivered {
            match unsafe { self.transform.ProcessInput(0, &sample, 0) } {
                Ok(()) => delivered = true,
                Err(e) if e.code() == MF_E_NOTACCEPTING => {
                    self.drain_output(&mut data, &mut keyframe)?;
                    if !self.wait_event(deadline, &mut data, &mut keyframe)? {
                        return Err("encoder não aceitou entrada (timeout)".into());
                    }
                }
                Err(e) => return Err(format!("ProcessInput: {e}")),
            }
        }
        self.frame_index += 1;

        // Drena o que já saiu; no assíncrono, espera o
        // METransformHaveOutput por até ~um período de frame —
        // frame que não sai agora sai na próxima volta (o chamador
        // trata Ok(None) sem travar a captura).
        self.drain_output(&mut data, &mut keyframe)?;
        if data.is_empty() && self.events.is_some() {
            let wait_until = started + std::time::Duration::from_millis(40);
            while data.is_empty() && std::time::Instant::now() < wait_until {
                if !self.wait_event(wait_until, &mut data, &mut keyframe)? {
                    break;
                }
                self.drain_output(&mut data, &mut keyframe)?;
            }
        }
        if data.is_empty() {
            return Ok(None);
        }
        let data = to_annex_b(&data);
        let keyframe = keyframe || annex_b_has_nal(&data, 5);
        let data = if keyframe && !self.sequence_header.is_empty() && !annex_b_has_nal(&data, 7) {
            let mut with_header = self.sequence_header.clone();
            with_header.extend_from_slice(&data);
            with_header
        } else {
            data
        };
        Ok(Some(EncodedFrame {
            data,
            keyframe,
            ms: started.elapsed().as_secs_f64() * 1000.0,
        }))
    }

    fn request_keyframe(&self) {
        unsafe {
            if let Ok(codec) = self.transform.cast::<ICodecAPI>() {
                let _ = codec.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32));
            }
        }
    }

    fn make_input_sample(
        &self,
    ) -> Result<windows::Win32::Media::MediaFoundation::IMFSample, String> {
        unsafe {
            let buffer = MFCreateMemoryBuffer(self.nv12.len() as u32)
                .map_err(|e| format!("MFCreateMemoryBuffer: {e}"))?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            buffer
                .Lock(&mut ptr, None, None)
                .map_err(|e| format!("Lock buffer NV12: {e}"))?;
            std::ptr::copy_nonoverlapping(self.nv12.as_ptr(), ptr, self.nv12.len());
            buffer.Unlock().map_err(|e| e.to_string())?;
            buffer
                .SetCurrentLength(self.nv12.len() as u32)
                .map_err(|e| e.to_string())?;
            let sample = MFCreateSample().map_err(|e| e.to_string())?;
            sample.AddBuffer(&buffer).map_err(|e| e.to_string())?;
            sample
                .SetSampleTime(self.frame_index * self.frame_duration)
                .map_err(|e| e.to_string())?;
            sample
                .SetSampleDuration(self.frame_duration)
                .map_err(|e| e.to_string())?;
            Ok(sample)
        }
    }

    /// Espera um evento do MFT assíncrono (poll curto, sem bloquear
    /// a captura além do prazo). `Ok(true)` = evento tratado
    /// (NeedInput/HaveOutput; HaveOutput já drena pra `data`),
    /// `Ok(false)` = prazo estourou.
    fn wait_event(
        &mut self,
        deadline: std::time::Instant,
        data: &mut Vec<u8>,
        keyframe: &mut bool,
    ) -> Result<bool, String> {
        let Some(events) = self.events.clone() else {
            return Ok(false);
        };
        loop {
            match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(event) => {
                    let kind = unsafe { event.GetType() }.unwrap_or(0);
                    if kind == METransformHaveOutput.0 as u32 {
                        self.drain_output(data, keyframe)?;
                    }
                    // NeedInput e HaveOutput interessam; os demais
                    // (marker etc.) são ignorados.
                    if kind == METransformNeedInput.0 as u32
                        || kind == METransformHaveOutput.0 as u32
                    {
                        return Ok(true);
                    }
                }
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    if std::time::Instant::now() >= deadline {
                        return Ok(false);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Err(e) => return Err(format!("GetEvent do encoder: {e}")),
            }
        }
    }

    /// Drena amostras prontas do ProcessOutput até
    /// MF_E_TRANSFORM_NEED_MORE_INPUT. Trata STREAM_CHANGE
    /// renegociando o tipo de saída (o encoder pode ajustar
    /// perfil/nível após o primeiro frame).
    fn drain_output(&mut self, data: &mut Vec<u8>, keyframe: &mut bool) -> Result<(), String> {
        unsafe {
            for _ in 0..16 {
                let output = MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: std::mem::ManuallyDrop::new(if self.provides_samples {
                        None
                    } else {
                        let buffer = MFCreateMemoryBuffer(self.output_buffer_size)
                            .map_err(|e| format!("MFCreateMemoryBuffer saída: {e}"))?;
                        let sample = MFCreateSample().map_err(|e| e.to_string())?;
                        sample.AddBuffer(&buffer).map_err(|e| e.to_string())?;
                        Some(sample)
                    }),
                    dwStatus: 0,
                    pEvents: std::mem::ManuallyDrop::new(None),
                };
                let mut status = 0u32;
                let mut outputs = [output];
                let result = self.transform.ProcessOutput(0, &mut outputs, &mut status);
                // Recolhe a amostra (nossa ou do MFT) e os eventos,
                // soltando as referências COM em qualquer caminho.
                let sample = std::mem::ManuallyDrop::take(&mut outputs[0].pSample);
                let _events = std::mem::ManuallyDrop::take(&mut outputs[0].pEvents);
                match result {
                    Ok(()) => {
                        if let Some(sample) = sample {
                            if sample
                                .GetUINT32(&MFSampleExtension_CleanPoint)
                                .map(|v| v != 0)
                                .unwrap_or(false)
                            {
                                *keyframe = true;
                            }
                            if let Ok(buffer) = sample.ConvertToContiguousBuffer() {
                                let mut ptr: *mut u8 = std::ptr::null_mut();
                                let mut len = 0u32;
                                if buffer.Lock(&mut ptr, None, Some(&mut len)).is_ok() {
                                    if !ptr.is_null() && len > 0 {
                                        data.extend_from_slice(std::slice::from_raw_parts(
                                            ptr,
                                            len as usize,
                                        ));
                                    }
                                    let _ = buffer.Unlock();
                                }
                            }
                        }
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        self.renegotiate_output()?;
                    }
                    Err(e) => return Err(format!("ProcessOutput: {e}")),
                }
            }
            Ok(())
        }
    }

    fn renegotiate_output(&mut self) -> Result<(), String> {
        unsafe {
            let mut index = 0;
            loop {
                let candidate = self
                    .transform
                    .GetOutputAvailableType(0, index)
                    .map_err(|e| format!("STREAM_CHANGE sem tipo de saída: {e}"))?;
                index += 1;
                let subtype = candidate.GetGUID(&MF_MT_SUBTYPE).ok();
                if subtype == Some(MFVideoFormat_H264) {
                    self.transform
                        .SetOutputType(0, &candidate, 0)
                        .map_err(|e| format!("SetOutputType renegociado: {e}"))?;
                    let header = Self::read_sequence_header(&self.transform);
                    if !header.is_empty() {
                        self.sequence_header = header;
                    }
                    if let Ok(info) = self.transform.GetOutputStreamInfo(0) {
                        self.provides_samples =
                            info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
                        if info.cbSize > 0 {
                            self.output_buffer_size = info.cbSize;
                        }
                    }
                    return Ok(());
                }
            }
        }
    }
}

impl Drop for HwH264Encoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
        }
        // Sem MFShutdown: o MF é do processo (sondagem e sessões
        // compartilham) e o mf_startup só roda uma vez.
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
    use super::{annex_b_has_nal, to_annex_b};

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
        assert_eq!(
            out,
            [0, 0, 0, 1, 0x67, 0x42, 0xe0, 0, 0, 0, 1, 0x65, 0x88]
        );
        assert!(annex_b_has_nal(&out, 5));
    }

    #[test]
    fn lixo_nao_quebra() {
        assert_eq!(to_annex_b(&[]), Vec::<u8>::new());
        assert_eq!(to_annex_b(&[1, 2, 3]), vec![1, 2, 3]);
        assert!(!annex_b_has_nal(&[0, 0, 1], 5));
    }
}
