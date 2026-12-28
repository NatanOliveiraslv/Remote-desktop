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
//! Caminho nativo, sondado na inicialização da sessão e sempre
//! ativo: captura Desktop Duplication preferida e cadeia de
//! encoders H.264 direta via IMFTransform entregando Annex-B pra
//! track de vídeo WebRTC. Opt-out de diagnóstico: `ORBITA_DXGI=0`
//! (também `false`/`off`) volta pra GDI + tiles JPEG;
//! `ORBITA_DXGI=0` com `ORBITA_DXGI_ENCODE=1` roda a cadeia de
//! encoders em modo bench (mede e descarta, tiles entregues).
//! Qualquer falha aqui devolve o controle pro GDI/tiles na mesma
//! volta, sem derrubar a sessão.

use windows::core::Interface;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    ID3D11VideoContext, ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
    ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_STAGING, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_COLOR_SPACE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT,
    D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_MODE_ROTATION_IDENTITY, DXGI_RATIONAL,
    DXGI_SAMPLE_DESC,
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
    /// Frame adquirido. `content_changed` vem dos metadados da
    /// duplicação (`AccumulatedFrames`): falso = só o ponteiro se
    /// moveu, a imagem é a mesma — é o sinal de tela estática sem
    /// precisar de hash/diff em CPU. Com `copy_cpu` falso, `out`
    /// não é tocado: o frame vive só na textura GPU retida
    /// (`gpu_frame`), e `readback_gpu` materializa a cópia CPU sob
    /// demanda (fallback pros tiles na mesma volta).
    Frame { content_changed: bool },
    /// Nada mudou desde o último frame (timeout do AcquireNextFrame):
    /// o chamador reaproveita o frame anterior — tela parada custa ~0.
    NoChange,
    /// Falha (access lost em UAC/lock/troca de resolução etc.):
    /// chamador cai pro GDI nesta volta e tenta recriar depois.
    Failed(String),
}

