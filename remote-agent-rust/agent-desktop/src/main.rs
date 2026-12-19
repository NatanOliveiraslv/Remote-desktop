//! Agent desktop em Rust (Tauri) — Fase 2: paridade com o agent Java.
//! Telas do layout v2 aprovado, ligadas ao `agent-core`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::Mutex;

use agent_core::api::{email_from_access_token, ApiClient};
use agent_core::config::{parse_properties, AgentSettings, QualityPreset};
use agent_core::consent::{hash_pin, is_valid_pin_format};
use agent_core::credentials::AgentCredentials;
use agent_core::ws::{run_connection, AgentEvent};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::mpsc;

const AGENT_VERSION: &str = "1.0.0";

#[derive(Default)]
struct AppState {
    settings: AgentSettings,
    credentials: Option<AgentCredentials>,
    pending_token: Option<String>,
    pending_email: Option<String>,
    pending_first_name: String,
    connection: Option<tauri::async_runtime::JoinHandle<()>>,
    commands: Option<mpsc::Sender<agent_core::protocol::AgentMessage>>,
}

type SharedState = Mutex<AppState>;

fn data_dir(app: &AppHandle) -> PathBuf {
    app.path()
        .app_data_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn settings_path(app: &AppHandle) -> PathBuf {
    data_dir(app).join("agent.properties")
}

fn credentials_path(app: &AppHandle) -> PathBuf {
    data_dir(app).join("credentials.json")
}

fn persist_settings(app: &AppHandle, settings: &AgentSettings) {
    let dir = data_dir(app);
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(settings_path(app), settings.to_properties());
}

fn persist_credentials(app: &AppHandle, credentials: &AgentCredentials) {
    let dir = data_dir(app);
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(json) = serde_json::to_string(credentials) {
        // TODO(Fase 2): cifrar em repouso como o SecureCredentialStore Java.
        let _ = std::fs::write(credentials_path(app), json);
    }
}

fn load_state(app: &AppHandle) -> AppState {
    let settings = std::fs::read_to_string(settings_path(app))
        .map(|content| AgentSettings::from_properties(&parse_properties(&content)))
        .unwrap_or_default();
    let credentials = std::fs::read_to_string(credentials_path(app))
        .ok()
        .and_then(|json| serde_json::from_str(&json).ok());
    AppState {
        settings,
        credentials,
        ..Default::default()
    }
}

#[derive(Serialize)]
struct UiState {
    registered: bool,
    computer_name: Option<String>,
    account_email: Option<String>,
    allow_remote_access: bool,
    quality: String,
    start_with_system: bool,
    auto_update: bool,
    unattended_enabled: bool,
    has_pin: bool,
    consent_timeout_seconds: u64,
    inactivity_timeout_seconds: u64,
    version: String,
    default_computer_name: String,
}

fn ui_state(state: &AppState) -> UiState {
    UiState {
        registered: state.credentials.is_some(),
        computer_name: state.settings.computer_name.clone(),
        account_email: state.settings.account_email.clone(),
        allow_remote_access: state.settings.allow_remote_access,
        quality: match state.settings.quality {
            QualityPreset::Low => "LOW",
            QualityPreset::Medium => "MEDIUM",
            QualityPreset::High => "HIGH",
        }
        .to_string(),
        start_with_system: state.settings.start_with_system,
        auto_update: state.settings.auto_update,
        unattended_enabled: state.settings.unattended_enabled,
        has_pin: state.settings.pin_hash.is_some(),
        consent_timeout_seconds: state.settings.consent_timeout_seconds,
        inactivity_timeout_seconds: state.settings.inactivity_timeout_seconds,
        version: AGENT_VERSION.to_string(),
        default_computer_name: std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "Meu computador".to_string()),
    }
}

