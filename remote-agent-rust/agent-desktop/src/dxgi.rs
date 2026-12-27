//! Spike DXGI + encode de hardware (issue #34).
//!
//! Direção definida pelo Natan (2026-12-26): captura DXGI e encode de
//! hardware são o caminho **nativo e sempre ativo** do agent, com
//! fallback automático em cadeia (DXGI → GDI → xcap; H.264 hardware →
//! JPEG SIMD) quando o hardware não suportar. Não é um "modo game":
//! a ideia futura de modo game (otimizar o PC pro jogo + biblioteca de
//! jogos no client) é outra feature, fora daqui.
//!
//! Neste spike, atrás de `ORBITA_DXGI=1` (captura) e
//! `ORBITA_DXGI_ENCODE=1` (bench de encode H.264 via Media
//! Foundation, medindo sem entregar ainda — os tiles JPEG continuam
//! sendo o que o client recebe), pra medir no notebook dele sem
//! quebrar o caminho atual. Qualquer falha aqui devolve o controle
//! pro GDI na mesma volta, sem derrubar a sessão.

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
// Media Foundation: sondagem de encoders + bench de encode H.264.
// ---------------------------------------------------------------------

use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFByteStream, IMFSinkWriter, MFCreateAttributes, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateMFByteStreamOnStream, MFCreateSample,
    MFCreateSinkWriterFromURL, MFMediaType_Video, MFStartup, MFTranscodeContainerType_MPEG4,
    MFTEnumEx, MFT_FRIENDLY_NAME_Attribute, MFVideoFormat_H264, MFVideoFormat_HEVC,
    MFVideoFormat_NV12, MFSTARTUP_FULL, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG,
    MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_REGISTER_TYPE_INFO, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_TRANSCODE_CONTAINERTYPE, MF_VERSION,
};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;

fn mf_startup() -> Result<(), String> {
    static STARTED: std::sync::Once = std::sync::Once::new();
    let mut result = Ok(());
    STARTED.call_once(|| unsafe {
        result = MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(|e| format!("MFStartup: {e}"));
    });
    result
}

fn encoder_names(subtype: windows::core::GUID, hardware: bool) -> Vec<String> {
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
        let mut names = Vec::new();
        for i in 0..count as isize {
            if let Some(activate) = &*activates.offset(i) {
                let mut buf = [0u16; 256];
                let name = match activate.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, None) {
                    Ok(()) => wide_to_string(&buf),
                    Err(_) => "(sem nome)".into(),
                };
                names.push(name);
            }
        }
        // Libera o array de IMFActivate alocado pelo MFTEnumEx.
        for i in 0..count as isize {
            let _ = (*activates.offset(i)).take();
        }
        windows::Win32::System::Com::CoTaskMemFree(Some(activates as *const _));
        names
    }
}

fn probe_encoders() -> Vec<String> {
    let mut lines = Vec::new();
    for (label, subtype) in [("H.264", MFVideoFormat_H264), ("HEVC", MFVideoFormat_HEVC)] {
        let hardware = encoder_names(subtype, true);
        let software = encoder_names(subtype, false);
        lines.push(format!(
            "[dxgi] encoders {label} hardware: {}",
            if hardware.is_empty() {
                "nenhum".into()
            } else {
                hardware.join(", ")
            }
        ));
        lines.push(format!(
            "[dxgi] encoders {label} software: {}",
            if software.is_empty() {
                "nenhum".into()
            } else {
                software.join(", ")
            }
        ));
    }
    lines
}

/// Bench de encode H.264 via Media Foundation (sink writer com
/// transforms de hardware habilitados): converte o frame BGRA do
/// preset pra NV12 em CPU, escreve a amostra e mede tempo/bytes.
/// A saída vai pra um sink MP4 **em memória** (IStream sobre
/// HGLOBAL, sem arquivo) e é descartada: o spike prova custo e
/// bitrate; entregar como track WebRTC é a etapa seguinte.
/// (A primeira versão usava arquivo temporário via MFCreateFile e
/// quebrou no notebook com 0x80070002; memória elimina a classe
/// inteira de falha de caminho/permissão.)
pub struct HwEncodeBench {
    writer: IMFSinkWriter,
    byte_stream: IMFByteStream,
    stream: u32,
    width: u32,
    height: u32,
    frame_index: i64,
    last_bytes: u64,
    nv12: Vec<u8>,
}

