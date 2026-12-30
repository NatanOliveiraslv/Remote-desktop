//! Configuração do agent — mesmas chaves do `agent.properties` do Java,
//! para reaproveitar o arquivo existente na migração.

use std::collections::HashMap;

pub const DEFAULT_SERVER_WS: &str = "ws://localhost:8080/api/v1/ws/agent";
pub const DEFAULT_HTTP_BASE: &str = "http://localhost:8080/api/v1";
/// Canal dedicado de transferência de arquivos (mesmo handshake do Java).
pub const DEFAULT_FILES_WS: &str = "ws://localhost:8080/api/v1/ws/files/agent";

/// Base HTTP da API (com `/api/v1`). O servidor nunca aparece em
/// tela nenhuma: a URL de produção entra por configuração —
/// variável de ambiente `ORBITA_SERVER_URL` em tempo de execução
/// (ex.: `https://orbita.duckdns.org`) ou embutida no build
/// (`ORBITA_SERVER_URL=... cargo build --release`). Sem nada,
/// localhost de desenvolvimento.
pub fn http_base() -> String {
    server_origin()
        .map(|origin| format!("{origin}/api/v1"))
        .unwrap_or_else(|| DEFAULT_HTTP_BASE.to_string())
}

/// WebSocket principal do agent, derivado da mesma origem.
pub fn server_ws() -> String {
    ws_url("/api/v1/ws/agent", DEFAULT_SERVER_WS)
}

/// WebSocket do canal de arquivos, derivado da mesma origem.
pub fn files_ws() -> String {
    ws_url("/api/v1/ws/files/agent", DEFAULT_FILES_WS)
}