fn start_connection(app: &AppHandle, state: &mut AppState) {
    stop_connection(state);
    let Some(credentials) = state.credentials.clone() else {
        return;
    };
    if !state.settings.allow_remote_access {
        return;
    }
    let (events_tx, mut events_rx) = mpsc::channel::<AgentEvent>(64);
    let (commands_tx, commands_rx) = mpsc::channel(64);
    state.commands = Some(commands_tx);
    let unattended = state.settings.unattended_enabled;
    let app_handle = app.clone();
    state.connection = Some(tauri::async_runtime::spawn(async move {
        let forward = tauri::async_runtime::spawn(async move {
            while let Some(event) = events_rx.recv().await {
                let kind = match &event {
                    AgentEvent::Connected => "connected",
                    AgentEvent::Disconnected => "disconnected",
                    AgentEvent::Message(_) => "message",
                    AgentEvent::Binary(_) => "binary",
                };
                let _ = app_handle.emit("agent-event", kind);
            }
        });
        run_connection(credentials, unattended, events_tx, commands_rx).await;
        forward.abort();
    }));
}

fn stop_connection(state: &mut AppState) {
    if let Some(handle) = state.connection.take() {
        handle.abort();
    }
    state.commands = None;
}

#[tauri::command]
fn get_state(state: State<'_, SharedState>) -> UiState {
    ui_state(&state.lock().unwrap())
}

#[derive(Serialize)]
struct PendingAccount {
    email: String,
    first_name: String,
}

#[tauri::command]
async fn sign_in(
    email: String,
    password: String,
    state: State<'_, SharedState>,
) -> Result<PendingAccount, String> {
    let api = ApiClient::default();
    let token = api.sign_in(&email, &password).await.map_err(|e| e.to_string())?;
    let first_name = api.fetch_first_name(&token).await;
    let mut guard = state.lock().unwrap();
    guard.pending_token = Some(token);
    guard.pending_email = Some(email.clone());
    guard.pending_first_name = first_name.clone();
    Ok(PendingAccount { email, first_name })
}

#[tauri::command]
async fn create_account(
    first_name: String,
    last_name: String,
    email: String,
    password: String,
    state: State<'_, SharedState>,
) -> Result<PendingAccount, String> {
    let api = ApiClient::default();
    api.create_account(&first_name, &last_name, &email, &password)
        .await
        .map_err(|e| e.to_string())?;
    sign_in(email, password, state).await
}

/// Login com Google: servidor local temporário em loopback recebe o
/// retorno do OAuth (mesmo fluxo do agent Java).
#[tauri::command]
async fn google_login(state: State<'_, SharedState>) -> Result<PendingAccount, String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let url = ApiClient::default().google_login_url(&redirect_uri);
    open_browser(&url);

    let token = tokio::time::timeout(std::time::Duration::from_secs(180), async {
        loop {
            let (mut socket, _) = listener.accept().await.map_err(|e| e.to_string())?;
            let mut buffer = [0u8; 4096];
            let read = socket.read(&mut buffer).await.map_err(|e| e.to_string())?;
            let request = String::from_utf8_lossy(&buffer[..read]).to_string();
            let page = "<html><body style=\"font-family:sans-serif;background:#12161b;color:#ecf0f4;text-align:center;padding-top:15vh\"><h2>Login concluído</h2><p>Pode fechar esta aba e voltar ao agent.</p></body></html>";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                page.len(),
                page
            );
            let _ = socket.write_all(response.as_bytes()).await;
            if let Some(token) = extract_query_param(&request, "accessToken") {
                return Ok::<String, String>(token);
            }
        }
    })
    .await
    .map_err(|_| "Tempo esgotado aguardando o login com Google.".to_string())??;

    let email = email_from_access_token(&token).unwrap_or_default();
    let first_name = ApiClient::default().fetch_first_name(&token).await;
    let mut guard = state.lock().unwrap();
    guard.pending_token = Some(token);
    guard.pending_email = Some(email.clone());
    guard.pending_first_name = first_name.clone();
    Ok(PendingAccount { email, first_name })
}

fn extract_query_param(request: &str, name: &str) -> Option<String> {
    let first_line = request.lines().next()?;
    let path = first_line.split_whitespace().nth(1)?;
    let query = path.split_once('?')?.1;
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name).then(|| value.to_string())
    })
}