impl HwEncodeBench {
    pub fn new(width: u32, height: u32, bitrate: u32) -> Result<Self, String> {
        // NV12 pede dimensões pares.
        let width = width & !1;
        let height = height & !1;
        if width == 0 || height == 0 {
            return Err("dimensões inválidas pro NV12".into());
        }
        mf_startup()?;
        unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 2)
                .map_err(|e| format!("MFCreateAttributes: {e}"))?;
            let attributes = attributes.ok_or("atributos ausentes")?;
            attributes
                .SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)
                .map_err(|e| format!("habilitar hardware transforms: {e}"))?;
            // Sem URL/arquivo, o container precisa ser dito
            // explicitamente: MP4 em memória.
            attributes
                .SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)
                .map_err(|e| format!("container MP4 do bench: {e}"))?;
            let mem_stream = CreateStreamOnHGlobal(HGLOBAL(std::ptr::null_mut()), true)
                .map_err(|e| format!("CreateStreamOnHGlobal bench: {e}"))?;
            let byte_stream = MFCreateMFByteStreamOnStream(&mem_stream)
                .map_err(|e| format!("MFCreateMFByteStreamOnStream bench: {e}"))?;
            let writer = MFCreateSinkWriterFromURL(None, &byte_stream, &attributes)
                .map_err(|e| format!("MFCreateSinkWriterFromURL: {e}"))?;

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
                .SetUINT64(&MF_MT_FRAME_RATE, (30u64 << 32) | 1)
                .map_err(|e| e.to_string())?;
            output
                .SetUINT32(&MF_MT_INTERLACE_MODE, 2) // progressivo
                .map_err(|e| e.to_string())?;
            let stream = writer
                .AddStream(&output)
                .map_err(|e| format!("AddStream H.264: {e}"))?;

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
                .SetUINT64(&MF_MT_FRAME_RATE, (30u64 << 32) | 1)
                .map_err(|e| e.to_string())?;
            input
                .SetUINT32(&MF_MT_INTERLACE_MODE, 2)
                .map_err(|e| e.to_string())?;
            writer
                .SetInputMediaType(stream, &input, None)
                .map_err(|e| format!("SetInputMediaType NV12: {e}"))?;
            writer
                .BeginWriting()
                .map_err(|e| format!("BeginWriting: {e}"))?;
            // O cabeçalho MP4 já escrito não conta como bitrate.
            let last_bytes = byte_stream.GetLength().unwrap_or(0);
            Ok(Self {
                writer,
                byte_stream,
                stream,
                width,
                height,
                frame_index: 0,
                last_bytes,
                nv12: Vec::new(),
            })
        }
    }

    /// Encoda um frame BGRA/RGBA (stride = largura do preset × 4).
    /// Devolve (ms gastos na conversão NV12 + entrega ao encoder,
    /// bytes novos no sink em memória).
    pub fn encode(
        &mut self,
        frame: &[u8],
        frame_width: u32,
        bgra: bool,
    ) -> Result<(f64, u64), String> {
        let started = std::time::Instant::now();
        bgra_to_nv12(
            frame,
            frame_width,
            self.width,
            self.height,
            bgra,
            &mut self.nv12,
        );
        unsafe {
            let buffer = MFCreateMemoryBuffer(self.nv12.len() as u32)
                .map_err(|e| format!("MFCreateMemoryBuffer: {e}"))?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            buffer
                .Lock(&mut ptr, None, None)
                .map_err(|e| format!("Lock buffer: {e}"))?;
            std::ptr::copy_nonoverlapping(self.nv12.as_ptr(), ptr, self.nv12.len());
            buffer.Unlock().map_err(|e| e.to_string())?;
            buffer
                .SetCurrentLength(self.nv12.len() as u32)
                .map_err(|e| e.to_string())?;
            let sample = MFCreateSample().map_err(|e| e.to_string())?;
            sample.AddBuffer(&buffer).map_err(|e| e.to_string())?;
            // 30 fps nominais: duração/tempo em unidades de 100 ns.
            sample
                .SetSampleDuration(333_333)
                .map_err(|e| e.to_string())?;
            sample
                .SetSampleTime(self.frame_index * 333_333)
                .map_err(|e| e.to_string())?;
            self.writer
                .WriteSample(self.stream, &sample)
                .map_err(|e| format!("WriteSample: {e}"))?;
        }
        self.frame_index += 1;
        let bytes = unsafe { self.byte_stream.GetLength() }.unwrap_or(self.last_bytes);
        let delta = bytes.saturating_sub(self.last_bytes);
        self.last_bytes = bytes;
        Ok((started.elapsed().as_secs_f64() * 1000.0, delta))
    }
}

impl Drop for HwEncodeBench {
    fn drop(&mut self) {
        // Sem MFShutdown: o MF é do processo (sondagem e bench
        // recriado compartilham) e o mf_startup só roda uma vez.
        unsafe {
            let _ = self.writer.Finalize();
        }
    }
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
