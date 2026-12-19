//! Núcleo compartilhado do agent (Fase 1 da migração para Rust, issue #30).
//!
//! Tudo que não depende de plataforma vive aqui: protocolo com o servidor,
//! configuração, regras de consentimento/PIN, transferência de arquivos e
//! credenciais. Captura de tela, input, bandeja e UI ficam nas camadas de
//! plataforma (desktop/Android/iOS) atrás de traits.

pub mod api;
pub mod config;
pub mod consent;
pub mod credentials;
pub mod files;
pub mod protocol;
pub mod ws;

/// Traits que cada plataforma implementa (Fase 2 em diante).
pub mod platform {
    /// Captura de tela da plataforma (DXGI no Windows, PipeWire/X11 no
    /// Linux, ScreenCaptureKit no macOS, MediaProjection no Android).
    pub trait ScreenCapture {
        type Frame;
        type Error;
        fn capture(&mut self) -> Result<Self::Frame, Self::Error>;
    }

    /// Injeção de mouse/teclado da plataforma. iOS não implementa
    /// (limite da Apple: só visualização).
    pub trait InputInjector {
        type Error;
        fn mouse_move(&mut self, x: i32, y: i32) -> Result<(), Self::Error>;
        fn mouse_button(&mut self, button: u8, down: bool) -> Result<(), Self::Error>;
        fn key(&mut self, code: &str, down: bool) -> Result<(), Self::Error>;
    }
}