fn open_browser(url: &str) {
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

#[tauri::command]
async fn register_computer(
    name: String,
    app: AppHandle,
    state: State<'_, SharedState>,
) -> Result<UiState, String> {
    let (token, email, first_name) = {
        let guard = state.lock().unwrap();
        (
            guard
                .pending_token
                .clone()
                .ok_or("Faça login antes de cadastrar.")?,
            guard.pending_email.clone(),
            guard.pending_first_name.clone(),
        )
    };
    let credentials = ApiClient::default()
        .register_computer(&token, &name, std::env::consts::OS, AGENT_VERSION)
        .await
        .map_err(|e| e.to_string())?;
    let mut guard = state.lock().unwrap();
    guard.credentials = Some(credentials.clone());
    guard.pending_token = None;
    guard.settings.computer_name = Some(name);
    guard.settings.account_email = email;
    if !first_name.is_empty() {
        guard.settings.account_first_name = Some(first_name);
    }
    guard.settings.allow_remote_access = true;
    persist_credentials(&app, &credentials);
    persist_settings(&app, &guard.settings);
    start_connection(&app, &mut guard);
    Ok(ui_state(&guard))
}

#[tauri::command]
fn cancel_pending(state: State<'_, SharedState>) {
    let mut guard = state.lock().unwrap();
    guard.pending_token = None;
    guard.pending_email = None;
}

#[tauri::command]
fn sign_out(app: AppHandle, state: State<'_, SharedState>) -> UiState {
    let mut guard = state.lock().unwrap();
    stop_connection(&mut guard);
    guard.credentials = None;
    guard.settings.computer_name = None;
    guard.settings.account_email = None;
    guard.settings.account_first_name = None;
    let _ = std::fs::remove_file(credentials_path(&app));
    persist_settings(&app, &guard.settings);
    ui_state(&guard)
}

#[tauri::command]
fn set_allow_access(
    allow: bool,
    app: AppHandle,
    state: State<'_, SharedState>,
) -> UiState {
    let mut guard = state.lock().unwrap();
    guard.settings.allow_remote_access = allow;
    persist_settings(&app, &guard.settings);
    if allow {
        start_connection(&app, &mut guard);
    } else {
        stop_connection(&mut guard);
    }
    ui_state(&guard)
}

#[derive(Deserialize)]
struct SettingsPayload {
    quality: String,
    start_with_system: bool,
    auto_update: bool,
    unattended_enabled: bool,
    new_pin: Option<String>,
    consent_timeout_seconds: u64,
    inactivity_timeout_seconds: u64,
}

#[tauri::command]
fn save_settings(
    payload: SettingsPayload,
    app: AppHandle,
    state: State<'_, SharedState>,
) -> Result<UiState, String> {
    let mut guard = state.lock().unwrap();
    if let Some(pin) = payload.new_pin.as_deref().filter(|p| !p.is_empty()) {
        if !is_valid_pin_format(pin) {
            return Err("O PIN precisa ter de 4 a 8 dígitos.".to_string());
        }
        guard.settings.pin_hash = Some(hash_pin(pin));
    }
    if payload.unattended_enabled && guard.settings.pin_hash.is_none() {
        return Err("Defina um PIN para ativar o acesso sem aprovação.".to_string());
    }
    guard.settings.quality = QualityPreset::parse(&payload.quality);
    guard.settings.start_with_system = payload.start_with_system;
    guard.settings.auto_update = payload.auto_update;
    guard.settings.unattended_enabled = payload.unattended_enabled;
    guard.settings.consent_timeout_seconds = payload.consent_timeout_seconds.clamp(5, 120);
    guard.settings.inactivity_timeout_seconds =
        payload.inactivity_timeout_seconds.clamp(60, 86_400);
    persist_settings(&app, &guard.settings);
    // Reconecta para aplicar (o handler lê a config na conexão).
    start_connection(&app, &mut guard);
    Ok(ui_state(&guard))
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let handle = app.handle().clone();
            let mut state = load_state(&handle);
            if state.credentials.is_some() && state.settings.allow_remote_access {
                start_connection(&handle, &mut state);
            }
            app.manage(Mutex::new(state));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            sign_in,
            create_account,
            google_login,
            register_computer,
            cancel_pending,
            sign_out,
            set_allow_access,
            save_settings
        ])
        .run(tauri::generate_context!())
        .expect("erro ao iniciar o agent desktop");
}