/// Frame BGRA residente na GPU (textura própria, tamanho da fonte),
/// pronto pra conversão BGRA→NV12 pelo video processor D3D11 sem
/// voltar pra CPU. Clone é só AddRef COM.
#[derive(Clone)]
pub struct GpuFrame {
    texture: ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
    /// Slot do pool em uso pela thread do encoder (caixa de correio
    /// ou encode em andamento): a captura não sobrescreve um slot
    /// ocupado enquanto houver outro livre. Quem consome o frame
    /// (worker do encoder) libera ao terminar/descartar.
    busy: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

// As interfaces COM do crate `windows` não são Send, mas a textura
// é um objeto D3D11 livre de apartamento (device
// multithread-protected) e só é lida pela thread do encoder depois
// de depositada na caixa; a captura escreve em outro slot do pool.
unsafe impl Send for GpuFrame {}

impl GpuFrame {
    pub fn mark_busy(&self) {
        if let Some(busy) = &self.busy {
            busy.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    pub fn release(&self) {
        if let Some(busy) = &self.busy {
            busy.store(false, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// Captura Desktop Duplication já reduzida pro tamanho do preset.
/// Cada frame novo é copiado GPU→GPU pra uma textura própria — é
/// ela que alimenta a conversão NV12 na GPU quando a track H.264
/// está ativa. A cópia pra CPU (staging + Map + downscale) só roda
/// quando pedida (`copy_cpu`): com a track de vídeo entregando, ela
/// e o diff de tiles saíam do caminho — medido no notebook
/// (2026-12-28), a captura bruta subia pra 13–27 ms sob carga só
/// com esse trabalho disputando CPU com servidor+client+YouTube,
/// mesmo com conversão GPU a 0,1–0,4 ms/frame. A textura da
/// duplicação em si não pode ser retida (precisa do ReleaseFrame),
/// daí a cópia GPU→GPU; é dela que o `readback_gpu` lê se o vídeo
/// cair e os tiles precisarem do frame na mesma volta.
struct GpuSlot {
    texture: ID3D11Texture2D,
    busy: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

pub struct DxgiCapture {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    staging: Option<ID3D11Texture2D>,
    staging_size: (u32, u32),
    /// Pool de texturas BGRA retidas em rodízio: o encoder roda em
    /// thread própria e pode estar lendo o frame anterior enquanto
    /// a captura já copia o próximo — uma textura só seria
    /// sobrescrita no meio da conversão. 4 slots: 1 encodando +
    /// 1 na caixa de correio + 1 sendo escrito + folga.
    gpu_pool: Vec<GpuSlot>,
    gpu_latest: Option<usize>,
    gpu_next: usize,
    gpu_size: (u32, u32),
    /// Capturas que sobrescreveram um slot ainda ocupado (encoder
    /// atrasado além do pool): o frame em encode pode misturar
    /// conteúdo; o próximo keyframe/refinamento recompõe.
    pub gpu_overwrites: u64,
    /// Último erro da cópia GPU (a captura CPU segue; quem chama
    /// loga uma vez e o encoder cai pra conversão CPU).
    pub gpu_copy_error: Option<String>,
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
                                gpu_pool: Vec::new(),
                                gpu_latest: None,
                                gpu_next: 0,
                                gpu_size: (0, 0),
                                gpu_overwrites: 0,
                                gpu_copy_error: None,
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

    /// Último frame novo residente na GPU (em tela parada, o frame
    /// anterior — é o que o frame de manutenção reapresenta).
    pub fn gpu_frame(&self) -> Option<GpuFrame> {
        let slot = self.gpu_pool.get(self.gpu_latest?)?;
        Some(GpuFrame {
            texture: slot.texture.clone(),
            width: self.gpu_size.0,
            height: self.gpu_size.1,
            busy: Some(slot.busy.clone()),
        })
    }

    fn ensure_gpu_pool(&mut self, width: u32, height: u32) -> Result<(), String> {
        if !self.gpu_pool.is_empty() && self.gpu_size == (width, height) {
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
                Usage: D3D11_USAGE_DEFAULT,
                // Entrada do video processor: render target + shader
                // resource é a combinação que os drivers aceitam pra
                // input view de textura BGRA.
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut pool = Vec::with_capacity(4);
            for _ in 0..4 {
                let mut texture: Option<ID3D11Texture2D> = None;
                self.device
                    .CreateTexture2D(&desc, None, Some(&mut texture))
                    .map_err(|e| stage_error("CreateTexture2D-gpu-frame", &e))?;
                pool.push(GpuSlot {
                    texture: texture.ok_or("CreateTexture2D-gpu-frame sem textura")?,
                    busy: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                });
            }
            self.gpu_pool = pool;
            self.gpu_latest = None;
            self.gpu_next = 0;
            self.gpu_size = (width, height);
            Ok(())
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

    /// Copia uma textura BGRA (fonte) pra CPU já reduzida pro
    /// tamanho do preset: staging + Map + downscale nearest
    /// respeitando o RowPitch. É o trabalho que sai do caminho
    /// quando a track H.264 está entregando.
    fn copy_texture_to_cpu(
        &mut self,
        texture: &ID3D11Texture2D,
        src_w: u32,
        src_h: u32,
        out: &mut Vec<u8>,
    ) -> Result<(), String> {
        unsafe {
            self.ensure_staging(src_w, src_h)?;
            let staging = self.staging.as_ref().ok_or("staging ausente")?;
            self.context.CopyResource(staging, texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| format!("Map staging: {e}"))?;
            let pitch = mapped.RowPitch as usize;
            let src = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * src_h as usize);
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
        }
    }

    /// Materializa em CPU o último frame retido na GPU. Usado só
    /// no fallback: a track caiu/encoder falhou nesta volta e os
    /// tiles precisam do frame atual sem esperar a próxima
    /// captura. Custa o readback uma vez, não por frame.
    pub fn readback_gpu(&mut self, out: &mut Vec<u8>) -> Result<(), String> {
        let texture = self
            .gpu_latest
            .and_then(|index| self.gpu_pool.get(index))
            .map(|slot| slot.texture.clone())
            .ok_or("sem frame retido na GPU pra readback")?;
        let (w, h) = self.gpu_size;
        self.copy_texture_to_cpu(&texture, w, h, out)
    }

    /// Adquire o próximo frame da duplicação. Com `copy_cpu`
    /// falso (track H.264 entregando), só a cópia GPU→GPU roda:
    /// nada de staging/Map/downscale em CPU, e `out` fica intacto
    /// (pode estar velho — quem chama não pode usá-lo sem antes
    /// pedir `readback_gpu`).
    pub fn capture(&mut self, out: &mut Vec<u8>, copy_cpu: bool) -> DxgiOutcome {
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
            // Metadados da duplicação: AccumulatedFrames conta
            // frames de imagem acumulados; zero = só o ponteiro se
            // moveu (LastMouseUpdateTime), a imagem é a mesma. É o
            // sinal de conteúdo novo sem hash em CPU.
            let content_changed = frame_info.AccumulatedFrames > 0;
            let result = (|| -> Result<(), String> {
                let resource = resource.ok_or("frame sem recurso")?;
                let texture: ID3D11Texture2D = resource
                    .cast()
                    .map_err(|e| format!("recurso não é textura 2D: {e}"))?;
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                texture.GetDesc(&mut desc);
                self.source_size = (desc.Width, desc.Height);
                // Só ponteiro moveu e já temos o frame retido: nem a
                // cópia GPU→GPU precisa rodar, a imagem é a mesma.
                if !content_changed && self.gpu_latest.is_some() && (!copy_cpu || !out.is_empty()) {
                    return Ok(());
                }
                // Cópia GPU→GPU pra textura própria: a da duplicação
                // morre no ReleaseFrame, e é esta que o video
                // processor converte pra NV12 sem voltar pra CPU.
                // Falha aqui não derruba a captura — só desliga o
                // caminho GPU (encoder volta pra conversão CPU, e
                // quem chama volta a pedir a cópia CPU).
                match self.ensure_gpu_pool(desc.Width, desc.Height) {
                    Ok(()) => {
                        // Próximo slot livre a partir do rodízio; se
                        // todos estão com o encoder (atraso além do
                        // pool), sobrescreve o do rodízio e conta —
                        // capturar não espera o encoder nunca.
                        let len = self.gpu_pool.len();
                        let mut slot_index = self.gpu_next % len;
                        for offset in 0..len {
                            let candidate = (self.gpu_next + offset) % len;
                            if !self.gpu_pool[candidate]
                                .busy
                                .load(std::sync::atomic::Ordering::Relaxed)
                            {
                                slot_index = candidate;
                                break;
                            }
                            if offset == len - 1 {
                                self.gpu_overwrites += 1;
                            }
                        }
                        self.context
                            .CopyResource(&self.gpu_pool[slot_index].texture, &texture);
                        self.gpu_latest = Some(slot_index);
                        self.gpu_next = (slot_index + 1) % len;
                        self.gpu_copy_error = None;
                    }
                    Err(e) => {
                        self.gpu_pool.clear();
                        self.gpu_latest = None;
                        self.gpu_size = (0, 0);
                        self.gpu_copy_error = Some(e);
                    }
                }
                if copy_cpu {
                    self.copy_texture_to_cpu(&texture, desc.Width, desc.Height, out)?;
                }
                Ok(())
            })();
            let _ = self.duplication.ReleaseFrame();
            match result {
                Ok(()) => DxgiOutcome::Frame { content_changed },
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
    eAVEncCommonRateControlMode_CBR, eAVEncH264VProfile_Base, eAVScenarioInfo_DisplayRemoting,
    CODECAPI_AVEncCommonBufferSize, CODECAPI_AVEncCommonLowLatency,
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonQualityVsSpeed,
    CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVDefaultBPictureCount,
    CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVEncVideoMaxQP,
    CODECAPI_AVLowLatencyMode, CODECAPI_AVScenarioInfo, ICodecAPI, IMFActivate,
    IMFDXGIDeviceManager, IMFMediaEventGenerator, IMFMediaType, IMFSample, IMFShutdown,
    IMFTransform, MEError, METransformDrainComplete, METransformHaveOutput, METransformMarker,
    METransformNeedInput, MFCreateAlignedMemoryBuffer, MFCreateDXGIDeviceManager,
    MFCreateDXGISurfaceBuffer, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFMediaType_Video, MFNominalRange_16_235, MFSampleExtension_CleanPoint,
    MFSampleExtension_VideoEncodeQP, MFStartup, MFTEnumEx, MFT_FRIENDLY_NAME_Attribute,
    MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12, MFVideoTransferMatrix_BT601,
    MFSTARTUP_FULL, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG, MFT_ENUM_FLAG_HARDWARE,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_END_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_DATA_BUFFER_FORMAT_CHANGE, MFT_OUTPUT_DATA_BUFFER_INCOMPLETE,
    MFT_OUTPUT_DATA_BUFFER_NO_SAMPLE, MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MF_EVENT_FLAG_NO_WAIT,
    MF_EVENT_MFT_INPUT_STREAM_ID, MF_E_NOTACCEPTING, MF_E_NO_EVENTS_AVAILABLE, MF_E_NO_MORE_TYPES,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_LOW_LATENCY,
    MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_AVG_BITRATE, MF_MT_COMPRESSED, MF_MT_DEFAULT_STRIDE,
    MF_MT_FIXED_SIZE_SAMPLES, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_PIXEL_ASPECT_RATIO,
    MF_MT_SAMPLE_SIZE, MF_MT_SUBTYPE, MF_MT_VIDEO_LEVEL, MF_MT_VIDEO_NOMINAL_RANGE,
    MF_MT_YUV_MATRIX, MF_SA_D3D11_AWARE, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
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

/// Contadores acumulados da cadeia H.264. O chamador tira deltas
/// por segundo: é o que separa conversão, espera de crédito e
/// trabalho do transform — antes tudo caía num `hw-enc` só.
#[derive(Clone, Copy, Default)]
pub struct EncoderStats {
    pub fed: u64,
    pub delivered: u64,
    pub dropped_no_credit: u64,
    /// Frames descartados na caixa de correio do worker porque o
    /// encoder atrasou e um frame mais novo tomou o lugar
    /// (latest-frame-wins): a captura nunca espera o transform.
    pub dropped_encoder_lag: u64,
    pub conversion_ms: f64,
    /// Frames convertidos na GPU vs CPU: é o que diz no log [video]
    /// qual caminho produziu o ms/frame de conversão.
    pub gpu_conversions: u64,
    pub cpu_conversions: u64,
    pub wait_ms: f64,
    pub process_ms: f64,
    pub bytes: u64,
    pub qp_sum: u64,
    pub qp_frames: u64,
}

/// Resultado de uma chamada de encode. `fed` importa pro chamador:
/// frame aceito pelo encoder confirma os hashes mesmo se a saída
/// só vier na volta seguinte (pipeline de um frame); frame sem
/// crédito é descartado de forma consciente e NÃO confirma — a
/// próxima captura reapresenta a tela mais nova.
pub struct EncodeOutcome {
    /// Saídas coletadas nesta chamada, uma por frame codificado
    /// (pode ser mais de uma quando o pipeline drena).
    pub frames: Vec<EncodedFrame>,
    pub fed: bool,
    pub dropped_no_credit: bool,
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

/// Conversão BGRA→NV12 na GPU via video processor D3D11, sobre o
/// mesmo device da duplicação. A textura NV12 de saída vai direto
/// pro MFT como superfície DXGI — nenhum byte volta pra CPU.
///
/// Pool de 4 texturas de saída em rodízio: o MFT assíncrono pode
/// ainda estar lendo a textura do frame anterior nas threads do
/// Media Foundation enquanto convertemos o próximo; reutilizar a
/// mesma sobrescreveria o frame em encode. Com 4, cada textura só
/// volta a ser escrita 4 frames depois de entregue.
///
/// Cor: entrada BGRA faixa cheia (desktop), saída NV12 BT.601 faixa
/// limitada — a mesma que a conversão CPU produz e que o tipo de
/// entrada do MFT declara (MF_MT_YUV_MATRIX BT601, nominal 16–235),
/// pra não mudar a imagem ao trocar de caminho.
struct GpuNv12Converter {
    _device: ID3D11Device,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    input_size: (u32, u32),
    _output_size: (u32, u32),
    /// Input view cacheada por identidade da textura de entrada
    /// (a captura reutiliza o mesmo objeto; troca de resolução cria
    /// outro e a view é refeita).
    input_view: Option<(usize, ID3D11VideoProcessorInputView)>,
    outputs: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    next_output: usize,
    output_frame: u32,
}

impl GpuNv12Converter {
    fn new(
        device: ID3D11Device,
        input_width: u32,
        input_height: u32,
        output_width: u32,
        output_height: u32,
    ) -> Result<Self, String> {
        unsafe {
            let video_device = device
                .cast::<ID3D11VideoDevice>()
                .map_err(|e| stage_error("QueryInterface-ID3D11VideoDevice-gpu", &e))?;
            let context = device
                .GetImmediateContext()
                .map_err(|e| stage_error("GetImmediateContext-gpu", &e))?;
            let video_context = context
                .cast::<ID3D11VideoContext>()
                .map_err(|e| stage_error("QueryInterface-ID3D11VideoContext-gpu", &e))?;
            let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL {
                    Numerator: 30,
                    Denominator: 1,
                },
                InputWidth: input_width,
                InputHeight: input_height,
                OutputFrameRate: DXGI_RATIONAL {
                    Numerator: 30,
                    Denominator: 1,
                },
                OutputWidth: output_width,
                OutputHeight: output_height,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };
            let enumerator = video_device
                .CreateVideoProcessorEnumerator(&content)
                .map_err(|e| stage_error("CreateVideoProcessorEnumerator-gpu", &e))?;
            // Formatos têm que ser suportados nos papéis certos;
            // sem isso o blit falharia por frame sem diagnóstico.
            let input_support = enumerator
                .CheckVideoProcessorFormat(DXGI_FORMAT_B8G8R8A8_UNORM)
                .map_err(|e| stage_error("CheckVideoProcessorFormat-BGRA-gpu", &e))?;
            if input_support & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT.0 as u32 == 0 {
                return Err(format!(
                    "etapa=CheckVideoProcessorFormat-BGRA-gpu sem suporte de entrada (flags=0x{input_support:X})"
                ));
            }
            let output_support = enumerator
                .CheckVideoProcessorFormat(DXGI_FORMAT_NV12)
                .map_err(|e| stage_error("CheckVideoProcessorFormat-NV12-gpu", &e))?;
            if output_support & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT.0 as u32 == 0 {
                return Err(format!(
                    "etapa=CheckVideoProcessorFormat-NV12-gpu sem suporte de saída (flags=0x{output_support:X})"
                ));
            }
            let mut caps = Default::default();
            enumerator
                .GetVideoProcessorCaps(&mut caps)
                .map_err(|e| stage_error("GetVideoProcessorCaps-gpu", &e))?;
            if caps.RateConversionCapsCount == 0 {
                return Err(
                    "etapa=GetVideoProcessorCaps-gpu nenhuma conversão de taxa disponível".into(),
                );
            }
            let processor = video_device
                .CreateVideoProcessor(&enumerator, 0)
                .map_err(|e| stage_error("CreateVideoProcessor-gpu", &e))?;

            // D3D11_VIDEO_PROCESSOR_COLOR_SPACE é bitfield sem
            // helpers na crate: Usage:1, RGB_Range:1,
            // YCbCr_Matrix:1 (0=BT.601), YCbCr_xvYCC:1,
            // Nominal_Range:2 (1=16–235, 2=0–255), Reserved:26.
            // Entrada: RGB faixa cheia. Saída: YCbCr BT.601 limitada.
            let input_color = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 2 << 4 };
            let output_color = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 1 << 4 };
            video_context.VideoProcessorSetStreamColorSpace(&processor, 0, &input_color);
            video_context.VideoProcessorSetOutputColorSpace(&processor, &output_color);
            video_context.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            // Sem "melhorias" automáticas do driver: latência e
            // imagem previsíveis, iguais às da conversão CPU.
            video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            let source_rect = RECT {
                left: 0,
                top: 0,
                right: input_width as i32,
                bottom: input_height as i32,
            };
            let dest_rect = RECT {
                left: 0,
                top: 0,
                right: output_width as i32,
                bottom: output_height as i32,
            };
            video_context.VideoProcessorSetStreamSourceRect(
                &processor,
                0,
                true,
                Some(&source_rect),
            );
            video_context.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&dest_rect));
            video_context.VideoProcessorSetOutputTargetRect(&processor, true, Some(&dest_rect));

            // Pool de texturas NV12 de saída (ver comentário da
            // struct): render target é o bind que o video processor
            // exige pra output view.
            let mut outputs = Vec::new();
            for _ in 0..4 {
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: output_width,
                    Height: output_height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_NV12,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                let mut texture: Option<ID3D11Texture2D> = None;
                device
                    .CreateTexture2D(&desc, None, Some(&mut texture))
                    .map_err(|e| stage_error("CreateTexture2D-NV12-gpu", &e))?;
                let texture =
                    texture.ok_or("etapa=CreateTexture2D-NV12-gpu textura nula".to_string())?;
                let view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                    },
                };
                let mut view: Option<ID3D11VideoProcessorOutputView> = None;
                video_device
                    .CreateVideoProcessorOutputView(
                        &texture,
                        &enumerator,
                        &view_desc,
                        Some(&mut view),
                    )
                    .map_err(|e| stage_error("CreateVideoProcessorOutputView-gpu", &e))?;
                let view =
                    view.ok_or("etapa=CreateVideoProcessorOutputView-gpu view nula".to_string())?;
                outputs.push((texture, view));
            }

            Ok(Self {
                _device: device,
                video_device,
                video_context,
                enumerator,
                processor,
                input_size: (input_width, input_height),
                _output_size: (output_width, output_height),
                input_view: None,
                outputs,
                next_output: 0,
                output_frame: 0,
            })
        }
    }

    fn input_size(&self) -> (u32, u32) {
        self.input_size
    }

    /// Converte um frame BGRA e devolve a textura NV12 pronta pro
    /// MFT. O tempo medido pelo chamador é o da submissão do blit
    /// (a GPU executa na fila do mesmo device; o MFT consome na
    /// mesma fila via device manager).
    fn convert(
        &mut self,
        input: &ID3D11Texture2D,
        width: u32,
        height: u32,
    ) -> Result<ID3D11Texture2D, String> {
        if (width, height) != self.input_size {
            return Err(format!(
                "etapa=conversão-GPU tamanho de entrada mudou ({}x{} -> {}x{})",
                self.input_size.0, self.input_size.1, width, height
            ));
        }
        unsafe {
            let input_ptr = input.as_raw() as usize;
            let needs_view = self
                .input_view
                .as_ref()
                .map(|(ptr, _)| *ptr != input_ptr)
                .unwrap_or(true);
            if needs_view {
                let view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPIV {
                            MipSlice: 0,
                            ArraySlice: 0,
                        },
                    },
                };
                let mut view: Option<ID3D11VideoProcessorInputView> = None;
                self.video_device
                    .CreateVideoProcessorInputView(
                        input,
                        &self.enumerator,
                        &view_desc,
                        Some(&mut view),
                    )
                    .map_err(|e| stage_error("CreateVideoProcessorInputView-gpu", &e))?;
                let view =
                    view.ok_or("etapa=CreateVideoProcessorInputView-gpu view nula".to_string())?;
                self.input_view = Some((input_ptr, view));
            }
            let (_, input_view) = self.input_view.as_ref().unwrap();
            let slot = self.next_output;
            self.next_output = (self.next_output + 1) % self.outputs.len();
            let (output_texture, output_view) = &self.outputs[slot];
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                OutputIndex: 0,
                InputFrameOrField: self.output_frame,
                PastFrames: 0,
                FutureFrames: 0,
                ppPastSurfaces: std::ptr::null_mut(),
                pInputSurface: std::mem::ManuallyDrop::new(Some(input_view.clone())),
                ppFutureSurfaces: std::ptr::null_mut(),
                ppPastSurfacesRight: std::ptr::null_mut(),
                pInputSurfaceRight: std::mem::ManuallyDrop::new(None),
                ppFutureSurfacesRight: std::ptr::null_mut(),
            };
            let result = self.video_context.VideoProcessorBlt(
                &self.processor,
                output_view,
                self.output_frame,
                std::slice::from_ref(&stream),
            );
            // A view clonada na stream é nossa: solta a referência.
            let _ = std::mem::ManuallyDrop::take(&mut stream.pInputSurface);
            result.map_err(|e| stage_error("VideoProcessorBlt-gpu", &e))?;
            self.output_frame = self.output_frame.wrapping_add(1);
            Ok(output_texture.clone())
        }
    }
}

/// Encoder H.264 com fallback entre topologias. Construção ou encode
/// falhando numa tentativa avança para a próxima e reapresenta o
/// mesmo frame; só devolve `Err` quando todas falham, caso em que o
/// chamador segue nos tiles JPEG sem derrubar a sessão.
// Idem: a cadeia inteira (transform MFT, device manager, conversor
// GPU) muda pra thread do encoder e só é tocada lá; o worker entra
// em apartamento COM multithread antes de usá-la.
unsafe impl Send for H264EncoderChain {}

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
    /// Stats de tentativas já aposentadas (a vigente soma por cima).
    retired_stats: EncoderStats,
    conversion_threads: usize,
    /// Conversor BGRA→NV12 na GPU (video processor D3D11), criado
    /// preguiçosamente no primeiro frame com textura GPU e só na
    /// tentativa com device manager — é a única em que o MFT aceita
    /// superfície DXGI. Falha desliga o caminho GPU pelo resto da
    /// sessão (motivo guardado) e a conversão CPU assume o mesmo
    /// frame, sem aposentar o encoder.
    gpu_converter: Option<GpuNv12Converter>,
    gpu_disabled_reason: Option<String>,
    gpu_logged_active: bool,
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
            retired_stats: EncoderStats::default(),
            conversion_threads: std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .clamp(1, 4),
            gpu_converter: None,
            gpu_disabled_reason: None,
            gpu_logged_active: false,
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

    /// A próxima alimentação usaria a textura GPU direto (tentativa
    /// com device manager, conversão GPU não desligada e textura
    /// em mãos)? Só então quem chama pode pular a cópia CPU do
    /// frame: nas tentativas sem manager e com a conversão GPU
    /// desligada, o encoder lê o frame BGRA em CPU. Se a conversão
    /// GPU falhar no meio de um encode, aquele frame sai da cópia
    /// CPU anterior (keyframe forçado) e da volta seguinte em
    /// diante isto volta falso e a cópia CPU retoma.
    pub fn uses_gpu_input(&self, gpu_frame_available: bool) -> bool {
        if !gpu_frame_available || self.gpu_disabled_reason.is_some() {
            return false;
        }
        match self.current.as_ref() {
            Some(encoder) => encoder.spec.use_d3d_manager,
            None => ENCODER_ATTEMPTS
                .get(self.attempt_index)
                .map(|spec| spec.use_d3d_manager)
                .unwrap_or(false),
        }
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

    pub fn stats(&self) -> EncoderStats {
        let mut stats = self.retired_stats;
        if let Some(encoder) = &self.current {
            let current = encoder.stats();
            stats.fed += current.fed;
            stats.delivered += current.delivered;
            stats.dropped_no_credit += current.dropped_no_credit;
            stats.conversion_ms += current.conversion_ms;
            stats.gpu_conversions += current.gpu_conversions;
            stats.cpu_conversions += current.cpu_conversions;
            stats.wait_ms += current.wait_ms;
            stats.process_ms += current.process_ms;
            stats.bytes += current.bytes;
            stats.qp_sum += current.qp_sum;
            stats.qp_frames += current.qp_frames;
        }
        stats
    }

    fn retire_current(&mut self, encoder: MftH264Encoder, spec: AttemptSpec, error: &str) {
        let stats = encoder.stats();
        self.retired_stats.fed += stats.fed;
        self.retired_stats.delivered += stats.delivered;
        self.retired_stats.dropped_no_credit += stats.dropped_no_credit;
        self.retired_stats.conversion_ms += stats.conversion_ms;
        self.retired_stats.gpu_conversions += stats.gpu_conversions;
        self.retired_stats.cpu_conversions += stats.cpu_conversions;
        self.retired_stats.wait_ms += stats.wait_ms;
        self.retired_stats.process_ms += stats.process_ms;
        self.retired_stats.bytes += stats.bytes;
        self.retired_stats.qp_sum += stats.qp_sum;
        self.retired_stats.qp_frames += stats.qp_frames;
        self.failures.push(format!("{}: {error}", spec.label));
        drop(encoder);
        self.attempt_index += 1;
        self.force_next_keyframe = true;
    }

    /// Encoda um frame BGRA/RGBA sem bloquear a captura: só converte
    /// e alimenta se houver crédito `METransformNeedInput`; sem
    /// crédito, descarta este frame (contado) e a próxima captura
    /// reapresenta a tela mais nova. A saída normalmente é a do
    /// frame anterior (pipeline de um frame, ~33 ms a 30 fps) —
    /// esperar por ela dentro da volta era o que derrubava o FPS
    /// (hw-enc de 30–61 ms medido no notebook em 2026-12-27).
    /// Falha de uma tentativa reapresenta o mesmo frame na próxima,
    /// sempre forçando keyframe.
    ///
    /// Com `gpu_frame` (textura BGRA da duplicação) e a tentativa
    /// com device manager vigente, a conversão BGRA→NV12 roda na
    /// GPU (video processor D3D11) e a textura NV12 vai direto pro
    /// MFT como superfície DXGI — sem voltar pra CPU. Medido no
    /// notebook (2026-12-27): a conversão CPU disparava pra
    /// 17–71 ms/frame sob carga (agent+servidor+client+YouTube) e
    /// derrubava o vídeo pra ~15–20 fps, com o transform a ~6 ms.
    /// Qualquer falha do caminho GPU desliga ele pelo resto da
    /// sessão (motivo no log) e este mesmo frame segue pela
    /// conversão CPU — o encoder não é aposentado por isso.
    pub fn encode(
        &mut self,
        frame: &[u8],
        frame_width: u32,
        bgra: bool,
        gpu_frame: Option<&GpuFrame>,
        force_keyframe: bool,
    ) -> Result<EncodeOutcome, String> {
        let started = std::time::Instant::now();
        let stride = frame_width as usize * 4;
        let needed = stride
            .saturating_mul(self.height.saturating_sub(1) as usize)
            .saturating_add(self.width as usize * 4);
        // Job só-GPU (worker do encoder com a cópia CPU pulada) não
        // carrega frame em CPU: a validação só vale quando a
        // conversão CPU pode ser o caminho.
        let gpu_only = gpu_frame.is_some() && self.uses_gpu_input(true);
        if !gpu_only && (frame_width < self.width || frame.len() < needed) {
            return Err(format!(
                "etapa=validar-frame frame {}x{} com {} bytes, esperado pelo menos {needed}",
                frame_width,
                self.height,
                frame.len()
            ));
        }

        let mut force = force_keyframe || self.force_next_keyframe;
        let mut converted = false;
        loop {
            self.ensure_current();
            let Some(mut encoder) = self.current.take() else {
                return Err(self.failure_summary());
            };
            let spec = encoder.spec;
            // Crédito primeiro, conversão depois: converter 1080p
            // pra descartar por falta de crédito era CPU jogada fora
            // exatamente quando o encoder já estava atrasado.
            let ready = encoder.ready();
            self.diagnostics.extend(encoder.take_diagnostics());
            let (can_feed, can_collect) = match ready {
                Ok(ready) => ready,
                Err(error) => {
                    self.diagnostics.push(format!(
                        "[dxgi] encoder H.264 tentativa {}: falhou ao sondar créditos: {error}",
                        spec.label
                    ));
                    self.retire_current(encoder, spec, &error);
                    force = true;
                    if self.attempt_index >= ENCODER_ATTEMPTS.len() {
                        self.diagnostics.push(
                            "[dxgi] encoder H.264: todas as tentativas falharam; voltando pros tiles JPEG"
                                .into(),
                        );
                        return Err(self.failure_summary());
                    }
                    continue;
                }
            };
            if !can_feed && !can_collect {
                encoder.note_dropped_no_credit();
                let stalled = encoder.check_no_progress();
                self.current = Some(encoder);
                if let Err(error) = stalled {
                    // Sem crédito e sem saída há ~1 s: tentativa
                    // travada, avança a cadeia com este mesmo frame.
                    let encoder = self.current.take().unwrap();
                    self.diagnostics.push(format!(
                        "[dxgi] encoder H.264 tentativa {}: travado sem crédito/saída: {error}",
                        spec.label
                    ));
                    self.retire_current(encoder, spec, &error);
                    force = true;
                    if self.attempt_index >= ENCODER_ATTEMPTS.len() {
                        return Err(self.failure_summary());
                    }
                    continue;
                }
                return Ok(EncodeOutcome {
                    frames: Vec::new(),
                    fed: false,
                    dropped_no_credit: true,
                });
            }
            // Coletar saída libera o crédito de entrada do próximo
            // frame: quem só coleta e volta perde este frame sem
            // nem contar descarte — era o teto de ~15 fps medido no
            // notebook (captura 23–30/s, alimentados 11–15/s,
            // descartados-sem-crédito ~0). A ordem certa numa volta
            // só: drena saída, relê os créditos, alimenta ESTE frame
            // se o crédito chegou, drena de novo.
            let (enc_w, enc_h, conv_threads) = (self.width, self.height, self.conversion_threads);
            let nv12 = &mut self.nv12;
            let gpu_converter = &mut self.gpu_converter;
            let gpu_disabled_reason = &mut self.gpu_disabled_reason;
            let gpu_logged_active = &mut self.gpu_logged_active;
            let chain_diagnostics = &mut self.diagnostics;
            let chain_device = self.device.clone();
            let result: Result<EncodeOutcome, String> = (|| {
                let mut frames = Vec::new();
                let mut fed = false;
                let mut can_feed = can_feed;
                if !can_feed {
                    let outcome = encoder.poll_output()?;
                    frames.extend(outcome.frames);
                    can_feed = encoder.ready()?.0;
                }
                if can_feed {
                    // Caminho GPU: só na tentativa com device manager
                    // (única que aceita superfície DXGI) e com textura
                    // da duplicação em mãos. Crédito já confirmado —
                    // converter pra descartar continua proibido.
                    let mut gpu_outcome: Option<EncodeOutcome> = None;
                    if spec.use_d3d_manager && gpu_disabled_reason.is_none() {
                        if let Some(gpu) = gpu_frame {
                            let conversion_started = std::time::Instant::now();
                            let converted_gpu = (|| -> Result<ID3D11Texture2D, String> {
                                // Fonte mudou de tamanho (troca de
                                // resolução): recria o conversor em vez
                                // de desligar a GPU pelo resto da sessão.
                                if gpu_converter
                                    .as_ref()
                                    .map(|c| c.input_size() != (gpu.width, gpu.height))
                                    .unwrap_or(false)
                                {
                                    *gpu_converter = None;
                                }
                                if gpu_converter.is_none() {
                                    let device = chain_device.clone().ok_or(
                                        "etapa=conversão-GPU sem device D3D11 da duplicação",
                                    )?;
                                    *gpu_converter = Some(GpuNv12Converter::new(
                                        device, gpu.width, gpu.height, enc_w, enc_h,
                                    )?);
                                }
                                gpu_converter.as_mut().unwrap().convert(
                                    &gpu.texture,
                                    gpu.width,
                                    gpu.height,
                                )
                            })();
                            match converted_gpu {
                                Ok(nv12_texture) => {
                                    encoder.note_conversion(conversion_started.elapsed(), true);
                                    match encoder.encode_texture(&nv12_texture, force) {
                                        Ok(outcome) => {
                                            if !*gpu_logged_active {
                                                *gpu_logged_active = true;
                                                chain_diagnostics.push(
                                                    "[dxgi] conversão BGRA→NV12 na GPU ativa (video processor D3D11, textura NV12 direto pro MFT, sem voltar pra CPU)"
                                                        .into(),
                                                );
                                            }
                                            gpu_outcome = Some(outcome);
                                        }
                                        Err(error) if is_gpu_input_error(&error) => {
                                            // MFT recusou a superfície: desliga
                                            // a GPU e reapresenta o mesmo frame
                                            // em CPU, sem aposentar o encoder.
                                            chain_diagnostics.push(format!(
                                                "[dxgi] conversão GPU desligada ({error}); seguindo com conversão CPU"
                                            ));
                                            *gpu_disabled_reason = Some(error);
                                            *gpu_converter = None;
                                            // Saídas coletadas na tentativa GPU
                                            // podem ter se perdido: keyframe
                                            // recompõe a cadeia de predição.
                                            force = true;
                                        }
                                        Err(error) => return Err(error),
                                    }
                                }
                                Err(error) => {
                                    chain_diagnostics.push(format!(
                                        "[dxgi] conversão GPU indisponível ({error}); seguindo com conversão CPU"
                                    ));
                                    *gpu_disabled_reason = Some(error);
                                    *gpu_converter = None;
                                }
                            }
                        }
                    }
                    match gpu_outcome {
                        Some(outcome) => {
                            fed = outcome.fed;
                            frames.extend(outcome.frames);
                        }
                        None => {
                            if frame.len() < needed {
                                // Conversão GPU caiu neste job e não
                                // há frame CPU pra reapresentar:
                                // descarta este frame (contado como
                                // sem-crédito) com keyframe forçado;
                                // a próxima captura já copia pra CPU
                                // porque uses_gpu_input volta falso.
                                encoder.note_dropped_no_credit();
                                return Ok(EncodeOutcome {
                                    frames,
                                    fed: false,
                                    dropped_no_credit: true,
                                });
                            }
                            if !converted {
                                let conversion_started = std::time::Instant::now();
                                bgra_to_nv12(
                                    frame,
                                    frame_width,
                                    enc_w,
                                    enc_h,
                                    bgra,
                                    nv12,
                                    conv_threads,
                                );
                                encoder.note_conversion(conversion_started.elapsed(), false);
                                converted = true;
                            }
                            let outcome = encoder.encode_nv12(nv12, force)?;
                            fed = outcome.fed;
                            frames.extend(outcome.frames);
                        }
                    }
                }
                if !fed {
                    encoder.note_dropped_no_credit();
                    encoder.check_no_progress()?;
                }
                Ok(EncodeOutcome {
                    frames,
                    fed,
                    dropped_no_credit: !fed,
                })
            })();
            self.diagnostics.extend(encoder.take_diagnostics());
            match result {
                Ok(outcome) => {
                    let mut outcome = outcome;
                    if outcome.fed {
                        self.force_next_keyframe = false;
                    } else if gpu_only {
                        // Frame só-GPU descartado (conversão GPU caiu
                        // sem frame CPU): próximo frame é keyframe.
                        self.force_next_keyframe = true;
                    }
                    for encoded in outcome.frames.iter_mut() {
                        encoded.ms = started.elapsed().as_secs_f64() * 1000.0;
                    }
                    self.current = Some(encoder);
                    return Ok(outcome);
                }
                Err(error) => {
                    self.diagnostics.push(format!(
                        "[dxgi] encoder H.264 tentativa {}: falhou no encode: {error}",
                        spec.label
                    ));
                    self.retire_current(encoder, spec, &error);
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


    /// Coleta saída já submetida sem alimentar frame novo e sem
    /// esperar: usado quando a tela para, pra última mudança não
    /// ficar presa no pipeline até o próximo movimento.
    pub fn poll_output(&mut self) -> Result<EncodeOutcome, String> {
        self.ensure_current();
        let Some(mut encoder) = self.current.take() else {
            return Err(self.failure_summary());
        };
        let spec = encoder.spec;
        let result = encoder.poll_output();
        self.diagnostics.extend(encoder.take_diagnostics());
        match result {
            Ok(outcome) => {
                if !outcome.frames.is_empty() {
                    self.force_next_keyframe = false;
                }
                self.current = Some(encoder);
                Ok(outcome)
            }
            Err(error) => {
                self.diagnostics.push(format!(
                    "[dxgi] encoder H.264 tentativa {}: falhou ao coletar saída pendente: {error}",
                    spec.label
                ));
                self.retire_current(encoder, spec, &error);
                self.ensure_current();
                if self.current.is_some() {
                    self.diagnostics.push(
                        "[dxgi] encoder H.264: próxima tentativa entra no próximo frame com keyframe"
                            .into(),
                    );
                    Ok(EncodeOutcome {
                        frames: Vec::new(),
                        fed: false,
                        dropped_no_credit: false,
                    })
                } else {
                    Err(self.failure_summary())
                }
            }
        }
    }
}

// ---------------------------------------------------------------------
// Worker do encoder: thread própria com caixa de correio de 1 frame.
//
// Medido no notebook (2026-12-28, consolidação nativa): regime
// estável 27–30 entregues/s com captura bruta 0–1 ms, mas sob carga
// (decode do YouTube + encode Quick Sync + decode do client na mesma
// GPU integrada) o transform estourava pra 50–170 ms/frame e as
// capturas caíam pra 3–9/s — o ProcessInput/ProcessOutput síncrono
// rodava dentro da volta de captura, então a espera do encoder
// segurava a captura inteira. Agora quem espera é esta thread: a
// captura deposita o frame mais novo na caixa (latest-frame-wins,
// fila de no máximo 1 esperando + 1 encodando) e segue; frame
// substituído na caixa é descartado e contado
// (`descartados-atraso-encoder` no log [video]). O protocolo de
// créditos NeedInput/HaveOutput e o fallback pra tiles não mudam —
// só mudam de thread.

struct EncoderJob {
    /// Frame BGRA/RGBA em CPU; vazio em job só-GPU (cópia CPU
    /// pulada, textura alimenta a conversão na GPU).
    frame: Vec<u8>,
    frame_width: u32,
    bgra: bool,
    gpu_frame: Option<GpuFrame>,
    force_keyframe: bool,
    /// Só coletar saída pendente (tela parada), sem alimentar.
    poll_only: bool,
}

#[derive(Default)]
struct EncoderMailbox {
    job: Option<EncoderJob>,
    busy: bool,
    shutdown: bool,
    dropped_lag: u64,
}

#[derive(Default)]
struct EncoderShared {
    stats: EncoderStats,
    diagnostics: Vec<String>,
    uses_gpu: bool,
}

pub struct H264EncoderWorker {
    mailbox: std::sync::Arc<(std::sync::Mutex<EncoderMailbox>, std::sync::Condvar)>,
    shared: std::sync::Arc<std::sync::Mutex<EncoderShared>>,
    results: std::sync::mpsc::Receiver<Result<EncodeOutcome, String>>,
}

impl H264EncoderWorker {
    /// Move a cadeia (já sondada) pra thread do encoder. A thread
    /// entra em apartamento COM multithread: o MFT e o device D3D11
    /// (multithread-protected) são usados fora da thread de captura.
    pub fn spawn(mut chain: H264EncoderChain) -> Self {
        let shared = std::sync::Arc::new(std::sync::Mutex::new(EncoderShared {
            stats: chain.stats(),
            diagnostics: chain.take_diagnostics(),
            uses_gpu: chain.uses_gpu_input(true),
        }));
        let mailbox = std::sync::Arc::new((
            std::sync::Mutex::new(EncoderMailbox::default()),
            std::sync::Condvar::new(),
        ));
        let (results_tx, results_rx) = std::sync::mpsc::channel();
        let worker_mailbox = mailbox.clone();
        let worker_shared = shared.clone();
        std::thread::Builder::new()
            .name("orbita-h264-encoder".into())
            .spawn(move || {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }
                loop {
                    let job = {
                        let (lock, condvar) = &*worker_mailbox;
                        let mut mailbox = lock.lock().unwrap();
                        loop {
                            if mailbox.shutdown {
                                unsafe { CoUninitialize() };
                                return;
                            }
                            if let Some(job) = mailbox.job.take() {
                                mailbox.busy = true;
                                break job;
                            }
                            mailbox = condvar.wait(mailbox).unwrap();
                        }
                    };
                    let result = if job.poll_only {
                        chain.poll_output()
                    } else {
                        chain.encode(
                            &job.frame,
                            job.frame_width,
                            job.bgra,
                            job.gpu_frame.as_ref(),
                            job.force_keyframe,
                        )
                    };
                    if let Some(gpu) = &job.gpu_frame {
                        gpu.release();
                    }
                    let failed = result.is_err();
                    {
                        let (lock, _) = &*worker_mailbox;
                        let mut mailbox = lock.lock().unwrap();
                        mailbox.busy = false;
                        let dropped_lag = mailbox.dropped_lag;
                        let mut shared = worker_shared.lock().unwrap();
                        shared.stats = chain.stats();
                        shared.stats.dropped_encoder_lag = dropped_lag;
                        shared.diagnostics.extend(chain.take_diagnostics());
                        shared.uses_gpu = chain.uses_gpu_input(true);
                    }
                    if results_tx.send(result).is_err() || failed {
                        unsafe { CoUninitialize() };
                        return;
                    }
                }
            })
            .expect("thread do encoder H.264");
        Self {
            mailbox,
            shared,
            results: results_rx,
        }
    }

    pub fn uses_gpu_input(&self, gpu_frame_available: bool) -> bool {
        gpu_frame_available && self.shared.lock().unwrap().uses_gpu
    }

    pub fn take_diagnostics(&mut self) -> Vec<String> {
        std::mem::take(&mut self.shared.lock().unwrap().diagnostics)
    }

    pub fn stats(&self) -> EncoderStats {
        self.shared.lock().unwrap().stats
    }

    /// Deposita o frame mais novo sem esperar: se já havia um
    /// esperando na caixa, ele é descartado (contado) — encodar
    /// frame velho atrás do atraso só adiciona latência.
    pub fn submit(
        &self,
        frame: Vec<u8>,
        frame_width: u32,
        bgra: bool,
        gpu_frame: Option<GpuFrame>,
        force_keyframe: bool,
    ) {
        if let Some(gpu) = &gpu_frame {
            gpu.mark_busy();
        }
        let (lock, condvar) = &*self.mailbox;
        let mut mailbox = lock.lock().unwrap();
        if let Some(replaced) = mailbox.job.replace(EncoderJob {
            frame,
            frame_width,
            bgra,
            gpu_frame,
            force_keyframe,
            poll_only: false,
        }) {
            if !replaced.poll_only {
                mailbox.dropped_lag += 1;
            }
            if let Some(gpu) = &replaced.gpu_frame {
                gpu.release();
            }
        }
        condvar.notify_one();
    }

    /// Coleta de saída pendente (tela parada): só entra se a caixa
    /// está vazia e o encoder ocioso — nunca substitui um frame.
    pub fn submit_poll(&self) {
        let (lock, condvar) = &*self.mailbox;
        let mut mailbox = lock.lock().unwrap();
        if mailbox.job.is_none() && !mailbox.busy {
            mailbox.job = Some(EncoderJob {
                frame: Vec::new(),
                frame_width: 0,
                bgra: true,
                gpu_frame: None,
                force_keyframe: false,
                poll_only: true,
            });
            condvar.notify_one();
        }
    }

    /// Resultados já prontos, sem esperar nenhum.
    pub fn drain_results(&self) -> Vec<Result<EncodeOutcome, String>> {
        let mut results = Vec::new();
        while let Ok(result) = self.results.try_recv() {
            results.push(result);
        }
        results
    }
}

impl Drop for H264EncoderWorker {
    fn drop(&mut self) {
        // Não junta a thread: se o transform estiver num mergulho de
        // 100+ ms, encerrar a sessão não pode esperar por ele. A
        // thread sai sozinha ao ver o shutdown (ou ao falhar o envio
        // do resultado, com o receptor já descartado).
        let (lock, condvar) = &*self.mailbox;
        if let Ok(mut mailbox) = lock.lock() {
            mailbox.shutdown = true;
            if let Some(job) = mailbox.job.take() {
                if let Some(gpu) = &job.gpu_frame {
                    gpu.release();
                }
            }
        }
        condvar.notify_one();
    }
}

/// Entrada do encoder: NV12 em memória (conversão CPU) ou textura
/// NV12 na GPU (video processor), entregue como superfície DXGI.
enum InputKind<'a> {
    Nv12(&'a [u8]),
    Texture(&'a ID3D11Texture2D),
}

/// Erro é do caminho GPU (montagem da superfície ou ProcessInput
/// com textura)? A cadeia desliga só a conversão GPU e reapresenta
/// o frame em CPU; qualquer outro erro aposenta a tentativa.
fn is_gpu_input_error(error: &str) -> bool {
    error.contains("-gpu")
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
        qp: Option<u32>,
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
    dropped_no_credit: u64,
    conversion_ms: f64,
    gpu_conversions: u64,
    cpu_conversions: u64,
    wait_ms: f64,
    process_ms: f64,
    output_bytes: u64,
    qp_sum: u64,
    qp_frames: u64,
    last_qp: Option<u32>,
    first_fed_at: Option<std::time::Instant>,
    last_fed_at: Option<std::time::Instant>,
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
                dropped_no_credit: 0,
                conversion_ms: 0.0,
                gpu_conversions: 0,
                cpu_conversions: 0,
                wait_ms: 0.0,
                process_ms: 0.0,
                output_bytes: 0,
                qp_sum: 0,
                qp_frames: 0,
                last_qp: None,
                first_fed_at: None,
                last_fed_at: None,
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
        // AVEncCommonBufferSize é em BITS. O código anterior passava
        // bytes de dois frames (~33 mil), ou seja um VBV de ~4 KB:
        // o keyframe 1080p saía com 14 KB e a imagem borrada, com
        // bitrate efetivo muito abaixo do alvo (medido 2026-12-27).
        // 250 ms de VBV deixa o keyframe respirar sem virar fila.
        let buffer_size = bitrate / 4;
        let properties: [(&str, windows::core::GUID, VARIANT); 10] = [
            (
                "AVScenarioInfo=DisplayRemoting",
                CODECAPI_AVScenarioInfo,
                VARIANT::from(eAVScenarioInfo_DisplayRemoting.0 as u32),
            ),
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
                "AVEncVideoMaxQP=36",
                CODECAPI_AVEncVideoMaxQP,
                VARIANT::from(36u32),
            ),
            (
                "AVEncCommonQualityVsSpeed=70",
                CODECAPI_AVEncCommonQualityVsSpeed,
                VARIANT::from(70u32),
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
        // Leitura de volta do que o MFT realmente aceitou: bitrate,
        // VBV (bits) e teto de QP são os três números que decidem
        // nitidez; se o driver ignorar algum, aparece aqui.
        for (label, guid) in [
            ("AVEncCommonMeanBitRate", CODECAPI_AVEncCommonMeanBitRate),
            ("AVEncCommonBufferSizeBits", CODECAPI_AVEncCommonBufferSize),
            ("AVEncVideoMaxQP", CODECAPI_AVEncVideoMaxQP),
        ] {
            match unsafe { codec.GetValue(&guid) } {
                Ok(value) => results.push(format!("{label}={value:?}")),
                Err(e) => results.push(format!("{label}=sem-leitura[{}]", hr_text(&e))),
            }
        }
        let _ = fps;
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

    fn stats(&self) -> EncoderStats {
        EncoderStats {
            fed: self.submitted_frames,
            delivered: self.delivered_frames,
            dropped_no_credit: self.dropped_no_credit,
            dropped_encoder_lag: 0,
            conversion_ms: self.conversion_ms,
            gpu_conversions: self.gpu_conversions,
            cpu_conversions: self.cpu_conversions,
            wait_ms: self.wait_ms,
            process_ms: self.process_ms,
            bytes: self.output_bytes,
            qp_sum: self.qp_sum,
            qp_frames: self.qp_frames,
        }
    }

    fn note_conversion(&mut self, elapsed: std::time::Duration, gpu: bool) {
        self.conversion_ms += elapsed.as_secs_f64() * 1000.0;
        if gpu {
            self.gpu_conversions += 1;
        } else {
            self.cpu_conversions += 1;
        }
    }

    fn note_dropped_no_credit(&mut self) {
        self.dropped_no_credit += 1;
    }

    /// Sonda créditos sem esperar. Síncrono sempre aceita entrada;
    /// assíncrono só com NeedInput/HaveOutput já enfileirados.
    fn ready(&mut self) -> Result<(bool, bool), String> {
        self.touch_encode_clock();
        if self.events.is_none() {
            return Ok((true, true));
        }
        self.poll_events()?;
        Ok((self.need_input_credits > 0, self.have_output_credits > 0))
    }

    fn touch_encode_clock(&mut self) {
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
    }

    fn encode_nv12(&mut self, nv12: &[u8], force_keyframe: bool) -> Result<EncodeOutcome, String> {
        self.encode_input(InputKind::Nv12(nv12), force_keyframe)
    }

    /// Frame já convertido na GPU: textura NV12 entregue ao MFT
    /// como superfície DXGI, sem cópia pra CPU. Erros de montagem
    /// da amostra e de ProcessInput neste caminho vêm marcados
    /// (`etapa=...-gpu`) pra cadeia desligar só a conversão GPU e
    /// reapresentar o frame em CPU, sem aposentar o encoder.
    fn encode_texture(
        &mut self,
        nv12_texture: &ID3D11Texture2D,
        force_keyframe: bool,
    ) -> Result<EncodeOutcome, String> {
        self.encode_input(InputKind::Texture(nv12_texture), force_keyframe)
    }

    fn encode_input(
        &mut self,
        input: InputKind<'_>,
        force_keyframe: bool,
    ) -> Result<EncodeOutcome, String> {
        let started = std::time::Instant::now();
        self.touch_encode_clock();
        if force_keyframe || self.submitted_frames == 0 {
            self.request_keyframe();
        }
        // Amostra montada antes de tocar em crédito/saída: se a
        // superfície GPU for recusada aqui, nenhum crédito foi
        // consumido e a cadeia reapresenta o frame em CPU limpo.
        let gpu_input = matches!(input, InputKind::Texture(_));
        let sample = self.make_input_sample(input)?;
        let (outputs, fed) = if self.events.is_some() {
            self.encode_async(&sample, gpu_input)?
        } else {
            (self.encode_sync(&sample, gpu_input)?, true)
        };
        self.process_ms += started.elapsed().as_secs_f64() * 1000.0;
        let frames = self.finalize_output(outputs, started)?;
        Ok(EncodeOutcome {
            frames,
            fed,
            dropped_no_credit: !fed,
        })
    }

    fn poll_output(&mut self) -> Result<EncodeOutcome, String> {
        let started = std::time::Instant::now();
        self.touch_encode_clock();
        let mut outputs = Vec::new();
        if self.events.is_some() {
            self.poll_events()?;
            if self.have_output_credits > 0 {
                self.collect_outputs(&mut outputs)?;
            }
        } else {
            self.collect_outputs(&mut outputs)?;
        }
        self.process_ms += started.elapsed().as_secs_f64() * 1000.0;
        let frames = self.finalize_output(outputs, started)?;
        Ok(EncodeOutcome {
            frames,
            fed: false,
            dropped_no_credit: false,
        })
    }

    fn finalize_output(
        &mut self,
        outputs: Vec<(Vec<u8>, bool)>,
        started: std::time::Instant,
    ) -> Result<Vec<EncodedFrame>, String> {
        if outputs.is_empty() {
            self.check_no_progress()?;
            return Ok(Vec::new());
        }
        let mut frames = Vec::with_capacity(outputs.len());
        for (mut data, mut keyframe) in outputs {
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
            self.output_bytes += data.len() as u64;
            if !self.first_output_logged {
                self.first_output_logged = true;
                self.diagnostics.push(format!(
                    "[dxgi] encoder H.264 tentativa {}: primeira saída ok ({} bytes, keyframe={}, SPS={}, QP={:?}, submetidos={}, entregues={})",
                    self.spec.label,
                    data.len(),
                    keyframe,
                    annex_b_has_nal(&data, 7),
                    self.last_qp,
                    self.submitted_frames,
                    self.delivered_frames
                ));
            }
            frames.push(EncodedFrame {
                data,
                keyframe,
                ms: started.elapsed().as_secs_f64() * 1000.0,
                hardware: self.spec.hardware,
            });
        }
        Ok(frames)
    }

    fn encode_async(
        &mut self,
        sample: &IMFSample,
        gpu_input: bool,
    ) -> Result<(Vec<(Vec<u8>, bool)>, bool), String> {
        // Sem espera nenhuma, mas drenando em laço: coleta o que já
        // saiu (isso libera crédito de entrada), alimenta este
        // frame se o crédito chegou, coleta de novo. Voltar depois
        // de só coletar — sem realimentar — quantizava a alimentação
        // pra uma a cada duas voltas da captura (~15 fps medidos).
        let mut outputs = Vec::new();
        let mut fed = false;
        for _ in 0..4 {
            self.poll_events()?;
            let mut progressed = false;
            if self.have_output_credits > 0 {
                self.collect_outputs(&mut outputs)?;
                progressed = true;
                self.poll_events()?;
            }
            if !fed && self.need_input_credits > 0 {
                match self.feed(sample, gpu_input)? {
                    FeedResult::Accepted => {
                        fed = true;
                        progressed = true;
                    }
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
                self.poll_events()?;
            }
            if !progressed {
                break;
            }
        }
        Ok((outputs, fed))
    }

    fn encode_sync(
        &mut self,
        sample: &IMFSample,
        gpu_input: bool,
    ) -> Result<Vec<(Vec<u8>, bool)>, String> {
        let mut outputs = Vec::new();
        match self.feed(sample, gpu_input)? {
            FeedResult::Accepted => {}
            FeedResult::NotAccepting => {
                self.collect_outputs(&mut outputs)?;
                match self.feed(sample, gpu_input)? {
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
        self.collect_outputs(&mut outputs)?;
        Ok(outputs)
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

    fn make_input_sample(&mut self, input: InputKind<'_>) -> Result<IMFSample, String> {
        unsafe {
            let buffer = match input {
                InputKind::Nv12(nv12) => {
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
                        std::ptr::write_bytes(
                            ptr.add(nv12.len()),
                            0,
                            buffer_len as usize - nv12.len(),
                        );
                    }
                    buffer
                        .Unlock()
                        .map_err(|e| stage_error("Unlock-input-NV12", &e))?;
                    buffer
                        .SetCurrentLength(buffer_len)
                        .map_err(|e| stage_error("SetCurrentLength-input", &e))?;
                    buffer
                }
                InputKind::Texture(texture) => {
                    // Superfície DXGI direto da GPU: o MFT com device
                    // manager lê a textura NV12 sem cópia pra CPU. O
                    // comprimento corrente é o tamanho NV12 do frame.
                    let buffer =
                        MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture, 0, false)
                            .map_err(|e| stage_error("MFCreateDXGISurfaceBuffer-gpu", &e))?;
                    buffer
                        .SetCurrentLength(self.width * self.height * 3 / 2)
                        .map_err(|e| stage_error("SetCurrentLength-input-gpu", &e))?;
                    buffer
                }
            };
            let sample = MFCreateSample().map_err(|e| stage_error("MFCreateSample-input", &e))?;
            sample.AddBuffer(&buffer).map_err(|e| {
                stage_error(
                    if matches!(input, InputKind::Texture(_)) {
                        "AddBuffer-input-gpu"
                    } else {
                        "AddBuffer-input"
                    },
                    &e,
                )
            })?;
            // Timestamp/duração pelo relógio real, não por índice:
            // alimentando só quando a tela muda, índice presumia
            // 30 fps contínuos e o rate control orçava bits por
            // frame como se viessem 30/s mesmo vindo 15/s — metade
            // do bitrate efetivo. Com o tempo real, o encoder sabe
            // o intervalo de verdade entre frames.
            let now = std::time::Instant::now();
            let first = *self.first_fed_at.get_or_insert(now);
            let timestamp = (now.duration_since(first).as_nanos() / 100) as i64;
            let duration = self
                .last_fed_at
                .map(|last| now.duration_since(last))
                .unwrap_or(std::time::Duration::from_nanos(
                    (self.frame_duration as u64) * 100,
                ))
                .clamp(
                    std::time::Duration::from_millis(1),
                    std::time::Duration::from_secs(1),
                );
            sample
                .SetSampleTime(timestamp)
                .map_err(|e| stage_error("SetSampleTime-input", &e))?;
            sample
                .SetSampleDuration((duration.as_nanos() / 100) as i64)
                .map_err(|e| stage_error("SetSampleDuration-input", &e))?;
            Ok(sample)
        }
    }

    fn feed(&mut self, sample: &IMFSample, gpu_input: bool) -> Result<FeedResult, String> {
        if self.events.is_some() {
            if self.need_input_credits == 0 {
                return Err(
                    "etapa=ProcessInput tentativa interna sem crédito METransformNeedInput".into(),
                );
            }
            self.need_input_credits -= 1;
        }
        match unsafe { self.transform.ProcessInput(self.input_stream_id, sample, 0) } {
            Ok(()) => {
                if self.first_submitted_at.is_none() {
                    self.first_submitted_at = Some(std::time::Instant::now());
                }
                self.submitted_frames += 1;
                self.frame_index += 1;
                self.last_fed_at = Some(std::time::Instant::now());
                Ok(FeedResult::Accepted)
            }
            Err(e) if e.code() == MF_E_NOTACCEPTING => Ok(FeedResult::NotAccepting),
            Err(e) => Err(format!(
                "{} (stream={}, entrada={}, timestamp={})",
                stage_error(
                    if gpu_input {
                        "ProcessInput-gpu"
                    } else {
                        "ProcessInput"
                    },
                    &e,
                ),
                self.input_stream_id,
                if gpu_input {
                    "textura NV12 GPU"
                } else {
                    "NV12 memória"
                },
                self.frame_index * self.frame_duration
            )),
        }
    }

    /// Drena eventos já enfileirados, sem dormir: espera de crédito
    /// dentro da volta da captura vira queda de FPS. `wait_ms`
    /// acumulado fica em ~0 e o log por segundo prova isso.
    fn poll_events(&mut self) -> Result<(), String> {
        let Some(events) = self.events.clone() else {
            return Ok(());
        };
        loop {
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
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                Err(e) => return Err(stage_error("IMFMediaEventGenerator-GetEvent", &e)),
            }
        }
    }

    /// Coleta somente saídas autorizadas. No assíncrono, cada
    /// `METransformHaveOutput` autoriza um `ProcessOutput`; a única
    /// continuação sem novo evento é `INCOMPLETE`, em que a própria
    /// flag manda chamar de novo. Retorna se houve stream change.
    fn collect_outputs(&mut self, outputs: &mut Vec<(Vec<u8>, bool)>) -> Result<bool, String> {
        if self.events.is_some() {
            while self.have_output_credits > 0 {
                self.have_output_credits -= 1;
                match self.process_output_once()? {
                    OutputOnce::Sample {
                        data: sample_data,
                        keyframe: sample_keyframe,
                        incomplete,
                        qp,
                    } => {
                        self.accept_output(outputs, sample_data, sample_keyframe, qp, false);
                        let mut incomplete = incomplete;
                        let mut guard = 0;
                        while incomplete && guard < 16 {
                            guard += 1;
                            match self.process_output_once()? {
                                OutputOnce::Sample {
                                    data: more,
                                    keyframe: more_keyframe,
                                    incomplete: still_incomplete,
                                    qp,
                                } => {
                                    self.accept_output(outputs, more, more_keyframe, qp, true);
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
                        qp,
                        ..
                    } => self.accept_output(outputs, sample_data, sample_keyframe, qp, false),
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
        outputs: &mut Vec<(Vec<u8>, bool)>,
        sample_data: Vec<u8>,
        sample_keyframe: bool,
        qp: Option<u32>,
        continuation: bool,
    ) {
        // Cada amostra é um frame: concatenar várias numa só (como
        // antes) entrega access units coladas num sample RTP só, com
        // duração errada. Continuação INCOMPLETE é o mesmo frame.
        if continuation {
            if let Some(last) = outputs.last_mut() {
                last.0.extend_from_slice(&sample_data);
                last.1 = last.1 || sample_keyframe;
            } else {
                outputs.push((sample_data, sample_keyframe));
            }
        } else {
            outputs.push((sample_data, sample_keyframe));
            self.delivered_frames += 1;
        }
        self.last_output_at = Some(std::time::Instant::now());
        if let Some(qp) = qp {
            self.last_qp = Some(qp);
            self.qp_sum += qp as u64;
            self.qp_frames += 1;
        }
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
                    let (data, keyframe, qp) = extract_sample(&sample)?;
                    if data.is_empty() {
                        return Ok(OutputOnce::NoSample);
                    }
                    Ok(OutputOnce::Sample {
                        data,
                        keyframe,
                        qp,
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
) -> Result<(Vec<u8>, bool, Option<u32>), String> {
    unsafe {
        let keyframe = sample
            .GetUINT32(&MFSampleExtension_CleanPoint)
            .map(|value| value != 0)
            .unwrap_or(false);
        let qp = sample.GetUINT32(&MFSampleExtension_VideoEncodeQP).ok();
        let count = sample
            .GetBufferCount()
            .map_err(|e| stage_error("IMFSample-GetBufferCount", &e))?;
        if count == 0 {
            return Ok((Vec::new(), keyframe, qp));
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
        Ok((data, keyframe, qp))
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
/// típico dos encoders de hardware.
///
/// Uma passada só, em bandas de linhas paralelas: a versão escalar
/// anterior lia o frame duas vezes (Y, depois UV com média 2×2 por
/// closure com bounds check por pixel) e, a 1920×1080 no notebook,
/// era parte grande dos 30–61 ms de `hw-enc`. Aqui cada banda
/// calcula Y das duas linhas e o UV do bloco 2×2 na mesma leitura.
fn bgra_to_nv12(
    frame: &[u8],
    frame_width: u32,
    width: u32,
    height: u32,
    bgra: bool,
    out: &mut Vec<u8>,
    threads: usize,
) {
    let (w, h) = (width as usize, height as usize);
    out.resize(w * h * 3 / 2, 0);
    let stride = frame_width as usize * 4;
    let (y_plane, uv_plane) = out.split_at_mut(w * h);

    // Bandas com altura par (o UV é subamostrado 2×2).
    let bands = threads.max(1).min((h / 2).max(1));
    let band_rows = (h / bands / 2 * 2).max(2);
    let convert_band = |y_start: usize, y_rows: &mut [u8], uv_rows: &mut [u8]| {
        let rows = y_rows.len() / w;
        for pair in (0..rows).step_by(2) {
            let y0 = y_start + pair;
            let row0 = &frame[y0 * stride..y0 * stride + w * 4];
            let row1 = &frame[(y0 + 1) * stride..(y0 + 1) * stride + w * 4];
            let (y_row0, rest) = y_rows[pair * w..].split_at_mut(w);
            let y_row1 = &mut rest[..w];
            let uv_row = &mut uv_rows[(pair / 2) * w..(pair / 2 + 1) * w];
            // Sem clamp: os coeficientes BT.601 faixa limitada já
            // garantem Y em 16–235 e U/V em 16–240 para entradas
            // 0–255. Iteradores em chunks evitam bounds check por
            // pixel — a versão indexada media 6–14 ms/frame a 1080p
            // no notebook, competindo com servidor+client.
            let px = |p: &[u8]| -> (i32, i32, i32) {
                if bgra {
                    (p[2] as i32, p[1] as i32, p[0] as i32)
                } else {
                    (p[0] as i32, p[1] as i32, p[2] as i32)
                }
            };
            let y_of =
                |(r, g, b): (i32, i32, i32)| (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
            for ((((c0, c1), (y0a, y0b)), (y1a, y1b)), uv) in row0
                .chunks_exact(8)
                .zip(row1.chunks_exact(8))
                .zip(y_row0.chunks_exact_mut(2).map(|c| {
                    let (a, b) = c.split_at_mut(1);
                    (&mut a[0], &mut b[0])
                }))
                .zip(y_row1.chunks_exact_mut(2).map(|c| {
                    let (a, b) = c.split_at_mut(1);
                    (&mut a[0], &mut b[0])
                }))
                .zip(uv_row.chunks_exact_mut(2))
            {
                let p00 = px(&c0[0..4]);
                let p01 = px(&c0[4..8]);
                let p10 = px(&c1[0..4]);
                let p11 = px(&c1[4..8]);
                *y0a = y_of(p00);
                *y0b = y_of(p01);
                *y1a = y_of(p10);
                *y1b = y_of(p11);
                let r = (p00.0 + p01.0 + p10.0 + p11.0) / 4;
                let g = (p00.1 + p01.1 + p10.1 + p11.1) / 4;
                let b = (p00.2 + p01.2 + p10.2 + p11.2) / 4;
                uv[0] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8;
                uv[1] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8;
            }
        }
    };

    if bands <= 1 {
        convert_band(0, y_plane, uv_plane);
        return;
    }
    std::thread::scope(|scope| {
        let mut y_rest = y_plane;
        let mut uv_rest = uv_plane;
        let mut y_start = 0usize;
        while y_start < h {
            let rows = band_rows.min(h - y_start);
            let (y_chunk, y_tail) = y_rest.split_at_mut(rows * w);
            let (uv_chunk, uv_tail) = uv_rest.split_at_mut(rows / 2 * w);
            y_rest = y_tail;
            uv_rest = uv_tail;
            let convert = &convert_band;
            scope.spawn(move || convert(y_start, y_chunk, uv_chunk));
            y_start += rows;
        }
    });
}

#[cfg(test)]
mod annex_b_tests {
    use super::{annex_b_has_nal, bgra_to_nv12, to_annex_b, ENCODER_ATTEMPTS};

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
    fn bgra_para_nv12_preto_e_branco() {
        // 4x2: linha de cima branca, de baixo preta (BGRA).
        let mut frame = Vec::new();
        for _ in 0..4 {
            frame.extend_from_slice(&[255, 255, 255, 255]);
        }
        for _ in 0..4 {
            frame.extend_from_slice(&[0, 0, 0, 255]);
        }
        let mut out = Vec::new();
        bgra_to_nv12(&frame, 4, 4, 2, true, &mut out, 2);
        assert_eq!(out.len(), 4 * 2 * 3 / 2);
        assert_eq!(&out[..4], &[235, 235, 235, 235]);
        assert_eq!(&out[4..8], &[16, 16, 16, 16]);
        // UV da média cinza: neutro em 128.
        assert!(out[8..].iter().all(|v| (126..=130).contains(v)));
    }

    #[test]
    fn lixo_nao_quebra() {
        assert_eq!(to_annex_b(&[]), Vec::<u8>::new());
        assert_eq!(to_annex_b(&[1, 2, 3]), vec![1, 2, 3]);
        assert!(!annex_b_has_nal(&[0, 0, 1], 5));
    }
}