fn server_origin() -> Option<String> {
    let raw = std::env::var("ORBITA_SERVER_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| option_env!("ORBITA_SERVER_URL").map(str::to_string))?;
    let origin = raw.trim().trim_end_matches('/');
    // Aceita com ou sem o sufixo /api/v1.
    let origin = origin.strip_suffix("/api/v1").unwrap_or(origin);
    if origin.starts_with("http://") || origin.starts_with("https://") {
        Some(origin.to_string())
    } else {
        None
    }
}

fn ws_url(path: &str, fallback: &str) -> String {
    match server_origin() {
        Some(origin) => {
            let ws_origin = origin
                .replacen("https://", "wss://", 1)
                .replacen("http://", "ws://", 1);
            format!("{ws_origin}{path}")
        }
        None => fallback.to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualityPreset {
    Low,
    Medium,
    High,
}

impl QualityPreset {
    pub fn max_width(self) -> u32 {
        match self {
            Self::Low => 960,
            Self::Medium => 1280,
            Self::High => 1920,
        }
    }

    pub fn base_quality(self) -> f32 {
        match self {
            Self::Low => 0.35,
            Self::Medium => 0.55,
            Self::High => 0.80,
        }
    }

    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_uppercase().as_str() {
            "LOW" | "BAIXA" => Self::Low,
            "HIGH" | "ALTA" => Self::High,
            _ => Self::Medium,
        }
    }

    /// Preset mais próximo de uma largura salva (mesma regra do Java).
    pub fn from_max_width(max_width: u32) -> Self {
        [Self::Low, Self::Medium, Self::High]
            .into_iter()
            .min_by_key(|preset| preset.max_width().abs_diff(max_width))
            .unwrap_or(Self::Medium)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentSettings {
    pub quality: QualityPreset,
    pub fps: u32,
    pub consent_timeout_seconds: u64,
    pub inactivity_timeout_seconds: u64,
    pub unattended_enabled: bool,
    pub pin_hash: Option<String>,
    pub computer_name: Option<String>,
    pub account_email: Option<String>,
    pub account_first_name: Option<String>,
    pub allow_remote_access: bool,
    pub start_with_system: bool,
    pub auto_update: bool,
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            quality: QualityPreset::Medium,
            fps: 12,
            consent_timeout_seconds: 30,
            inactivity_timeout_seconds: 600,
            unattended_enabled: false,
            pin_hash: None,
            computer_name: None,
            account_email: None,
            account_first_name: None,
            allow_remote_access: true,
            start_with_system: false,
            auto_update: true,
        }
    }
}

/// Lê o formato `chave=valor` do Java Properties (sem escapes complexos:
/// as chaves do agent são simples).
pub fn parse_properties(content: &str) -> HashMap<String, String> {
    content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with('!'))
        .filter_map(|line| line.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect()
}

impl AgentSettings {
    pub fn from_properties(props: &HashMap<String, String>) -> Self {
        let mut settings = Self::default();
        if let Some(width) = props
            .get("agent.screen.max-width")
            .and_then(|v| v.parse::<u32>().ok())
        {
            settings.quality = QualityPreset::from_max_width(width);
        }
        if let Some(fps) = props.get("agent.screen.fps").and_then(|v| v.parse().ok()) {
            settings.fps = fps;
        }
        if let Some(v) = props
            .get("agent.consent.timeout-seconds")
            .and_then(|v| v.parse().ok())
        {
            settings.consent_timeout_seconds = v;
        }
        if let Some(v) = props
            .get("agent.session.inactivity-timeout-seconds")
            .and_then(|v| v.parse().ok())
        {
            settings.inactivity_timeout_seconds = v;
        }
        settings.unattended_enabled = parse_bool(props.get("agent.unattended.enabled"), false);
        settings.pin_hash = props
            .get("agent.unattended.pin-hash")
            .filter(|v| !v.is_empty())
            .cloned();
        settings.computer_name = props.get("agent.computer-name").cloned();
        settings.account_email = props.get("agent.account-email").cloned();
        settings.account_first_name = props.get("agent.account-first-name").cloned();
        settings.allow_remote_access =
            parse_bool(props.get("agent.ui.allow-remote-access"), true);
        settings.start_with_system =
            parse_bool(props.get("agent.ui.start-with-system"), false);
        settings.auto_update = parse_bool(props.get("agent.ui.auto-update"), true);
        settings
    }

    /// Serializa de volta preservando as mesmas chaves do Java.
    pub fn to_properties(&self) -> String {
        let mut out = String::new();
        out += &format!("agent.screen.max-width={}\n", self.quality.max_width());
        out += &format!("agent.screen.quality={}\n", self.quality.base_quality());
        out += &format!("agent.screen.fps={}\n", self.fps);
        out += &format!(
            "agent.consent.timeout-seconds={}\n",
            self.consent_timeout_seconds
        );
        out += &format!(
            "agent.session.inactivity-timeout-seconds={}\n",
            self.inactivity_timeout_seconds
        );
        out += &format!("agent.unattended.enabled={}\n", self.unattended_enabled);
        if let Some(hash) = &self.pin_hash {
            out += &format!("agent.unattended.pin-hash={hash}\n");
        }
        if let Some(name) = &self.computer_name {
            out += &format!("agent.computer-name={name}\n");
        }
        if let Some(email) = &self.account_email {
            out += &format!("agent.account-email={email}\n");
        }
        if let Some(name) = &self.account_first_name {
            out += &format!("agent.account-first-name={name}\n");
        }
        out += &format!(
            "agent.ui.allow-remote-access={}\n",
            self.allow_remote_access
        );
        out += &format!(
            "agent.ui.start-with-system={}\n",
            self.start_with_system
        );
        out += &format!("agent.ui.auto-update={}\n", self.auto_update);
        out
    }
}

fn parse_bool(value: Option<&String>, default: bool) -> bool {
    value.map(|v| v.eq_ignore_ascii_case("true")).unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_java_agent() {
        let s = AgentSettings::default();
        assert_eq!(s.quality, QualityPreset::Medium);
        assert_eq!(s.fps, 12);
        assert_eq!(s.consent_timeout_seconds, 30);
        assert_eq!(s.inactivity_timeout_seconds, 600);
        assert!(!s.unattended_enabled);
        assert!(s.allow_remote_access);
    }

    #[test]
    fn round_trip_preserves_values() {
        let mut s = AgentSettings::default();
        s.quality = QualityPreset::High;
        s.unattended_enabled = true;
        s.pin_hash = Some("abc123".into());
        s.computer_name = Some("PC do quarto".into());
        let parsed = AgentSettings::from_properties(&parse_properties(&s.to_properties()));
        assert_eq!(parsed, s);
    }

    #[test]
    fn quality_preset_parses_portuguese() {
        assert_eq!(QualityPreset::parse("baixa"), QualityPreset::Low);
        assert_eq!(QualityPreset::parse("ALTA"), QualityPreset::High);
        assert_eq!(QualityPreset::parse("qualquer"), QualityPreset::Medium);
    }
}
