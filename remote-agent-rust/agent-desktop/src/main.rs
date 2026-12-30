//! Órbita — agent desktop em Rust (Tauri).
//! Telas da prévia aprovada (identidade Órbita), ligadas ao `agent-core`.
//! Bandeja, iniciar com o sistema e instalador NSIS (issue #18).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::Mutex;

use agent_core::api::{email_from_access_token, ApiClient};
use agent_core::config::{parse_properties, AgentSettings, QualityPreset};
use agent_core::consent::{decide, ConsentDecision};
use agent_core::consent::{hash_pin, is_valid_pin_format};
use agent_core::credentials::AgentCredentials;
use agent_core::files::{
    chunk_frame, chunk_frame_with_offset, file_message_json, is_valid_file_name,
    parse_file_message, split_chunk_frame, split_chunk_frame_with_offset, FileHasher, FileMessage,
    IncomingFileWriter, CHUNK_PACE_MS, CHUNK_SIZE_BYTES,
};
use agent_core::protocol::{AgentMessage, ServerMessage};
use agent_core::ws::{
    run_connection, run_file_connection, AgentCommand, AgentEvent, FileCommand, FileEvent,
};
mod webrtc;
#[cfg(windows)]
mod dxgi;

use serde::{Deserialize, Serialize};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_autostart::ManagerExt as _;
use tokio::sync::mpsc;

const AGENT_VERSION: &str = "1.0.0";

// Overlay de sessão (388px da prévia): sem progresso 116px; com a barra
// de arquivo, o conteúdo soma ~209px (padding 20+20, borda 2+2, linha
// do topo ~18, progresso 12+17+10+36+8+15, botões 14+36), então a
// janela cresce pra 212px pra não cortar (overflow hidden no HTML).
const OVERLAY_WIDTH: f64 = 388.0;
const OVERLAY_HEIGHT: f64 = 116.0;
const OVERLAY_HEIGHT_PROGRESS: f64 = 212.0;
// Recolhido, o overlay é só uma alça escura no topo da tela: ele
// expande ao passar o mouse e recolhe ao sair (pedido do Natan).
const OVERLAY_COLLAPSED_WIDTH: f64 = 148.0;
const OVERLAY_COLLAPSED_HEIGHT: f64 = 22.0;

#[derive(Default)]
struct AppState {
    settings: AgentSettings,
    credentials: Option<AgentCredentials>,
    pending_token: Option<String>,
    pending_email: Option<String>,
    pending_first_name: String,
    connection: Option<tauri::async_runtime::JoinHandle<()>>,
    commands: Option<mpsc::Sender<AgentCommand>>,
    pending_session: Option<(String, String)>, // (session_id, requested_by)
    active_session: Option<String>,
    capture_stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    force_keyframe: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    // WebRTC (#23): caminho padrão da sessão; só fica de fora com o
    // opt-out de diagnóstico ORBITA_WEBRTC=0.
    webrtc: Option<std::sync::Arc<webrtc::WebRtcSession>>,
    connected: bool,
    connected_since: Option<u64>,
    last_connection_error: Option<String>,
    last_access: Option<(String, u64)>, // (requested_by, epoch secs)
    // Transferência de arquivos (canal dedicado por sessão).
    file_task: Option<tauri::async_runtime::JoinHandle<()>>,
    file_commands: Option<mpsc::Sender<FileCommand>>,
    pending_file: Option<PendingFile>,
    incoming_file: Option<IncomingTransfer>,
    outgoing_file: Option<OutgoingFile>,
    // Transferências encerradas recentes (idempotência): pedido
    // repetido com o mesmo transferId após reconexão/reload do
    // client recebe o desfecho de novo, sem consentimento nem
    // download duplicados.
    finished_file_transfers: std::collections::VecDeque<FinishedFileTransfer>,
    // Último progresso de arquivo emitido pro overlay (throttle:
    // sub-frame de 64 KB no canal direto não vira evento a cada um).
    last_file_progress_emit: Option<std::time::Instant>,
}

/// Transporte de uma transferência de arquivo: canal direto
/// WebRTC quando aberto, senão o canal WebSocket dedicado. A
/// resposta (aceite/recusa/chunks/confirmação) volta pelo mesmo
/// transporte do pedido.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum FileTransport {
    #[default]
    WebSocket,
    WebRtc,
}

#[derive(Clone, Serialize)]
struct PendingFile {
    transfer_id: String,
    file_name: String,
    file_size: u64,
    sha256: String,
    #[serde(skip)]
    transport: FileTransport,
    /// Client sabe mandar chunks com offset (retomada idempotente).
    #[serde(skip)]
    chunk_offset: bool,
}

/// Download em andamento (client → agent). Sobrevive à queda do
/// transporte: a reconexão com o mesmo transferId retoma daqui,
/// sem novo consentimento e sem baixar de novo.
struct IncomingTransfer {
    transfer_id: String,
    writer: IncomingFileWriter,
    transport: FileTransport,
    chunk_offset: bool,
    /// Último pedido de retomada por lacuna (throttle do ACCEPT).
    last_gap_resume_at: Option<std::time::Instant>,
}

struct OutgoingFile {
    transfer_id: String,
    path: PathBuf,
    file_name: String,
    file_size: u64,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    transport: FileTransport,
    /// Client sabe receber chunks com offset.
    chunk_offset: bool,
    streaming: bool,
}

#[derive(Clone)]
enum FinishedOutcome {
    Received,
    Rejected(String),
    Failed(String),
    Cancelled,
}

#[derive(Clone)]
struct FinishedFileTransfer {
    transfer_id: String,
    file_name: String,
    file_size: u64,
    outcome: FinishedOutcome,
}

/// Registra o desfecho de uma transferência para deduplicar
/// pedido repetido (mesmo transferId) após reconexão/reload.
fn remember_finished_transfer(
    guard: &mut AppState,
    transfer_id: &str,
    file_name: &str,
    file_size: u64,
    outcome: FinishedOutcome,
) {
    guard
        .finished_file_transfers
        .retain(|f| f.transfer_id != transfer_id);
    guard.finished_file_transfers.push_back(FinishedFileTransfer {
        transfer_id: transfer_id.to_string(),
        file_name: file_name.to_string(),
        file_size,
        outcome,
    });
    while guard.finished_file_transfers.len() > 32 {
        guard.finished_file_transfers.pop_front();
    }
}

fn finished_transfer(guard: &AppState, transfer_id: &str) -> Option<FinishedFileTransfer> {
    guard
        .finished_file_transfers
        .iter()
        .find(|f| f.transfer_id == transfer_id)
        .cloned()
}

/// Reenvia o desfecho de uma transferência já encerrada: pedido
/// repetido não gera consentimento nem download de novo.
fn send_finished_outcome(app: &AppHandle, record: &FinishedFileTransfer, transport: FileTransport) {
    let session_id = {
        let state = app.state::<SharedState>();
        let guard = state.lock().unwrap();
        guard.active_session.clone().unwrap_or_default()
    };
    match &record.outcome {
        FinishedOutcome::Received => send_file_json_via(
            app,
            transport,
            &[
                ("type", serde_json::json!("FILE_TRANSFER_RECEIVED")),
                ("remoteSessionId", serde_json::json!(session_id)),
                ("transferId", serde_json::json!(record.transfer_id)),
                ("fileName", serde_json::json!(record.file_name)),
            ],
        ),
        FinishedOutcome::Rejected(reason) => {
            reject_file(app, &record.transfer_id, reason, transport)
        }
        FinishedOutcome::Failed(reason) => send_file_json_via(
            app,
            transport,
            &[
                ("type", serde_json::json!("FILE_TRANSFER_FAILED")),
                ("remoteSessionId", serde_json::json!(session_id)),
                ("transferId", serde_json::json!(record.transfer_id)),
                ("reason", serde_json::json!(reason)),
            ],
        ),
        FinishedOutcome::Cancelled => send_file_json_via(
            app,
            transport,
            &[
                ("type", serde_json::json!("FILE_TRANSFER_CANCEL")),
                ("transferId", serde_json::json!(record.transfer_id)),
            ],
        ),
    }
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
    connected: bool,
    connected_since: Option<u64>,
    last_connection_error: Option<String>,
    pending_consent: Option<String>,
    pending_email: Option<String>,
    account_first_name: Option<String>,
    last_access_by: Option<String>,
    last_access_at: Option<u64>,
    operating_system: String,
    pending_file: Option<PendingFile>,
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
        connected: state.connected,
        connected_since: state.connected_since,
        last_connection_error: state.last_connection_error.clone(),
        pending_consent: state
            .pending_session
            .as_ref()
            .map(|(_, requested_by)| requested_by.clone()),
        pending_email: state.pending_email.clone(),
        account_first_name: state.settings.account_first_name.clone(),
        last_access_by: state.last_access.as_ref().map(|(by, _)| by.clone()),
        last_access_at: state.last_access.as_ref().map(|(_, at)| *at),
        pending_file: state.pending_file.clone(),
        operating_system: match std::env::consts::OS {
            "windows" => "Windows",
            "macos" => "macOS",
            "linux" => "Linux",
            other => other,
        }
        .to_string(),
    }
}

fn epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Janelas separadas por tela, tamanhos da prévia Órbita aprovada
/// (altura interna = prévia − 44 da barra de janela nativa):
/// (label, página, título, largura, altura).
fn window_spec(page: &str) -> Option<(&'static str, &'static str, &'static str, f64, f64)> {
    Some(match page {
        "login" => ("login", "login.html", "órbita agent", 460.0, 680.0),
        "create-account" => (
            "create-account",
            "create-account.html",
            "órbita agent",
            460.0,
            820.0,
        ),
        "register" => ("register", "register.html", "órbita agent", 520.0, 396.0),
        "main" => ("main", "main.html", "órbita agent", 520.0, 596.0),
        "settings" => (
            "settings",
            "settings.html",
            "órbita agent",
            560.0,
            676.0,
        ),
        "consent" => (
            "consent",
            "consent.html",
            "órbita agent",
            460.0,
            436.0,
        ),
        "file-consent" => (
            "file-consent",
            "file-consent.html",
            "órbita agent",
            460.0,
            436.0,
        ),
        _ => return None,
    })
}

/// Cria a janela da tela (ou traz a existente pra frente).
fn open_window(app: &AppHandle, page: &str) -> Option<tauri::WebviewWindow> {
    let (label, file, title, width, height) = window_spec(page)?;
    if let Some(window) = app.get_webview_window(label) {
        let _ = window.show();
        let _ = window.set_focus();
        return Some(window);
    }
    let mut builder =
        tauri::WebviewWindowBuilder::new(app, label, tauri::WebviewUrl::App(file.into()))
            .title(title)
            .inner_size(width, height)
            .resizable(false)
            .center();
    if page == "consent" || page == "file-consent" {
        builder = builder.always_on_top(true);
    }
    match builder.build() {
        Ok(window) => {
            let _ = window.show();
            let _ = window.set_focus();
            Some(window)
        }
        Err(error) => {
            eprintln!("[agent] falha ao abrir janela {label}: {error}");
            None
        }
    }
}

fn close_window(app: &AppHandle, label: &str) {
    if let Some(window) = app.get_webview_window(label) {
        let _ = window.close();
    }
}

/// Navegação entre telas pedida pelo frontend: abre a janela nova e
/// fecha a atual (configurações abre sem fechar a principal; "close"
/// só fecha a janela atual, ex.: salvar/cancelar configurações).
// Async de propósito: criar janela dentro de comando síncrono (thread
// principal) trava o WebView2 no Windows — janela branca e sem fechar.
#[tauri::command]
async fn show_window(page: String, app: AppHandle, window: tauri::WebviewWindow) {
    if page == "close" {
        let _ = window.close();
        return;
    }
    let Some((label, ..)) = window_spec(&page) else {
        return;
    };
    open_window(&app, &page);
    if page != "settings" && window.label() != label {
        if window.label() == "main" {
            // Fechar a principal só minimiza pra bandeja; ao sair da
            // conta ela precisa sumir de verdade.
            let _ = window.destroy();
        } else {
            let _ = window.close();
        }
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
    eprintln!(
        "[agent] conectando: acesso_sem_aprovacao={} pin_definido={}",
        unattended,
        state.settings.pin_hash.is_some()
    );
    let app_handle = app.clone();
    state.connection = Some(tauri::async_runtime::spawn(async move {
        let forward = tauri::async_runtime::spawn(async move {
            while let Some(event) = events_rx.recv().await {
                match event {
                    AgentEvent::Connected => {
                        // try_state, não state: se um evento chegar antes
                        // do manage() no setup, state() entra em panic,
                        // mata esta tarefa e a UI fica "Offline" para
                        // sempre, mesmo com a conexão de pé.
                        if let Some(state) = app_handle.try_state::<SharedState>() {
                            let mut guard = state.lock().unwrap();
                            guard.connected = true;
                            guard.connected_since = Some(epoch_secs());
                            guard.last_connection_error = None;
                        }
                        eprintln!("[agent] conectado");
                        update_tray(&app_handle);
                        let _ = app_handle.emit("agent-event", "connected");
                    }
                    AgentEvent::ConnectionFailed(kind) => {
                        if let Some(state) = app_handle.try_state::<SharedState>() {
                            let mut guard = state.lock().unwrap();
                            guard.last_connection_error = Some(kind.to_string());
                        }
                        let _ = app_handle.emit("agent-event", "connection-failed");
                    }
                    AgentEvent::Disconnected => {
                        if let Some(state) = app_handle.try_state::<SharedState>() {
                            let mut guard = state.lock().unwrap();
                            guard.connected = false;
                            guard.connected_since = None;
                        }
                        end_session(&app_handle);
                        update_tray(&app_handle);
                        let _ = app_handle.emit("agent-event", "disconnected");
                    }
                    AgentEvent::Message(message) => {
                        handle_server_message(&app_handle, message);
                    }
                    AgentEvent::Binary(_) => {}
                }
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
    state.connected = false;
    state.connected_since = None;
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
    let token = api
        .sign_in(&email, &password)
        .await
        .map_err(|e| e.to_string())?;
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
async fn sign_out(app: AppHandle, state: State<'_, SharedState>) -> Result<UiState, String> {
    let mut guard = state.lock().unwrap();
    stop_connection(&mut guard);
    guard.credentials = None;
    guard.settings.computer_name = None;
    guard.settings.account_email = None;
    guard.settings.account_first_name = None;
    let _ = std::fs::remove_file(credentials_path(&app));
    persist_settings(&app, &guard.settings);
    drop(guard);
    close_window(&app, "settings");
    let guard = state.lock().unwrap();
    Ok(ui_state(&guard))
}

#[tauri::command]
fn set_allow_access(allow: bool, app: AppHandle, state: State<'_, SharedState>) -> UiState {
    let mut guard = state.lock().unwrap();
    guard.settings.allow_remote_access = allow;
    persist_settings(&app, &guard.settings);
    if allow {
        start_connection(&app, &mut guard);
    } else {
        stop_connection(&mut guard);
    }
    let state = ui_state(&guard);
    drop(guard);
    update_tray(&app);
    state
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
    apply_autostart(&app, guard.settings.start_with_system);
    // Reconecta para aplicar (o handler lê a config na conexão).
    start_connection(&app, &mut guard);
    Ok(ui_state(&guard))
}

fn send_message(app: &AppHandle, message: AgentMessage) {
    let sender = {
        let state = app.state::<SharedState>();
        let guard = state.lock().unwrap();
        guard.commands.clone()
    };
    if let Some(sender) = sender {
        let _ = sender.try_send(AgentCommand::Message(message));
    }
}

fn handle_server_message(app: &AppHandle, message: ServerMessage) {
    // Sem log da mensagem inteira: ela carrega o PIN e o texto digitado
    // remotamente (TYPE_TEXT/teclas), que não podem ir pro terminal.
    match message {
        ServerMessage::RemoteConnectionRequest {
            requested_by,
            remote_session_id,
            pin,
            ..
        } => {
            let decision = {
                let state = app.state::<SharedState>();
                let guard = state.lock().unwrap();
                decide(
                    guard.settings.unattended_enabled,
                    guard.settings.pin_hash.as_deref(),
                    pin.as_deref(),
                )
            };
            eprintln!(
                "[agent] pedido de conexão: pin_informado={} decisão={decision:?}",
                pin.is_some()
            );
            match decision {
                ConsentDecision::AcceptUnattended => {
                    accept_session(app, remote_session_id, requested_by)
                }
                ConsentDecision::Reject => send_message(
                    app,
                    AgentMessage::ConnectionRejected {
                        remote_session_id,
                        reason: Some("PIN incorreto".to_string()),
                        code: Some("PIN_INCORRECT".to_string()),
                    },
                ),
                ConsentDecision::AskUser => {
                    let timeout = {
                        let state = app.state::<SharedState>();
                        let mut guard = state.lock().unwrap();
                        guard.pending_session =
                            Some((remote_session_id.clone(), requested_by.clone()));
                        guard.settings.consent_timeout_seconds
                    };
                    open_window(app, "consent");
                    let _ = app.emit(
                        "consent-request",
                        serde_json::json!({
                            "sessionId": remote_session_id,
                            "requestedBy": requested_by,
                        }),
                    );
                    // Recusa automática silenciosa após o tempo configurado.
                    let app_handle = app.clone();
                    tauri::async_runtime::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_secs(timeout)).await;
                        let expired = {
                            let state = app_handle.state::<SharedState>();
                            let mut guard = state.lock().unwrap();
                            if guard
                                .pending_session
                                .as_ref()
                                .map(|(id, _)| id == &remote_session_id)
                                .unwrap_or(false)
                            {
                                guard.pending_session = None;
                                true
                            } else {
                                false
                            }
                        };
                        if expired {
                            close_window(&app_handle, "consent");
                            let _ = app_handle.emit("consent-expired", remote_session_id.clone());
                            send_message(
                                &app_handle,
                                AgentMessage::ConnectionRejected {
                                    remote_session_id,
                                    reason: Some("Tempo esgotado".to_string()),
                                    code: None,
                                },
                            );
                        }
                    });
                }
            }
        }
        ServerMessage::WebRtcSignal {
            remote_session_id,
            signal,
        } => {
            // Sinalização WebRTC (#23). Só da sessão ativa; com o
            // opt-out ORBITA_WEBRTC=0 é ignorada e o client cai no
            // fallback WebSocket por timeout.
            if webrtc::enabled() {
                let session = {
                    let state = app.state::<SharedState>();
                    let guard = state.lock().unwrap();
                    if guard.active_session.as_deref() == Some(remote_session_id.as_str()) {
                        guard.webrtc.clone()
                    } else {
                        None
                    }
                };
                if let Some(session) = session {
                    session.handle_signal(signal);
                }
            }
        }
        ServerMessage::RemoteSessionClosed { .. }
        | ServerMessage::RemoteConnectionClosed { .. } => {
            end_session(app);
            let _ = app.emit("session-ended", ());
        }
        other => handle_input_message(app, other),
    }
}

/// Input/controle do client, venha pelo WebSocket ou pelo data
/// channel `input` do WebRTC: mesmo tratamento.
fn handle_input_message(app: &AppHandle, message: ServerMessage) {
    match message {
        ServerMessage::RequestKeyframe => {
            // Client reconectou/retomou com canvas em branco.
            let state = app.state::<SharedState>();
            let guard = state.lock().unwrap();
            if let Some(flag) = &guard.force_keyframe {
                flag.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        other => inject_input(other),
    }
}

fn accept_session(app: &AppHandle, session_id: String, requested_by: String) {
    let session_id_for_files = session_id.clone();
    let (width, height) = screen_size();
    let commands = {
        let state = app.state::<SharedState>();
        let mut guard = state.lock().unwrap();
        guard.pending_session = None;
        guard.active_session = Some(session_id.clone());
        guard.last_access = Some((requested_by.clone(), epoch_secs()));
        guard.commands.clone()
    };
    send_message(
        app,
        AgentMessage::ConnectionAccepted {
            remote_session_id: session_id.clone(),
            screen_width: width,
            screen_height: height,
        },
    );
    close_window(app, "consent");
    open_overlay(app, &requested_by);
    start_file_channel(app, &session_id_for_files);
    let _ = app.emit(
        "session-started",
        serde_json::json!({ "requestedBy": requested_by }),
    );
    if let Some(commands) = commands {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let force_keyframe = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        // WebRTC (#23): armado na sessão aceita, aguardando a offer
        // do client. Tiles/input/arquivos tentam o canal direto e
        // caem pro WebSocket automaticamente se ele não abrir.
        // ORBITA_WEBRTC=0 desliga (diagnóstico).
        let webrtc = if webrtc::enabled() {
            let app_handle = app.clone();
            let app_handle_files = app.clone();
            let credentials = {
                let state = app.state::<SharedState>();
                let guard = state.lock().unwrap();
                guard.credentials.clone()
            };
            let session = webrtc::WebRtcSession::start(
                session_id.clone(),
                credentials,
                commands.clone(),
                std::sync::Arc::new(move |message| {
                    handle_input_message(&app_handle, message)
                }),
                std::sync::Arc::new(move |event| match event {
                    webrtc::FileChannelEvent::Text(text) => {
                        if let Some(parsed) = parse_file_message(&text) {
                            handle_file_event(
                                &app_handle_files,
                                FileEvent::Message(parsed),
                                FileTransport::WebRtc,
                            );
                        }
                    }
                    webrtc::FileChannelEvent::Binary(frame) => {
                        handle_file_event(
                            &app_handle_files,
                            FileEvent::Binary(frame),
                            FileTransport::WebRtc,
                        );
                    }
                    webrtc::FileChannelEvent::Closed => {
                        handle_webrtc_files_closed(&app_handle_files);
                    }
                }),
                force_keyframe.clone(),
            );
            Some(session)
        } else {
            None
        };
        {
            let state = app.state::<SharedState>();
            let mut guard = state.lock().unwrap();
            guard.capture_stop = Some(stop.clone());
            guard.force_keyframe = Some(force_keyframe.clone());
            guard.webrtc = webrtc.clone();
        }
        let quality = {
            let state = app.state::<SharedState>();
            let guard = state.lock().unwrap();
            guard.settings.quality
        };
        std::thread::spawn(move || {
            capture_loop(commands, stop, force_keyframe, quality, webrtc)
        });
    }
}

/// Nome de exibição de quem pediu a sessão: primeiro nome quando é a
/// própria conta (mesmo mapeamento da tela de consentimento), nunca o
/// e-mail cru se der pra evitar.
fn display_name(app: &AppHandle, requested_by: &str) -> String {
    let state = app.state::<SharedState>();
    let guard = state.lock().unwrap();
    match (
        guard.settings.account_first_name.as_deref(),
        guard.settings.account_email.as_deref(),
    ) {
        (Some(first_name), Some(email)) if !first_name.is_empty() && email == requested_by => {
            first_name.to_string()
        }
        _ => requested_by.to_string(),
    }
}

/// Percent-encode mínimo pro parâmetro ?who= do overlay (nome pode ter
/// espaço/acento; e-mail pode ter +).
fn encode_query_value(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char)
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

fn open_overlay(app: &AppHandle, requested_by: &str) {
    if app.get_webview_window("overlay").is_some() {
        return;
    }
    let who = encode_query_value(&display_name(app, requested_by));
    let builder = tauri::WebviewWindowBuilder::new(
        app,
        "overlay",
        tauri::WebviewUrl::App(format!("overlay.html?who={who}").into()),
    )
    .title("Sessão remota — Órbita")
    .inner_size(OVERLAY_COLLAPSED_WIDTH, OVERLAY_COLLAPSED_HEIGHT)
    .resizable(false)
    .decorations(false)
    // Janela transparente e sem sombra: sem isso, os cantos do
    // cartão arredondado mostravam uma borda branca quadrada.
    .transparent(true)
    .shadow(false)
    .always_on_top(true)
    .skip_taskbar(true);
    if let Ok(window) = builder.build() {
        // Alça recolhida no centro do topo do monitor principal;
        // passar o mouse nela expande o bloco (ele é arrastável
        // pelo cabeçalho depois de expandido).
        if let Ok(Some(monitor)) = window.primary_monitor() {
            let size = monitor.size();
            let scale = monitor.scale_factor();
            let x = ((size.width as f64 / scale) - OVERLAY_COLLAPSED_WIDTH) / 2.0;
            let _ = window.set_position(tauri::LogicalPosition::new(x, 0.0));
        }
        let _ = window.show();
    }
}

fn close_overlay(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("overlay") {
        let _ = window.close();
    }
}

/// Expande/recolhe o overlay (hover na alça do topo), mantendo o
/// centro horizontal onde ele estiver — inclusive se o usuário
/// arrastou o bloco para outro lugar da tela.
#[tauri::command]
fn set_overlay_expanded(app: AppHandle, expanded: bool, progress: bool) {
    let Some(window) = app.get_webview_window("overlay") else {
        return;
    };
    let (width, height) = if expanded {
        (
            OVERLAY_WIDTH,
            if progress {
                OVERLAY_HEIGHT_PROGRESS
            } else {
                OVERLAY_HEIGHT
            },
        )
    } else {
        (OVERLAY_COLLAPSED_WIDTH, OVERLAY_COLLAPSED_HEIGHT)
    };
    if let (Ok(position), Ok(size), Ok(scale)) = (
        window.outer_position(),
        window.inner_size(),
        window.scale_factor(),
    ) {
        let current_width = size.width as f64 / scale;
        let x = position.x as f64 / scale + (current_width - width) / 2.0;
        let y = position.y as f64 / scale;
        let _ = window.set_position(tauri::LogicalPosition::new(x.max(0.0), y.max(0.0)));
    }
    let _ = window.set_size(tauri::LogicalSize::new(width, height));
}

fn end_session(app: &AppHandle) {
    close_overlay(app);
    close_window(app, "consent");
    close_window(app, "file-consent");
    stop_file_channel(app);
    let Some(state) = app.try_state::<SharedState>() else {
        return;
    };
    let mut guard = state.lock().unwrap();
    guard.active_session = None;
    guard.pending_session = None;
    if let Some(stop) = guard.capture_stop.take() {
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(session) = guard.webrtc.take() {
        session.shutdown();
    }
    guard.force_keyframe = None;
}

#[tauri::command]
async fn consent_response(
    accept: bool,
    app: AppHandle,
    state: State<'_, SharedState>,
) -> Result<(), String> {
    let pending = {
        let mut guard = state.lock().unwrap();
        guard.pending_session.take()
    };
    close_window(&app, "consent");
    if let Some((session_id, requested_by)) = pending {
        if accept {
            accept_session(&app, session_id, requested_by);
        } else {
            send_message(
                &app,
                AgentMessage::ConnectionRejected {
                    remote_session_id: session_id,
                    reason: Some("Recusado pelo usuário".to_string()),
                    code: None,
                },
            );
        }
    }
    Ok(())
}

#[tauri::command]
async fn end_active_session(app: AppHandle, state: State<'_, SharedState>) -> Result<(), String> {
    let session_id = {
        let guard = state.lock().unwrap();
        guard.active_session.clone()
    };
    if let Some(session_id) = session_id {
        send_message(
            &app,
            AgentMessage::RemoteSessionClosed {
                remote_session_id: session_id,
            },
        );
    }
    end_session(&app);
    let _ = app.emit("session-ended", ());
    Ok(())
}

#[cfg(windows)]
fn screen_size() -> (u32, u32) {
    xcap::Monitor::all()
        .ok()
        .and_then(|monitors| {
            monitors
                .into_iter()
                .find(|m| m.is_primary())
                .map(|m| (m.width(), m.height()))
        })
        .unwrap_or((1920, 1080))
}

#[cfg(not(windows))]
fn screen_size() -> (u32, u32) {
    (1920, 1080)
}

/// Captura e transmite frames no formato de tiles que o client atual
/// entende (ver DirtyRectEngine.java): header de 16 bytes + tiles JPEG.
///
/// Correção de 2026-12-22 (revisão): a primeira tentativa de estabilizar
/// o FPS piorou tudo no PC do usuário (log em %TEMP%\orbita-fps.log:
/// captura despencando pra ~1/s e largura travada em 960). Causas:
/// (1) a resolução adaptativa forçava resize do frame inteiro a cada
/// captura — o resize genérico da crate `image`, mesmo Nearest, custa
/// centenas de ms num notebook fraco; como o custo medido incluía o
/// resize, a escala só descia e nunca voltava (qualidade destruída sem
/// recuperar FPS); (2) o pacing por deadline somava um período a um
/// deadline já futuro a cada frame pesado, inserindo ~um período de
/// espera extra em voltas alternadas. Esta versão volta ao caminho
/// comprovado pré-correção (preset respeitado, sem resize quando o
/// frame já cabe, pacing simples sleep(50ms - trabalho), encode por
/// chunks) e mantém só o inofensivo: heartbeat de tela estática pro
/// contador de FPS ser honesto, backpressure sem confirmar hashes,
/// keyframe periódico espaçado e o diagnóstico [fps] a cada 5 s.
/// Captura GDI própria, já no tamanho alvo do preset.
///
/// Por quê (log do usuário, 2026-12-22, preset Baixa = largura 960):
/// o caminho via xcap capturava 1920×1080 inteiro (BitBlt + GetDIBits
/// + conversão BGRA→RGBA do frame todo, alocando DC/bitmap/buffer a
/// cada volta) e depois o `resize` genérico da crate `image` encolhia
/// o frame inteiro de novo — 180–330 ms por volta mesmo com 1–2 tiles
/// sujas, FPS ~5. Aqui o `StretchBlt` entrega direto em 960×540 numa
/// DIB section reutilizada (sem GetDIBits, sem alocação por frame);
/// só resta copiar os pixels — em BGRA mesmo, sem trocar B↔R do
/// frame inteiro: a troca acontece só na extração RGB das tiles
/// sujas (log de 2026-12-23: captura bruta 25–42 ms é o piso do
/// BitBlt/DWM; cada ms de cópia fora dele conta). Se qualquer
/// chamada GDI falhar, o loop cai pro caminho xcap + downscale
/// manual rápido (esse entrega RGBA; o loop sabe a ordem).
#[cfg(windows)]
struct GdiCapture {
    desktop_dc: windows::Win32::Graphics::Gdi::HDC,
    mem_dc: windows::Win32::Graphics::Gdi::HDC,
    bitmap: windows::Win32::Graphics::Gdi::HBITMAP,
    bits: *mut u8,
    width: u32,
    height: u32,
}

// A DIB section só é tocada pela thread de captura que a criou.
#[cfg(windows)]
unsafe impl Send for GdiCapture {}

#[cfg(windows)]
impl GdiCapture {
    fn new(width: u32, height: u32) -> Option<Self> {
        use windows::Win32::Graphics::Gdi::{
            CreateCompatibleDC, CreateDIBSection, GetDC, ReleaseDC, SelectObject,
            SetStretchBltMode, BITMAPINFO, BITMAPINFOHEADER, COLORONCOLOR, DIB_RGB_COLORS,
        };
        unsafe {
            let desktop_dc = GetDC(None);
            if desktop_dc.is_invalid() {
                return None;
            }
            let mem_dc = CreateCompatibleDC(desktop_dc);
            if mem_dc.is_invalid() {
                ReleaseDC(None, desktop_dc);
                return None;
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32), // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: 0, // BI_RGB
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(
                mem_dc,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                None,
                0,
            )
            .ok()?;
            if bitmap.is_invalid() || bits.is_null() {
                return None;
            }
            SelectObject(mem_dc, windows::Win32::Graphics::Gdi::HGDIOBJ::from(bitmap));
            // COLORONCOLOR ≈ o Nearest que o resize antigo fazia,
            // sem custo de filtro; qualidade do preset intacta.
            SetStretchBltMode(mem_dc, COLORONCOLOR);
            Some(Self {
                desktop_dc,
                mem_dc,
                bitmap,
                bits: bits.cast(),
                width,
                height,
            })
        }
    }

    /// Captura o retângulo (x, y, src_w, src_h) da tela já reduzido
    /// pro tamanho da DIB, escrevendo BGRA em `out` (reutilizado).
    fn capture(&mut self, x: i32, y: i32, src_w: u32, src_h: u32, out: &mut Vec<u8>) -> bool {
        use windows::Win32::Graphics::Gdi::{BitBlt, GdiFlush, StretchBlt, SRCCOPY};
        unsafe {
            let ok = if src_w == self.width && src_h == self.height {
                BitBlt(
                    self.mem_dc,
                    0,
                    0,
                    self.width as i32,
                    self.height as i32,
                    self.desktop_dc,
                    x,
                    y,
                    SRCCOPY,
                )
                .is_ok()
            } else {
                StretchBlt(
                    self.mem_dc,
                    0,
                    0,
                    self.width as i32,
                    self.height as i32,
                    self.desktop_dc,
                    x,
                    y,
                    src_w as i32,
                    src_h as i32,
                    SRCCOPY,
                )
                .as_bool()
            };
            if !ok {
                return false;
            }
            let _ = GdiFlush();
            let pixels = (self.width * self.height) as usize;
            out.resize(pixels * 4, 0);
            // Cópia BGRA pura (memcpy): nada de trocar B↔R do frame
            // inteiro a cada volta — só as tiles sujas são convertidas
            // pra RGB na extração pro encoder.
            let src = std::slice::from_raw_parts(self.bits, pixels * 4);
            out.copy_from_slice(src);
            true
        }
    }
}

#[cfg(windows)]
impl Drop for GdiCapture {
    fn drop(&mut self) {
        use windows::Win32::Graphics::Gdi::{DeleteDC, DeleteObject, ReleaseDC};
        unsafe {
            let _ = DeleteObject(windows::Win32::Graphics::Gdi::HGDIOBJ::from(self.bitmap));
            let _ = DeleteDC(self.mem_dc);
            ReleaseDC(None, self.desktop_dc);
        }
    }
}

/// Downscale nearest manual (fallback xcap): cópia de pixels u32 com
/// passo inteiro, sem o resize genérico da crate `image` (que custava
/// centenas de ms por frame num notebook fraco).
#[cfg(windows)]
fn downscale_nearest(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    out: &mut Vec<u8>,
) {
    out.resize((dst_w * dst_h * 4) as usize, 0);
    let src_px: &[u32] = unsafe {
        std::slice::from_raw_parts(src.as_ptr().cast::<u32>(), (src_w * src_h) as usize)
    };
    let dst_px: &mut [u32] = unsafe {
        std::slice::from_raw_parts_mut(out.as_mut_ptr().cast::<u32>(), (dst_w * dst_h) as usize)
    };
    for dy in 0..dst_h {
        let sy = (dy as u64 * src_h as u64 / dst_h as u64) as u32;
        let src_row = (sy * src_w) as usize;
        let dst_row = (dy * dst_w) as usize;
        for dx in 0..dst_w {
            let sx = (dx as u64 * src_w as u64 / dst_w as u64) as u32;
            dst_px[dst_row + dx as usize] = src_px[src_row + sx as usize];
        }
    }
}

/// Roteia um frame de tiles: data channel WebRTC quando aberto,
/// WebSocket (fallback) nos demais casos.
/// `Err(true)` = canal de comandos fechado (encerrar a captura);
/// `Err(false)` = descartado por backpressure (não confirmar hashes).
#[cfg(windows)]
fn route_frame(
    commands: &mpsc::Sender<AgentCommand>,
    webrtc: &Option<std::sync::Arc<webrtc::WebRtcSession>>,
    payload: Vec<u8>,
) -> Result<(), bool> {
    if let Some(session) = webrtc {
        if session.tiles_open() {
            return if session.try_send_frame(payload) {
                Ok(())
            } else {
                Err(false)
            };
        }
    }
    match commands.try_send(AgentCommand::Binary(payload)) {
        Ok(()) => Ok(()),
        Err(error) => Err(matches!(
            error,
            tokio::sync::mpsc::error::TrySendError::Closed(_)
        )),
    }
}

/// Diff de tiles por hash amostrado (FNV-1a, 1 a cada 16 bytes):
/// preenche `hashes` e as coordenadas sujas contra
/// `previous_hashes` (keyframe = tudo sujo). Extraído do loop pra
/// poder rodar sob demanda no fallback: com a track H.264
/// entregando, diff não roda por frame — só quando o vídeo cai e
/// os tiles precisam do frame atual na mesma volta.
#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn tile_diff(
    raw: &[u8],
    width: u32,
    height: u32,
    tile_size: u32,
    previous_hashes: &[u64],
    keyframe: bool,
    hashes: &mut Vec<u64>,
    dirty_coords: &mut Vec<(u32, u32)>,
) {
    let cols = width.div_ceil(tile_size);
    let rows = height.div_ceil(tile_size);
    let stride = (width * 4) as usize;
    hashes.clear();
    dirty_coords.clear();
    for row in 0..rows {
        for col in 0..cols {
            // FNV-1a amostrado: lê 1 a cada 16 bytes da tile.
            let mut hash: u64 = 0xcbf29ce484222325;
            let x0 = (col * tile_size) as usize;
            let y0 = (row * tile_size) as usize;
            let w = tile_size.min(width - col * tile_size) as usize;
            let h = tile_size.min(height - row * tile_size) as usize;
            for y in (0..h).step_by(4) {
                let line = &raw[(y0 + y) * stride + x0 * 4..(y0 + y) * stride + (x0 + w) * 4];
                for byte in line.iter().step_by(16) {
                    hash ^= *byte as u64;
                    hash = hash.wrapping_mul(0x100000001b3);
                }
            }
            let index = (row * cols + col) as usize;
            if keyframe || previous_hashes.get(index) != Some(&hash) {
                dirty_coords.push((col, row));
            }
            hashes.push(hash);
        }
    }
}

#[cfg(windows)]
fn capture_loop(
    commands: mpsc::Sender<AgentCommand>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    force_keyframe: std::sync::Arc<std::sync::atomic::AtomicBool>,
    quality: QualityPreset,
    webrtc: Option<std::sync::Arc<webrtc::WebRtcSession>>,
) {
    use std::io::Write as _;
    use std::sync::atomic::Ordering::Relaxed;

    // A thread da sessão cria captura DXGI e o MFT H.264. Inicializar
    // COM aqui (MTA) faz parte do contrato do encoder assíncrono; o
    // guard vive até depois de todos os objetos COM da sessão.
    let com_guard = dxgi::ComGuard::new();
    let monitors = match xcap::Monitor::all() {
        Ok(m) => m,
        Err(_) => return,
    };
    let Some(monitor) = monitors.into_iter().find(|m| m.is_primary()) else {
        return;
    };
    let tile_size: u32 = 256;
    // Diff de tiles por hash (sem copiar o frame inteiro a cada volta):
    // só envia os que mudaram; keyframe no início, sob pedido e a
    // cada 15 s como rede de segurança.
    let mut previous_hashes: Vec<u64> = Vec::new();
    let mut last_keyframe = std::time::Instant::now() - std::time::Duration::from_secs(60);
    // Diagnóstico discreto a cada 5 s: terminal (debug) e arquivo em
    // %TEMP%\orbita-fps.log (release não tem console). Custo: uma
    // linha formatada a cada 5 s.
    let log_path = std::env::temp_dir().join("orbita-fps.log");
    let _ = std::fs::write(&log_path, "[fps] início da sessão\n");
    let mut stats_since = std::time::Instant::now();
    let (mut st_captures, mut st_sent, mut st_heartbeats, mut st_dropped) =
        (0u64, 0u64, 0u64, 0u64);
    let (mut st_capture_ms, mut st_encode_ms, mut st_dirty, mut st_bytes) =
        (0f64, 0f64, 0u64, 0u64);
    // Tempos por etapa pra provar onde o tempo vai: captura bruta,
    // resize (só fallback xcap) e diff/hash.
    let (mut st_raw_ms, mut st_resize_ms, mut st_diff_ms) = (0f64, 0f64, 0f64);
    let mut st_width: u32;
    // Geometria da tela e tamanho alvo do preset (teto, nunca alvo
    // de redução adaptativa: largura 960 = preset Baixa salvo).
    let (mon_x, mon_y) = (monitor.x(), monitor.y());
    let (src_w, src_h) = (monitor.width(), monitor.height());
    let width = src_w.min(quality.max_width());
    let height = if src_w > width {
        src_h * width / src_w
    } else {
        src_h
    };
    let mut gdi = GdiCapture::new(width, height);
    // DXGI + encode de hardware (#34) como caminho nativo, sempre
    // ativo e sondado aqui na inicialização da sessão: captura
    // Desktop Duplication preferida, GDI de fallback na mesma volta
    // em qualquer falha. Sem toggle — opt-out de diagnóstico é
    // ORBITA_DXGI=0 (volta pra GDI + tiles JPEG).
    // Observabilidade: toda linha [dxgi] vai pro terminal E pro
    // orbita-fps.log (release não tem console). Sem isto, opt-out,
    // binário antigo e duplicação falhando geravam o mesmo log
    // silencioso em GDI — foi o que aconteceu no primeiro teste no
    // notebook (2026-12-27): nenhuma linha [dxgi], sem como saber
    // o motivo.
    let log_line = |line: &str| {
        eprintln!("{line}");
        if let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(&log_path) {
            let _ = writeln!(file, "{line}");
        }
    };
    let flag = |name: &str| -> (bool, String) {
        match std::env::var(name) {
            Ok(v) => (v.trim() == "1", format!("{v:?}")),
            Err(_) => (false, "ausente".into()),
        }
    };
    if let Some(diagnostic) = &com_guard.diagnostic {
        log_line(diagnostic);
    }
    // Nativo por padrão: só ORBITA_DXGI=0/false/off desliga.
    // ORBITA_DXGI_ENCODE=1 continua sendo o bench puro, e só faz
    // sentido junto do opt-out (com o caminho nativo ligado, quem
    // encoda é a track de vídeo).
    let dxgi_enabled = webrtc::dxgi_enabled();
    let dxgi_flag = match std::env::var("ORBITA_DXGI") {
        Ok(v) => format!("{v:?}"),
        Err(_) => "ausente (padrão ligado)".into(),
    };
    let (encode_enabled, encode_flag) = flag("ORBITA_DXGI_ENCODE");
    log_line(&format!(
        "[dxgi] caminho nativo (#34): ORBITA_DXGI={dxgi_flag} ORBITA_DXGI_ENCODE={encode_flag}{}",
        if dxgi_enabled {
            ""
        } else if encode_enabled {
            " — opt-out do caminho nativo; bench de encode com tiles entregues"
        } else {
            " — opt-out neste processo, captura segue em GDI + tiles"
        }
    ));
    let mut dxgi_capture: Option<dxgi::DxgiCapture> = None;
    let mut dxgi_retry_at = std::time::Instant::now();
    let mut via = "GDI";
    // Motivo atual de não estar em DXGI, mostrado na linha [fps].
    let mut dxgi_reason = if dxgi_enabled {
        "iniciando".to_string()
    } else {
        "opt-out".to_string()
    };
    if dxgi_enabled || encode_enabled {
        for line in dxgi::probe() {
            log_line(&line);
        }
    }
    if dxgi_enabled {
        match dxgi::DxgiCapture::new(width, height) {
            Ok(capture) => {
                log_line(&format!(
                    "[dxgi] captura ativa: fonte {}x{} -> preset {}x{}",
                    capture.source_size.0, capture.source_size.1, width, height
                ));
                dxgi_capture = Some(capture);
                dxgi_reason = "ativo".into();
            }
            Err(e) => {
                log_line(&format!(
                    "[dxgi] captura indisponível ({e}); seguindo em GDI, nova tentativa a cada 5 s"
                ));
                dxgi_reason = format!("indisponível: {e}");
            }
        }
    }
    // Encoder H.264 direto via IMFTransform (#34), em cadeia:
    // hardware com IMFDXGIDeviceManager sobre o device da
    // duplicação -> hardware sem manager -> software -> tiles.
    // Caminho nativo: entrega pela track de vídeo WebRTC quando
    // ela negociar/conectar (tiles JPEG até lá e em qualquer
    // falha). Sem WebRTC na sessão (ORBITA_WEBRTC=0) não há track
    // pra entregar, então o encoder nem é criado — a captura DXGI
    // segue valendo pros tiles. ORBITA_DXGI=0 com
    // ORBITA_DXGI_ENCODE=1: mesma cadeia em modo bench (mede e
    // descarta, tiles entregues).
    // Bitrate por preset pensado pra texto de desktop em baseline
    // (sem CABAC): 4 Mbps a 1080p30 borrava mesmo com o VBV certo.
    // Alta 8 Mbps ≈ 1 MB/s, ainda abaixo dos 1,7–3 MB/s do JPEG.
    let video_bitrate = match quality {
        QualityPreset::Low => 2_500_000,
        QualityPreset::Medium => 5_000_000,
        QualityPreset::High => 8_000_000,
    };
    let mut hw_encoder: Option<dxgi::H264EncoderWorker> = None;
    let mut hw_reason: Option<String> = None;
    // Encoder só é sondado se há pra onde entregar (track WebRTC)
    // ou bench pedido; o log [fps] usa isto pra não anunciar
    // "aguardando track" numa sessão sem WebRTC.
    let encoder_attempted = (dxgi_enabled && webrtc.is_some()) || encode_enabled;
    if encoder_attempted {
        let (device, device_source) = match dxgi_capture.as_ref() {
            Some(capture) => (
                Some(capture.device()),
                "device da duplicação DXGI".to_string(),
            ),
            None => (
                None,
                "sem captura DXGI ativa; device próprio do adaptador anexado".to_string(),
            ),
        };
        let mut encoder =
            dxgi::H264EncoderChain::new(width, height, video_bitrate, 30, device, device_source);
        for line in encoder.take_diagnostics() {
            log_line(&line);
        }
        if encoder.is_available() {
            log_line(&format!(
                "[dxgi] encoder H.264 ativo: {} ({width}x{height}, {:.1} Mbps alvo, 30 fps, IMFTransform direto{})",
                encoder.description().unwrap_or_else(|| "?".into()),
                video_bitrate as f64 / 1_000_000.0,
                if dxgi_enabled && webrtc.is_some() { "" } else { ", modo bench" }
            ));
            // Thread própria com caixa de correio latest-frame-wins:
            // o transform pode mergulhar pra 50–170 ms sob carga e
            // isso não pode segurar o loop de captura (2026-12-28).
            hw_encoder = Some(dxgi::H264EncoderWorker::spawn(encoder));
        } else {
            let reason = encoder.failure_summary();
            log_line(&format!(
                "[dxgi] encoder H.264 indisponível em todas as tentativas: {reason}; seguindo nos tiles JPEG"
            ));
            hw_reason = Some(format!("indisponível: {reason}"));
            if let Some(session) = &webrtc {
                session.disable_video(&reason);
            }
        }
    }
    let (mut st_hw_ms, mut st_hw_frames, mut st_hw_bytes) = (0f64, 0u64, 0u64);
    let mut st_video_sent: u64 = 0;
    let mut st_last_hardware = true;
    let mut last_video_keyframe = std::time::Instant::now() - std::time::Duration::from_secs(60);
    let mut last_video_sent_at: Option<std::time::Instant> = None;
    let mut last_dirty_at: Option<std::time::Instant> = None;
    let mut video_refresh_needed = false;
    let mut last_video_fed_at: Option<std::time::Instant> = None;
    let (mut st_video_skipped_static, mut st_video_captures) = (0u64, 0u64);
    // Track H.264 já entregou frame nesta sessão e segue aberta:
    // só então a cópia CPU + diff de tiles saem do caminho (antes
    // disso os tiles são o caminho vigente e precisam do frame).
    // Cai pra falso se a track fechar ou o encoder falhar — a
    // cópia CPU retoma na volta seguinte, e na volta da queda o
    // readback da textura GPU recompõe os tiles.
    let mut video_delivering = false;
    let mut st_cpu_skipped: u64 = 0;
    let mut last_gpu_copy_error: Option<String> = None;
    let mut video_stats_since = std::time::Instant::now();
    let mut prev_encoder_stats = dxgi::EncoderStats::default();
    let mut raw_frame: Vec<u8> = Vec::new();
    // Ordem dos canais do frame bruto: GDI entrega BGRA, o fallback
    // xcap entrega RGBA. A extração RGB das tiles respeita isto.
    let mut frame_bgra: bool;
    // Qualidade degradada em cena pesada (fator < 1 / 4:2:0) não pode
    // ficar na tela depois que a cena assenta: ~700 ms após o último
    // frame pesado, um keyframe em qualidade cheia recompõe a imagem
    // (antes só o keyframe periódico de 15 s fazia isso).
    let mut refresh_pending = false;
    let mut last_heavy: Option<std::time::Instant> = None;
    let mut hashes: Vec<u64> = Vec::new();
    let mut dirty_coords: Vec<(u32, u32)> = Vec::new();

    while !stop.load(Relaxed) {
        let started = std::time::Instant::now();
        let capture_ts_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let raw_started = std::time::Instant::now();
        let mut resize_ms = 0f64;
        // DXGI primeiro: frame novo ou "sem mudança" (reusa o
        // anterior, tela parada custa ~0). Falha (access lost em
        // UAC/lock/resolução) cai pro GDI nesta volta e tenta
        // recriar a duplicação a cada 5 s, sem derrubar a sessão.
        if dxgi_enabled && dxgi_capture.is_none() && std::time::Instant::now() >= dxgi_retry_at {
            match dxgi::DxgiCapture::new(width, height) {
                Ok(capture) => {
                    log_line("[dxgi] captura de volta");
                    dxgi_capture = Some(capture);
                    dxgi_reason = "ativo".into();
                }
                Err(e) => dxgi_reason = format!("indisponível: {e}"),
            }
            dxgi_retry_at = std::time::Instant::now() + std::time::Duration::from_secs(5);
        }
        // Com a track H.264 ativa E já entregando pela conversão
        // GPU, a cópia GPU→CPU e o diff de tiles saem do caminho:
        // era o trabalho restante disputando CPU com
        // servidor+client+YouTube no notebook (captura bruta
        // 13–27 ms sob carga, 2026-12-28, com conversão GPU a
        // 0,1–0,4 ms/frame). O frame vive na textura GPU retida;
        // tela estática é detectada pelos metadados da duplicação
        // (AccumulatedFrames), sem hash. Se o vídeo cair nesta
        // volta, o readback da textura retida recompõe os tiles
        // com keyframe na mesma volta (abaixo).
        let track_open = webrtc.as_ref().map(|s| s.video_open()).unwrap_or(false);
        if !track_open {
            video_delivering = false;
        }
        let skip_cpu = video_delivering
            && track_open
            && dxgi_capture
                .as_ref()
                .map(|capture| {
                    capture.gpu_copy_error.is_none() && capture.gpu_frame().is_some()
                })
                .unwrap_or(false)
            && hw_encoder
                .as_ref()
                .map(|encoder| encoder.uses_gpu_input(true))
                .unwrap_or(false);
        let mut captured = false;
        // Conteúdo de imagem realmente novo (metadados da
        // duplicação; NoChange e frame só-de-ponteiro são estática):
        // é o sinal de movimento pra alimentar o encoder, sem diff.
        let mut frame_content_changed = false;
        // raw_frame corresponde ao frame desta volta? Falso quando
        // a cópia CPU foi pulada — ele está velho e só pode ser
        // usado depois de um readback.
        let mut cpu_frame_current = false;
        if let Some(capture) = dxgi_capture.as_mut() {
            match capture.capture(&mut raw_frame, !skip_cpu) {
                dxgi::DxgiOutcome::Frame { content_changed } => {
                    captured = true;
                    frame_content_changed = content_changed;
                    cpu_frame_current = !skip_cpu;
                    via = "DXGI";
                    dxgi_reason = "ativo".into();
                }
                dxgi::DxgiOutcome::NoChange if !raw_frame.is_empty() || skip_cpu => {
                    captured = true;
                    cpu_frame_current = !skip_cpu;
                    via = "DXGI";
                    dxgi_reason = "ativo".into();
                }
                dxgi::DxgiOutcome::NoChange => {
                    dxgi_reason = "aguardando primeiro frame".into();
                }
                dxgi::DxgiOutcome::Failed(reason) => {
                    log_line(&format!(
                        "[dxgi] captura falhou ({reason}); voltando ao GDI"
                    ));
                    dxgi_reason = reason;
                    dxgi_capture = None;
                    dxgi_retry_at = std::time::Instant::now() + std::time::Duration::from_secs(5);
                }
            }
        }
        if !captured {
            captured = match gdi.as_mut() {
                Some(capturer) => capturer.capture(mon_x, mon_y, src_w, src_h, &mut raw_frame),
                None => false,
            };
            if captured {
                via = "GDI";
                cpu_frame_current = true;
            }
        }
        frame_bgra = captured;
        if !captured {
            via = "xcap";
            // Fallback xcap (GDI indisponível/falhou): captura nativa
            // + downscale manual rápido, nunca o resize da `image`.
            gdi = None;
            let Ok(frame) = monitor.capture_image() else {
                std::thread::sleep(std::time::Duration::from_millis(100));
                continue;
            };
            if frame.width() == width && frame.height() == height {
                raw_frame = frame.into_raw();
            } else {
                let resize_started = std::time::Instant::now();
                downscale_nearest(
                    frame.as_raw(),
                    frame.width(),
                    frame.height(),
                    width,
                    height,
                    &mut raw_frame,
                );
                resize_ms = resize_started.elapsed().as_secs_f64() * 1000.0;
            }
            cpu_frame_current = true;
        }
        st_raw_ms += raw_started.elapsed().as_secs_f64() * 1000.0 - resize_ms;
        st_resize_ms += resize_ms;
        st_width = width;
        let cols = width.div_ceil(tile_size);
        let rows = height.div_ceil(tile_size);
        let refresh_due = refresh_pending
            && last_heavy
                .map(|t| t.elapsed() >= std::time::Duration::from_millis(700))
                .unwrap_or(false);
        let mut keyframe = force_keyframe.load(Relaxed)
            || refresh_due
            || last_keyframe.elapsed() >= std::time::Duration::from_secs(15)
            || previous_hashes.len() != (cols * rows) as usize;
        st_captures += 1;
        st_video_captures += 1;

        // Diff de tiles só quando o frame CPU é o vigente e alguém
        // pode precisar dele (tiles são o caminho, ou o vídeo ainda
        // não provou entrega). Com a cópia pulada, dirty fica vazio
        // e os hashes envelhecem — o fallback força keyframe e
        // recalcula, então hash velho nunca decide envio.
        hashes.clear();
        dirty_coords.clear();
        if cpu_frame_current {
            let diff_started = std::time::Instant::now();
            tile_diff(
                &raw_frame,
                width,
                height,
                tile_size,
                &previous_hashes,
                keyframe,
                &mut hashes,
                &mut dirty_coords,
            );
            st_diff_ms += diff_started.elapsed().as_secs_f64() * 1000.0;
        } else {
            st_cpu_skipped += 1;
        }
        let capture_ms = started.elapsed().as_secs_f64() * 1000.0;
        st_capture_ms += capture_ms;

        // Conteúdo novo nesta volta: metadados da duplicação ou
        // tile suja no diff (fallback GDI/xcap não tem metadados).
        let content_new = frame_content_changed || !dirty_coords.is_empty();
        if content_new {
            last_dirty_at = Some(std::time::Instant::now());
        }
        let header = |keyframe: bool, tile_count: usize| -> Vec<u8> {
            let mut payload = Vec::with_capacity(16);
            payload.extend_from_slice(&capture_ts_ms.to_be_bytes());
            payload.extend_from_slice(&(width as u16).to_be_bytes());
            payload.extend_from_slice(&(height as u16).to_be_bytes());
            payload.extend_from_slice(&(tile_size as u16).to_be_bytes());
            payload.push(if keyframe { 1 } else { 0 });
            payload.push(tile_count.min(255) as u8);
            payload
        };

        // Track de vídeo H.264 (#34) ativa: alimentação contínua,
        // desacoplada do diff de tiles. Antes o encoder só era
        // alimentado em volta com tile suja — e, sem crédito de
        // entrada, a volta só coletava saída e perdia o frame sem
        // contar descarte: captura 23–30/s, alimentados 11–15/s,
        // vídeo a ~15 fps no notebook (2026-12-27). Agora todo
        // frame novo da duplicação (ou tile suja, no fallback GDI)
        // vai pro encoder; tela parada pula consciente (contado no
        // log [video]), com um frame de manutenção por segundo e o
        // keyframe de refinamento ao assentar. Com a track
        // entregando, nem cópia CPU nem diff rodam (acima); tiles
        // seguem sendo o fallback quando a track não está ativa ou
        // o encoder falha — e o backpressure da fila de tiles não
        // pode mais segurar o vídeo.
        // Textura BGRA residente na GPU pra conversão NV12 pelo
        // video processor (sem voltar pra CPU). Erro da cópia GPU
        // loga uma vez; o encoder segue na conversão CPU.
        let gpu_frame = if via == "DXGI" {
            dxgi_capture.as_ref().and_then(|capture| {
                if capture.gpu_copy_error != last_gpu_copy_error {
                    if let Some(error) = &capture.gpu_copy_error {
                        log_line(&format!(
                            "[dxgi] cópia do frame pra GPU falhou ({error}); conversão segue em CPU"
                        ));
                    }
                    last_gpu_copy_error = capture.gpu_copy_error.clone();
                }
                capture.gpu_frame()
            })
        } else {
            None
        };
        let mut handled_by_video = false;
        let video_active = dxgi_enabled
            && hw_encoder.is_some()
            && webrtc.as_ref().map(|s| s.video_open()).unwrap_or(false);
        if video_active {
            let refine_due = video_refresh_needed
                && last_dirty_at
                    .map(|t| t.elapsed() >= std::time::Duration::from_millis(700))
                    .unwrap_or(false)
                && last_video_keyframe.elapsed() >= std::time::Duration::from_secs(2);
            let force_key = keyframe
                || refine_due
                || last_video_keyframe.elapsed() >= std::time::Duration::from_secs(15);
            let stale = last_video_fed_at
                .map(|t| t.elapsed() >= std::time::Duration::from_secs(1))
                .unwrap_or(true);
            let feed = content_new || force_key || stale;
            // Cópia CPU pulada mas o encoder não vai usar a textura
            // GPU nesta volta (cópia GPU falhou, conversão GPU
            // desligada ou tentativa sem device manager): materializa
            // o frame retido agora — readback uma vez, e da volta
            // seguinte a cópia CPU retoma porque uses_gpu_input
            // volta falso. Sem readback nem GDI, não encoda frame
            // velho: cai pros tiles/heartbeat e a próxima captura
            // já copia pra CPU.
            let mut materialize_failed = false;
            if feed
                && !cpu_frame_current
                && !hw_encoder
                    .as_ref()
                    .map(|encoder| encoder.uses_gpu_input(gpu_frame.is_some()))
                    .unwrap_or(false)
            {
                let readback = dxgi_capture
                    .as_mut()
                    .map(|capture| capture.readback_gpu(&mut raw_frame))
                    .unwrap_or_else(|| Err("sem captura DXGI".into()));
                match readback {
                    Ok(()) => {
                        cpu_frame_current = true;
                        frame_bgra = true;
                    }
                    Err(_) => {
                        let gdi_ok = match gdi.as_mut() {
                            Some(capturer) => {
                                capturer.capture(mon_x, mon_y, src_w, src_h, &mut raw_frame)
                            }
                            None => false,
                        };
                        if gdi_ok {
                            cpu_frame_current = true;
                            frame_bgra = true;
                            via = "GDI";
                        } else {
                            materialize_failed = true;
                            video_delivering = false;
                        }
                    }
                }
            }
            // Resultados do worker (sem esperar): frames prontos vão
            // pra track; falha de todas as tentativas desliga o
            // vídeo e os tiles recompõem nesta volta.
            if let Some(encoder) = hw_encoder.as_mut() {
                for line in encoder.take_diagnostics() {
                    log_line(&line);
                }
            }
            let mut encoder_failed: Option<String> = None;
            let mut sent_any = false;
            for result in hw_encoder
                .as_ref()
                .map(|encoder| encoder.drain_results())
                .unwrap_or_default()
            {
                match result {
                    Ok(outcome) => {
                        if outcome.dropped_no_credit {
                            st_dropped += 1;
                        }
                        let frame_count = outcome.frames.len();
                        for encoded in outcome.frames {
                            st_last_hardware = encoded.hardware;
                            st_hw_ms += encoded.ms;
                            st_hw_frames += 1;
                            st_hw_bytes += encoded.data.len() as u64;
                            st_encode_ms += encoded.ms;
                            let payload_len = encoded.data.len() as u64;
                            // Duração real desde o frame anterior; com
                            // mais de um frame drenado na volta, cada um
                            // vale o período nominal.
                            let duration = if frame_count > 1 {
                                std::time::Duration::from_millis(33)
                            } else {
                                last_video_sent_at
                                    .map(|t| t.elapsed())
                                    .unwrap_or(std::time::Duration::from_millis(33))
                                    .clamp(
                                        std::time::Duration::from_millis(1),
                                        std::time::Duration::from_millis(1000),
                                    )
                            };
                            let sent = webrtc
                                .as_ref()
                                .map(|s| s.try_send_video(encoded.data, duration))
                                .unwrap_or(false);
                            if sent {
                                sent_any = true;
                                // Track entregando: da próxima volta em
                                // diante cópia CPU e diff saem do caminho.
                                video_delivering = true;
                                last_video_sent_at = Some(std::time::Instant::now());
                                st_sent += 1;
                                st_video_sent += 1;
                                st_bytes += payload_len;
                                if encoded.keyframe {
                                    last_video_keyframe = std::time::Instant::now();
                                    last_keyframe = std::time::Instant::now();
                                    force_keyframe.store(false, Relaxed);
                                    refresh_pending = false;
                                    video_refresh_needed = false;
                                }
                            } else {
                                st_dropped += 1;
                                // Frame H.264 descartado quebra a cadeia
                                // de predição: próximo é keyframe.
                                force_keyframe.store(true, Relaxed);
                            }
                        }
                    }
                    Err(e) => encoder_failed = Some(e),
                }
            }
            if let Some(e) = encoder_failed {
                log_line(&format!(
                    "[dxgi] encoder H.264 falhou em todas as tentativas ({e}); desligando o vídeo e voltando pros tiles"
                ));
                hw_reason = Some(format!("falhou: {e}"));
                hw_encoder = None;
                video_delivering = false;
                if let Some(session) = &webrtc {
                    session.disable_video(&e);
                }
            } else if materialize_failed {
                // Sem frame materializável nesta volta: tiles
                // abaixo mandam heartbeat/keyframe e a próxima
                // captura volta a copiar pra CPU.
            } else {
                handled_by_video = true;
                if feed {
                    // Deposita e segue: se o encoder atrasou, o frame
                    // anterior esperando na caixa é descartado
                    // (latest-frame-wins, contado no log [video]).
                    // Job só-GPU não clona o frame CPU.
                    let gpu_only = hw_encoder
                        .as_ref()
                        .map(|encoder| encoder.uses_gpu_input(gpu_frame.is_some()))
                        .unwrap_or(false);
                    hw_encoder.as_ref().unwrap().submit(
                        if gpu_only {
                            Vec::new()
                        } else {
                            raw_frame.clone()
                        },
                        width,
                        frame_bgra,
                        gpu_frame.clone(),
                        force_key,
                    );
                    last_video_fed_at = Some(std::time::Instant::now());
                    if cpu_frame_current {
                        previous_hashes.clone_from(&hashes);
                    }
                    st_dirty += dirty_coords.len() as u64;
                    if content_new {
                        video_refresh_needed = true;
                    }
                    if refine_due {
                        video_refresh_needed = false;
                    }
                } else {
                    st_video_skipped_static += 1;
                    // Última mudança não fica presa no pipeline:
                    // coleta saída pendente sem alimentar frame novo.
                    hw_encoder.as_ref().unwrap().submit_poll();
                }
                if !webrtc.as_ref().map(|s| s.video_open()).unwrap_or(false) {
                    // Track caiu: tiles recompõem a tela com keyframe
                    // já nesta volta (readback abaixo).
                    handled_by_video = false;
                    video_delivering = false;
                } else if !sent_any && !content_new {
                    // Tela estática: heartbeat pro FPS/latência
                    // do client refletirem a captura.
                    match route_frame(&commands, &webrtc, header(false, 0)) {
                        Ok(()) => st_heartbeats += 1,
                        Err(true) => break,
                        Err(false) => {}
                    }
                }
            }
        }
        if !handled_by_video {
            if !cpu_frame_current {
                // Vídeo caiu/encoder falhou com a cópia CPU pulada:
                // readback da textura GPU retida (ou GDI) e diff de
                // keyframe agora, pra tela voltar pros tiles nesta
                // volta — hash velho nunca decide envio.
                let readback = dxgi_capture
                    .as_mut()
                    .map(|capture| capture.readback_gpu(&mut raw_frame))
                    .unwrap_or_else(|| Err("sem captura DXGI".into()));
                let materialized = match readback {
                    Ok(()) => true,
                    Err(_) => match gdi.as_mut() {
                        Some(capturer) => {
                            let ok =
                                capturer.capture(mon_x, mon_y, src_w, src_h, &mut raw_frame);
                            if ok {
                                via = "GDI";
                            }
                            ok
                        }
                        None => false,
                    },
                };
                if materialized {
                    frame_bgra = true;
                    keyframe = true;
                    force_keyframe.store(true, Relaxed);
                    let diff_started = std::time::Instant::now();
                    tile_diff(
                        &raw_frame,
                        width,
                        height,
                        tile_size,
                        &previous_hashes,
                        true,
                        &mut hashes,
                        &mut dirty_coords,
                    );
                    st_diff_ms += diff_started.elapsed().as_secs_f64() * 1000.0;
                    last_dirty_at = Some(std::time::Instant::now());
                }
                // Sem materializar: dirty vazio manda heartbeat e a
                // próxima captura já copia pra CPU (video_delivering
                // falso), sem tela travada além de uma volta.
            }
            if dirty_coords.is_empty() {
                previous_hashes.clone_from(&hashes);
                match route_frame(&commands, &webrtc, header(false, 0)) {
                    Ok(()) => st_heartbeats += 1,
                    Err(true) => break,
                    Err(false) => {}
                }
            } else if !webrtc.as_ref().map(|s| s.tiles_open()).unwrap_or(false)
                && commands.max_capacity() - commands.capacity() >= 4
            {
                // Backpressure dos tiles: rede/relay atrás do ritmo.
                // Descarta sem confirmar hashes; a próxima captura
                // redetecta o que mudou.
                st_dropped += 1;
            } else {
                let encode_started = std::time::Instant::now();
                // Encode JPEG das tiles sujas em paralelo. Log de
                // 2026-12-23 (1366×768, vídeo): encode 60–131 ms com
                // 10–18 tiles era o gargalo que derrubava a captura pra
                // 5,8–9,9/s, porque captura e encode são seriais na
                // volta. Melhorias, medidas contra o encoder antigo:
                // - crate `jpeg-encoder` com SIMD: ~3x mais rápido e
                //   arquivos 17–28% menores na mesma qualidade;
                // - extração RGB direta do frame BGRA/RGBA (sem tile
                //   RGBA intermediária nem conversão RGBA→RGB do encoder);
                // - 4:2:0 em cena pesada (dirty > 40%): menos ~17% de
                //   tempo e ~14% de banda; cena leve segue 4:2:2, igual
                //   a antes, pra texto não borrar;
                // - balanceamento dinâmico entre threads (índice atômico):
                //   os chunks fixos de antes deixavam uma thread com
                //   5 tiles e outra com 2 em frame de 17.
                let dirty_ratio = dirty_coords.len() as f32 / (cols * rows) as f32;
                // Keyframe é a imagem de referência: sempre qualidade
                // cheia e 4:2:2, mesmo com dirty = 100% (antes ele caía
                // no fator degradado de cena pesada).
                let quality_factor = if keyframe || dirty_ratio <= 0.4 {
                    1.0
                } else if dirty_ratio > 0.7 {
                    0.55
                } else {
                    0.75
                };
                if quality_factor < 1.0 {
                    refresh_pending = true;
                    last_heavy = Some(std::time::Instant::now());
                }
                let jpeg_quality = (quality.base_quality() * quality_factor * 100.0) as u8;
                let sampling = if !keyframe && dirty_ratio > 0.4 {
                    jpeg_encoder::SamplingFactor::R_4_2_0
                } else {
                    jpeg_encoder::SamplingFactor::R_4_2_2
                };
                let encode_tile = |col: u32, row: u32| -> Option<(u32, u32, Vec<u8>)> {
                    let x = col * tile_size;
                    let y = row * tile_size;
                    let w = tile_size.min(width - x);
                    let h = tile_size.min(height - y);
                    // Extrai a tile já em RGB (3 bytes/pixel), trocando
                    // B↔R só aqui quando o frame é BGRA (GDI).
                    let mut tile_rgb = Vec::with_capacity((w * h * 3) as usize);
                    for ty in 0..h {
                        let start = (((y + ty) * width + x) * 4) as usize;
                        let line = &raw_frame[start..start + (w * 4) as usize];
                        if frame_bgra {
                            for px in line.chunks_exact(4) {
                                tile_rgb.extend_from_slice(&[px[2], px[1], px[0]]);
                            }
                        } else {
                            for px in line.chunks_exact(4) {
                                tile_rgb.extend_from_slice(&px[..3]);
                            }
                        }
                    }
                    let mut jpeg = Vec::with_capacity((w * h / 8) as usize);
                    let mut encoder = jpeg_encoder::Encoder::new(&mut jpeg, jpeg_quality);
                    encoder.set_sampling_factor(sampling);
                    match encoder.encode(
                        &tile_rgb,
                        w as u16,
                        h as u16,
                        jpeg_encoder::ColorType::Rgb,
                    ) {
                        Ok(()) => Some((col, row, jpeg)),
                        Err(_) => None,
                    }
                };
                let dirty: Vec<(u32, u32, Vec<u8>)> = if dirty_coords.len() <= 2 {
                    // Poucas tiles: sequencial, sem custo de spawn.
                    dirty_coords
                        .iter()
                        .filter_map(|(col, row)| encode_tile(*col, *row))
                        .collect()
                } else {
                    let threads = std::thread::available_parallelism()
                        .map(|n| n.get())
                        .unwrap_or(4)
                        .min(dirty_coords.len());
                    let next = std::sync::atomic::AtomicUsize::new(0);
                    std::thread::scope(|scope| {
                        let handles: Vec<_> = (0..threads)
                            .map(|_| {
                                scope.spawn(|| {
                                    let mut local = Vec::new();
                                    loop {
                                        let index = next.fetch_add(1, Relaxed);
                                        let Some((col, row)) = dirty_coords.get(index) else {
                                            break;
                                        };
                                        if let Some(tile) = encode_tile(*col, *row) {
                                            local.push(tile);
                                        }
                                    }
                                    local
                                })
                            })
                            .collect();
                        handles
                            .into_iter()
                            .flat_map(|h| h.join().unwrap_or_default())
                            .collect()
                    })
                };
                st_encode_ms += encode_started.elapsed().as_secs_f64() * 1000.0;
                st_dirty += dirty.len() as u64;

                let mut payload = header(keyframe, dirty.len());
                for (col, row, jpeg) in &dirty {
                    let w = tile_size.min(width - col * tile_size);
                    let h = tile_size.min(height - row * tile_size);
                    payload.push(*col as u8);
                    payload.push(*row as u8);
                    payload.extend_from_slice(&(w as u16).to_be_bytes());
                    payload.extend_from_slice(&(h as u16).to_be_bytes());
                    payload.extend_from_slice(&(jpeg.len() as u32).to_be_bytes());
                    payload.extend_from_slice(jpeg);
                }
                let payload_len = payload.len() as u64;
                match route_frame(&commands, &webrtc, payload) {
                    Ok(()) => {
                        st_sent += 1;
                        st_bytes += payload_len;
                        // Só confirma os hashes com o frame aceito e
                        // completo; senão a próxima captura reenvia.
                        if dirty.len() == dirty_coords.len() {
                            previous_hashes.clone_from(&hashes);
                        }
                        if keyframe {
                            last_keyframe = std::time::Instant::now();
                            force_keyframe.store(false, Relaxed);
                            // Keyframe enviado (qualidade cheia) recompõe
                            // a imagem; se o frame cair por backpressure,
                            // o refresh segue pendente pra próxima volta.
                            refresh_pending = false;
                        }
                    }
                    Err(true) => break,
                    Err(false) => st_dropped += 1,
                }
            }
        }

        // Telemetria do encoder por segundo: alimentados,
        // entregues, descartados sem crédito, ms de conversão /
        // espera / transform, bitrate real vs alvo e QP médio.
        // É o log que separa as causas quando a imagem borra ou o
        // FPS cai (antes tudo era um `hw-enc` agregado de 5 s).
        if video_stats_since.elapsed() >= std::time::Duration::from_secs(1) {
            let secs = video_stats_since.elapsed().as_secs_f64();
            if let Some(encoder) = hw_encoder.as_ref() {
                let stats = encoder.stats();
                let fed = stats.fed - prev_encoder_stats.fed;
                let delivered = stats.delivered - prev_encoder_stats.delivered;
                let dropped = stats.dropped_no_credit - prev_encoder_stats.dropped_no_credit;
                let dropped_lag =
                    stats.dropped_encoder_lag - prev_encoder_stats.dropped_encoder_lag;
                if fed > 0
                    || delivered > 0
                    || dropped > 0
                    || dropped_lag > 0
                    || st_video_skipped_static > 0
                {
                    let conv_ms = stats.conversion_ms - prev_encoder_stats.conversion_ms;
                    let wait_ms = stats.wait_ms - prev_encoder_stats.wait_ms;
                    let process_ms = stats.process_ms - prev_encoder_stats.process_ms;
                    let bytes = stats.bytes - prev_encoder_stats.bytes;
                    let qp_frames = stats.qp_frames - prev_encoder_stats.qp_frames;
                    let qp = if qp_frames > 0 {
                        format!(
                            "{:.1}",
                            (stats.qp_sum - prev_encoder_stats.qp_sum) as f64 / qp_frames as f64
                        )
                    } else {
                        "n/d".to_string()
                    };
                    let gpu_conv = stats.gpu_conversions - prev_encoder_stats.gpu_conversions;
                    let cpu_conv = stats.cpu_conversions - prev_encoder_stats.cpu_conversions;
                    let conv_label = if gpu_conv > 0 && cpu_conv == 0 {
                        "conversão GPU"
                    } else if cpu_conv > 0 && gpu_conv == 0 {
                        "conversão CPU"
                    } else {
                        "conversão GPU+CPU"
                    };
                    log_line(&format!(
                        "[video] capturas {:.0}/s alimentados {:.0}/s entregues {:.0}/s descartados-sem-crédito {} descartados-atraso-encoder {} pulados-estática {} | {conv_label} {:.1} ms/frame espera {:.1} ms transform {:.1} ms/frame | {:.2} Mbps (alvo {:.1}) | QP médio {}",
                        st_video_captures as f64 / secs,
                        fed as f64 / secs,
                        delivered as f64 / secs,
                        dropped,
                        dropped_lag,
                        st_video_skipped_static,
                        if fed > 0 { conv_ms / fed as f64 } else { 0.0 },
                        wait_ms,
                        if fed + delivered > 0 {
                            process_ms / (fed + delivered) as f64
                        } else {
                            0.0
                        },
                        bytes as f64 * 8.0 / secs / 1_000_000.0,
                        video_bitrate as f64 / 1_000_000.0,
                        qp,
                    ));
                }
                prev_encoder_stats = stats;
            }
            st_video_skipped_static = 0;
            st_video_captures = 0;
            video_stats_since = std::time::Instant::now();
        }

        if stats_since.elapsed() >= std::time::Duration::from_secs(5) {
            let secs = stats_since.elapsed().as_secs_f64();
            let per_capture = |total: f64| {
                if st_captures > 0 {
                    (total / st_captures as f64).round() as i64
                } else {
                    0
                }
            };
            // Caminho vigente da tela nesta janela: H.264 pela
            // track (hardware ou software, conforme a tentativa que
            // entregou), ou tiles JPEG.
            let caminho = if st_video_sent > 0 {
                if st_last_hardware {
                    "H.264 hw"
                } else {
                    "H.264 sw"
                }
            } else {
                "tiles"
            };
            let hw_part = if st_hw_frames > 0 {
                format!(
                    " | {}-enc {:.0} ms/frame | {} {:.0} KB/s",
                    if st_last_hardware { "hw" } else { "sw" },
                    st_hw_ms / st_hw_frames as f64,
                    if st_last_hardware { "hw" } else { "sw" },
                    st_hw_bytes as f64 / secs / 1024.0
                )
            } else if encoder_attempted {
                // Encoder sondado sem hw-enc: o motivo aparece na
                // própria linha, não só num log que pode passar batido.
                format!(
                    " | hw-enc: {}",
                    hw_reason.as_deref().unwrap_or(if dxgi_enabled && webrtc.is_some() {
                        "aguardando track de vídeo conectar"
                    } else {
                        "sem frame com mudança ainda"
                    })
                )
            } else {
                String::new()
            };
            let via_label = if via == "DXGI" {
                "DXGI".to_string()
            } else if dxgi_enabled {
                format!("{via} (dxgi: {dxgi_reason})")
            } else {
                format!("{via} (dxgi opt-out)")
            };
            // Voltas sem cópia CPU nem diff (track H.264 entregando):
            // é a prova no log de que bruta/diff caíram por desenho,
            // não por tela parada.
            let cpu_skip_part = if st_cpu_skipped > 0 {
                format!(" | sem cópia CPU {:.0}/s", st_cpu_skipped as f64 / secs)
            } else {
                String::new()
            };
            let line = format!(
                "[fps] captura {:.1}/s ({} ms = bruta {} + resize {} + diff {}) via {} | caminho {} | alvo {}/s | enviados {:.1}/s + heartbeat {:.1}/s | encode {} ms | tiles/frame {:.1} | {} KB/s | descartados {} | largura {}{cpu_skip_part}{hw_part}",
                st_captures as f64 / secs,
                per_capture(st_capture_ms),
                per_capture(st_raw_ms),
                per_capture(st_resize_ms),
                per_capture(st_diff_ms),
                via_label,
                caminho,
                if via == "DXGI" { 30 } else { 20 },
                st_sent as f64 / secs,
                st_heartbeats as f64 / secs,
                if st_sent > 0 { (st_encode_ms / st_sent as f64).round() as i64 } else { 0 },
                if st_sent > 0 { st_dirty as f64 / st_sent as f64 } else { 0.0 },
                (st_bytes as f64 / secs / 1024.0).round() as i64,
                st_dropped,
                st_width,
            );
            eprintln!("{line}");
            if let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(&log_path) {
                let _ = writeln!(file, "{line}");
            }
            stats_since = std::time::Instant::now();
            st_captures = 0;
            st_sent = 0;
            st_heartbeats = 0;
            st_dropped = 0;
            st_capture_ms = 0.0;
            st_raw_ms = 0.0;
            st_resize_ms = 0.0;
            st_diff_ms = 0.0;
            st_encode_ms = 0.0;
            st_dirty = 0;
            st_bytes = 0;
            st_hw_ms = 0.0;
            st_hw_frames = 0;
            st_hw_bytes = 0;
            st_video_sent = 0;
            st_cpu_skipped = 0;
        }

        // Bench puro (ORBITA_DXGI=0 + ORBITA_DXGI_ENCODE=1): o
        // mesmo encoder direto, medindo e descartando em frame com
        // mudança; tiles JPEG entregues. Com o caminho nativo
        // ligado quem encoda é o branch de vídeo acima (ou ninguém,
        // até a track conectar — sem custo extra escondido).
        if encode_enabled && !dxgi_enabled && !dirty_coords.is_empty() {
            if let Some(encoder) = hw_encoder.as_mut() {
                encoder.submit(raw_frame.clone(), width, frame_bgra, None, false);
                for line in encoder.take_diagnostics() {
                    log_line(&line);
                }
                for result in encoder.drain_results() {
                    match result {
                        Ok(outcome) => {
                            for encoded in outcome.frames {
                                st_last_hardware = encoded.hardware;
                                st_hw_ms += encoded.ms;
                                st_hw_frames += 1;
                                st_hw_bytes += encoded.data.len() as u64;
                            }
                        }
                        Err(e) => {
                            log_line(&format!(
                                "[dxgi] bench de encode falhou em todas as tentativas ({e}); desligando o bench"
                            ));
                            hw_reason = Some(format!("falhou: {e}"));
                            hw_encoder = None;
                            break;
                        }
                    }
                }
            }
        }

        // Pacing simples e comprovado: completa o período com
        // sleep; frame pesado não espera nada (sem deadline, sem
        // giro, sem espera extra em voltas alternadas — nada do
        // pacing por deadline revertido em 2026-12-22).
        // Medido no notebook (2026-12-27): captura DXGI bruta
        // 2–17 ms contra 35–61 ms do GDI, mas o teto de 50 ms
        // segurava tudo em 14–19/s. Com DXGI ativo o alvo sobe
        // pra 30/s (33 ms) — um variável por vez, não 60 de uma
        // vez; em vídeo o encode JPEG (23–35 ms) vira o teto e é
        // esse o sinal pra track H.264. GDI/xcap seguem em 20/s.
        let elapsed = started.elapsed();
        let target = if via == "DXGI" {
            std::time::Duration::from_millis(33) // até ~30 FPS
        } else {
            std::time::Duration::from_millis(50) // até ~20 FPS
        };
        if elapsed < target {
            std::thread::sleep(target - elapsed);
        }
    }
}

#[cfg(not(windows))]
fn capture_loop(
    _commands: mpsc::Sender<AgentCommand>,
    _stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    _force_keyframe: std::sync::Arc<std::sync::atomic::AtomicBool>,
    _quality: QualityPreset,
    _webrtc: Option<std::sync::Arc<webrtc::WebRtcSession>>,
) {
}

/// Injeção de input no Windows via enigo (mouse/teclado).
#[cfg(windows)]
fn inject_input(message: ServerMessage) {
    use enigo::{Coordinate, Direction, Enigo, Keyboard, Mouse, Settings};

    let Ok(mut enigo) = Enigo::new(&Settings::default()) else {
        return;
    };
    match message {
        ServerMessage::MouseMove { x, y } => {
            let _ = enigo.move_mouse(x, y, Coordinate::Abs);
        }
        ServerMessage::MouseButtonDown { button, x, y } => {
            // Toque no celular não manda MOUSE_MOVE antes: posiciona
            // o mouse no ponto do clique antes de pressionar.
            if let (Some(x), Some(y)) = (x, y) {
                let _ = enigo.move_mouse(x, y, Coordinate::Abs);
            }
            let _ = enigo.button(mouse_button(&button), Direction::Press);
        }
        ServerMessage::MouseButtonUp { button, x, y } => {
            if let (Some(x), Some(y)) = (x, y) {
                let _ = enigo.move_mouse(x, y, Coordinate::Abs);
            }
            let _ = enigo.button(mouse_button(&button), Direction::Release);
        }
        ServerMessage::MouseWheel { delta, x, y } => {
            if let (Some(x), Some(y)) = (x, y) {
                let _ = enigo.move_mouse(x, y, Coordinate::Abs);
            }
            let _ = enigo.scroll(delta, enigo::Axis::Vertical);
        }
        ServerMessage::KeyDown { code } => {
            if let Some(key) = key_from_code(&code) {
                let _ = enigo.key(key, Direction::Press);
            }
        }
        ServerMessage::KeyUp { code } => {
            if let Some(key) = key_from_code(&code) {
                let _ = enigo.key(key, Direction::Release);
            }
        }
        ServerMessage::TypeText { text } => {
            let _ = enigo.text(&text);
        }
        _ => {}
    }
}

#[cfg(windows)]
fn mouse_button(name: &str) -> enigo::Button {
    match name {
        "RIGHT" => enigo::Button::Right,
        "MIDDLE" => enigo::Button::Middle,
        _ => enigo::Button::Left,
    }
}

#[cfg(windows)]
fn key_from_code(code: &str) -> Option<enigo::Key> {
    use enigo::Key;
    Some(match code {
        "Enter" => Key::Return,
        "Escape" => Key::Escape,
        "Backspace" => Key::Backspace,
        "Tab" => Key::Tab,
        "Space" => Key::Space,
        "ShiftLeft" | "ShiftRight" => Key::Shift,
        "ControlLeft" | "ControlRight" => Key::Control,
        "AltLeft" | "AltRight" => Key::Alt,
        "MetaLeft" | "MetaRight" => Key::Meta,
        "ArrowUp" => Key::UpArrow,
        "ArrowDown" => Key::DownArrow,
        "ArrowLeft" => Key::LeftArrow,
        "ArrowRight" => Key::RightArrow,
        "Delete" => Key::Delete,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        _ => {
            // KeyA..KeyZ, Digit0..Digit9
            if let Some(letter) = code.strip_prefix("Key") {
                Key::Unicode(letter.chars().next()?.to_ascii_lowercase())
            } else if let Some(digit) = code.strip_prefix("Digit") {
                Key::Unicode(digit.chars().next()?)
            } else {
                return None;
            }
        }
    })
}

#[cfg(not(windows))]
fn inject_input(_message: ServerMessage) {}

// ---------- Transferência de arquivos ----------

fn downloads_dir() -> PathBuf {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join("Downloads").join("RemoteDesktop")
}

fn send_file_command(app: &AppHandle, command: FileCommand) {
    let sender = {
        let Some(state) = app.try_state::<SharedState>() else {
            return;
        };
        let guard = state.lock().unwrap();
        guard.file_commands.clone()
    };
    if let Some(sender) = sender {
        let _ = sender.try_send(command);
    }
}

/// Envio bloqueante pro stream de chunks: com try_send, um canal
/// cheio (rede mais lenta que o ritmo de leitura) descartava chunk
/// em silêncio e corrompia o arquivo. Bloquear é o backpressure.
fn send_file_command_blocking(app: &AppHandle, command: FileCommand) {
    let sender = {
        let Some(state) = app.try_state::<SharedState>() else {
            return;
        };
        let guard = state.lock().unwrap();
        guard.file_commands.clone()
    };
    if let Some(sender) = sender {
        let _ = sender.blocking_send(command);
    }
}

fn webrtc_handle(app: &AppHandle) -> Option<std::sync::Arc<webrtc::WebRtcSession>> {
    let state = app.try_state::<SharedState>()?;
    let guard = state.lock().unwrap();
    guard.webrtc.clone()
}

/// Transporte preferido para um pedido novo de arquivo: canal
/// direto quando aberto, senão o WebSocket dedicado.
fn preferred_file_transport(app: &AppHandle) -> FileTransport {
    match webrtc_handle(app) {
        Some(session) if session.files_open() => FileTransport::WebRtc,
        _ => FileTransport::WebSocket,
    }
}

/// Envia controle de arquivo pelo transporte da transferência. Se o
/// canal direto caiu entre a decisão e o envio, cai pro WebSocket:
/// o outro lado continua ouvindo lá e a transferência não some.
fn send_file_json_via(
    app: &AppHandle,
    transport: FileTransport,
    fields: &[(&str, serde_json::Value)],
) {
    let text = file_message_json(fields);
    if transport == FileTransport::WebRtc {
        if let Some(session) = webrtc_handle(app) {
            if session.send_file_text(text.clone()) {
                return;
            }
        }
    }
    send_file_command(app, FileCommand::Text(text));
}

/// Progresso na barra de sessão (layout 7b/7c): emite o evento e
/// redimensiona a janela do overlay (cresce/encolhe).
fn emit_progress(
    app: &AppHandle,
    file_name: &str,
    incoming: bool,
    bytes: u64,
    total: u64,
    finished: bool,
    success: bool,
    message: Option<&str>,
) {
    let percent = if total == 0 {
        100
    } else {
        ((bytes * 100) / total).min(100)
    };
    let _ = app.emit(
        "file-progress",
        serde_json::json!({
            "file_name": file_name,
            "incoming": incoming,
            "bytes": bytes,
            "total": total,
            "percent": percent,
            "finished": finished,
            "success": success,
            "message": message,
        }),
    );
    // Quem redimensiona é a página do overlay: recolhido (hover
    // fora), o progresso não pode expandir o bloco sozinho.
    if finished {
        // Some depois de 3s e a janela encolhe de volta (layout 7c).
        let app_handle = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            let _ = app_handle.emit("file-progress", serde_json::Value::Null);
        });
    }
}

fn start_file_channel(app: &AppHandle, session_id: &str) {
    let credentials = {
        let Some(state) = app.try_state::<SharedState>() else {
            return;
        };
        let mut guard = state.lock().unwrap();
        if let Some(task) = guard.file_task.take() {
            task.abort();
        }
        guard.file_commands = None;
        guard.credentials.clone()
    };
    let Some(credentials) = credentials else {
        return;
    };
    let (events_tx, mut events_rx) = mpsc::channel::<FileEvent>(64);
    let (commands_tx, commands_rx) = mpsc::channel::<FileCommand>(64);
    {
        let state = app.state::<SharedState>();
        let mut guard = state.lock().unwrap();
        guard.file_commands = Some(commands_tx);
    }
    let app_handle = app.clone();
    let session_id = session_id.to_string();
    let task = tauri::async_runtime::spawn(async move {
        let forward = tauri::async_runtime::spawn(async move {
            while let Some(event) = events_rx.recv().await {
                handle_file_event(&app_handle, event, FileTransport::WebSocket);
            }
        });
        run_file_connection(credentials, session_id, events_tx, commands_rx).await;
        forward.abort();
    });
    let state = app.state::<SharedState>();
    state.lock().unwrap().file_task = Some(task);
}

fn stop_file_channel(app: &AppHandle) {
    let Some(state) = app.try_state::<SharedState>() else {
        return;
    };
    let (pending, incoming, outgoing) = {
        let mut guard = state.lock().unwrap();
        if let Some(task) = guard.file_task.take() {
            task.abort();
        }
        guard.file_commands = None;
        let pending = guard.pending_file.take();
        if let Some(p) = &pending {
            remember_finished_transfer(
                &mut guard,
                &p.transfer_id,
                &p.file_name,
                p.file_size,
                FinishedOutcome::Cancelled,
            );
        }
        let incoming = guard.incoming_file.take();
        if let Some(t) = &incoming {
            remember_finished_transfer(
                &mut guard,
                &t.transfer_id,
                &t.writer.file_name.clone(),
                t.writer.expected_size,
                FinishedOutcome::Cancelled,
            );
        }
        (pending, incoming, guard.outgoing_file.take())
    };
    drop(pending);
    if let Some(incoming) = incoming {
        incoming.writer.cleanup_failed();
    }
    if let Some(outgoing) = outgoing {
        outgoing
            .cancelled
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

fn reject_file(app: &AppHandle, transfer_id: &str, reason: &str, transport: FileTransport) {
    send_file_json_via(
        app,
        transport,
        &[
            ("type", serde_json::json!("FILE_TRANSFER_REJECT")),
            ("transferId", serde_json::json!(transfer_id)),
            ("reason", serde_json::json!(reason)),
        ],
    );
}

fn handle_file_event(app: &AppHandle, event: FileEvent, transport: FileTransport) {
    match event {
        FileEvent::Message(FileMessage::ChannelReady) => {
            eprintln!("[agent] canal de arquivos pronto");
        }
        FileEvent::Message(FileMessage::Request {
            transfer_id,
            file_name,
            file_size,
            sha256,
            chunk_offset,
        }) => {
            // Idempotência: o client mantém o mesmo transferId no
            // envio pendente (memória + IndexedDB). Se a conexão
            // recarregar depois do pedido — seletor aberto por
            // muito tempo no celular — o pedido repetido NÃO abre
            // consentimento de novo nem baixa de novo: ele só
            // atualiza o transporte e recebe o estado atual.
            enum RequestAction {
                Consent(u64),
                DuplicatePending,
                Resume { received: u64 },
                Finished(FinishedFileTransfer),
                RejectBusy,
                RejectInvalid,
                RejectConflict,
            }
            let action = {
                let state = app.state::<SharedState>();
                let mut guard = state.lock().unwrap();
                if let Some(pending) = guard.pending_file.as_mut() {
                    if pending.transfer_id == transfer_id {
                        if pending.file_name != file_name || pending.file_size != file_size {
                            RequestAction::RejectConflict
                        } else {
                            pending.transport = transport;
                            pending.chunk_offset = chunk_offset;
                            RequestAction::DuplicatePending
                        }
                    } else if !is_valid_file_name(&file_name) || file_size == 0 {
                        RequestAction::RejectInvalid
                    } else {
                        RequestAction::RejectBusy
                    }
                } else if let Some(incoming) = guard.incoming_file.as_mut() {
                    if incoming.transfer_id == transfer_id {
                        if incoming.writer.file_name != file_name
                            || incoming.writer.expected_size != file_size
                        {
                            RequestAction::RejectConflict
                        } else {
                            incoming.transport = transport;
                            incoming.chunk_offset = chunk_offset;
                            RequestAction::Resume {
                                received: incoming.writer.received(),
                            }
                        }
                    } else if !is_valid_file_name(&file_name) || file_size == 0 {
                        RequestAction::RejectInvalid
                    } else {
                        RequestAction::RejectBusy
                    }
                } else if let Some(record) = finished_transfer(&guard, &transfer_id) {
                    if record.file_name != file_name || record.file_size != file_size {
                        RequestAction::RejectConflict
                    } else {
                        RequestAction::Finished(record)
                    }
                } else if !is_valid_file_name(&file_name) || file_size == 0 {
                    remember_finished_transfer(
                        &mut guard,
                        &transfer_id,
                        &file_name,
                        file_size,
                        FinishedOutcome::Rejected("Invalid file metadata".to_string()),
                    );
                    RequestAction::RejectInvalid
                } else {
                    guard.pending_file = Some(PendingFile {
                        transfer_id: transfer_id.clone(),
                        file_name,
                        file_size,
                        sha256,
                        transport,
                        chunk_offset,
                    });
                    RequestAction::Consent(guard.settings.consent_timeout_seconds)
                }
            };
            match action {
                RequestAction::DuplicatePending => {
                    eprintln!(
                        "[agent] pedido de arquivo repetido ({transfer_id}): consentimento já aberto, sem duplicar"
                    );
                    // Só reabre se a janela sumiu (ex.: fechada à
                    // força); com ela aberta, nada aparece de novo.
                    if app.get_webview_window("file-consent").is_none() {
                        open_window(app, "file-consent");
                        let _ = app.emit("file-consent-request", ());
                    }
                }
                RequestAction::Resume { received } => {
                    eprintln!(
                        "[agent] retomando download {transfer_id} de {received} bytes, sem novo consentimento"
                    );
                    send_file_json_via(
                        app,
                        transport,
                        &[
                            ("type", serde_json::json!("FILE_TRANSFER_ACCEPT")),
                            ("transferId", serde_json::json!(transfer_id)),
                            ("receivedBytes", serde_json::json!(received)),
                            ("chunkOffset", serde_json::json!(chunk_offset)),
                        ],
                    );
                }
                RequestAction::Finished(record) => {
                    eprintln!(
                        "[agent] pedido repetido de transferência encerrada ({transfer_id}): reenviando desfecho"
                    );
                    send_finished_outcome(app, &record, transport);
                }
                RequestAction::RejectBusy => {
                    reject_file(
                        app,
                        &transfer_id,
                        "Outra transferência em andamento",
                        transport,
                    );
                }
                RequestAction::RejectInvalid => {
                    reject_file(app, &transfer_id, "Invalid file metadata", transport);
                }
                RequestAction::RejectConflict => {
                    reject_file(app, &transfer_id, "Transferência conflitante", transport);
                }
                RequestAction::Consent(timeout) => {
                    open_window(app, "file-consent");
                    let _ = app.emit("file-consent-request", ());
                    // Recusa automática silenciosa (sem contagem na tela).
                    let app_handle = app.clone();
                    tauri::async_runtime::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_secs(timeout)).await;
                        let expired = {
                            let Some(state) = app_handle.try_state::<SharedState>() else {
                                return;
                            };
                            let mut guard = state.lock().unwrap();
                            match guard.pending_file.take() {
                                Some(p) if p.transfer_id == transfer_id => {
                                    remember_finished_transfer(
                                        &mut guard,
                                        &p.transfer_id,
                                        &p.file_name,
                                        p.file_size,
                                        FinishedOutcome::Rejected("Tempo esgotado".to_string()),
                                    );
                                    Some(p.transport)
                                }
                                other => {
                                    guard.pending_file = other;
                                    None
                                }
                            }
                        };
                        if let Some(expired_transport) = expired {
                            close_window(&app_handle, "file-consent");
                            reject_file(
                                &app_handle,
                                &transfer_id,
                                "Tempo esgotado",
                                expired_transport,
                            );
                        }
                    });
                }
            }
        }
        FileEvent::Message(FileMessage::Accept {
            transfer_id,
            received_bytes,
            chunk_offset,
        }) => {
            let outgoing = {
                let state = app.state::<SharedState>();
                let mut guard = state.lock().unwrap();
                match guard.outgoing_file.as_mut() {
                    Some(o) if o.transfer_id == transfer_id && !o.streaming => {
                        o.streaming = true;
                        o.transport = transport;
                        o.chunk_offset = chunk_offset;
                        o.cancelled
                            .store(false, std::sync::atomic::Ordering::Relaxed);
                        Some((
                            o.path.clone(),
                            o.file_name.clone(),
                            o.file_size,
                            o.cancelled.clone(),
                            o.transport,
                            o.chunk_offset,
                        ))
                    }
                    Some(o) if o.transfer_id == transfer_id => {
                        eprintln!("[agent] aceite repetido ({transfer_id}) ignorado: já enviando");
                        None
                    }
                    _ => None,
                }
            };
            if let Some((path, file_name, file_size, cancelled, outgoing_transport, use_offset)) =
                outgoing
            {
                let app_handle = app.clone();
                std::thread::spawn(move || {
                    stream_outgoing_file(
                        &app_handle,
                        &transfer_id,
                        &path,
                        &file_name,
                        file_size,
                        &cancelled,
                        outgoing_transport,
                        received_bytes.min(file_size),
                        use_offset,
                    );
                });
            }
        }
        FileEvent::Message(FileMessage::Reject { transfer_id, .. }) => {
            let outgoing = {
                let state = app.state::<SharedState>();
                let mut guard = state.lock().unwrap();
                match guard.outgoing_file.take() {
                    Some(outgoing) if outgoing.transfer_id == transfer_id => Some(outgoing),
                    other => {
                        guard.outgoing_file = other;
                        None
                    }
                }
            };
            if let Some(outgoing) = outgoing {
                emit_progress(
                    app,
                    &outgoing.file_name,
                    false,
                    0,
                    outgoing.file_size,
                    true,
                    false,
                    Some("Envio recusado"),
                );
            }
        }
        FileEvent::Message(FileMessage::Cancel { transfer_id }) => {
            // Cancelamento repetido de transferência já encerrada
            // recebe o desfecho (ex.: arquivo já salvo), sem efeito
            // colateral.
            let finished = {
                let state = app.state::<SharedState>();
                let guard = state.lock().unwrap();
                finished_transfer(&guard, &transfer_id)
            };
            if let Some(record) = finished {
                send_finished_outcome(app, &record, transport);
            } else {
                cancel_transfer_local(app, &transfer_id, false);
            }
        }
        FileEvent::Message(FileMessage::Complete {
            transfer_id,
            sha256,
        }) => {
            finish_incoming_file(app, &transfer_id, &sha256, transport);
        }
        FileEvent::Message(FileMessage::Error { message }) => {
            eprintln!("[agent] erro no canal de arquivos: {message}");
        }
        FileEvent::Message(FileMessage::Unknown) => {}
        FileEvent::Binary(frame) => {
            handle_incoming_chunk(app, &frame);
        }
        FileEvent::Closed => {
            eprintln!("[agent] canal de arquivos fechado");
            // Download parcial fica retido para retomada com o
            // mesmo transferId; expira se ninguém voltar.
            let snapshot = {
                let state = app.state::<SharedState>();
                let guard = state.lock().unwrap();
                guard
                    .incoming_file
                    .as_ref()
                    .map(|t| (t.transfer_id.clone(), t.writer.received()))
            };
            if let Some((transfer_id, received)) = snapshot {
                schedule_retained_transfer_expiry(app, transfer_id, Some(received));
            }
        }
    }
}

fn handle_incoming_chunk(app: &AppHandle, frame: &[u8]) {
    // O formato depende do que foi negociado no REQUEST: com
    // chunkOffset, o frame traz a posição dos dados e chunk
    // repetido após reconexão é ignorado; sem, formato antigo.
    let chunk_offset = {
        let state = app.state::<SharedState>();
        let guard = state.lock().unwrap();
        guard
            .incoming_file
            .as_ref()
            .map(|t| t.chunk_offset)
            .unwrap_or(false)
    };
    let (transfer_id, offset, data): (String, Option<u64>, &[u8]) = if chunk_offset {
        let Some((id_bytes, offset, data)) = split_chunk_frame_with_offset(frame) else {
            return;
        };
        (uuid_string(&id_bytes), Some(offset), data)
    } else {
        let Some((id_bytes, data)) = split_chunk_frame(frame) else {
            return;
        };
        (uuid_string(&id_bytes), None, data)
    };
    enum ChunkOutcome {
        Progress(String, u64, u64),
        Duplicate,
        Gap {
            received: u64,
            transport: FileTransport,
        },
        Failed(String, u64, FileTransport, String),
        Ignored,
    }
    let outcome = {
        let state = app.state::<SharedState>();
        let mut guard = state.lock().unwrap();
        let Some(incoming) = guard.incoming_file.as_mut() else {
            return;
        };
        if incoming.transfer_id != transfer_id {
            return;
        }
        let result = match offset {
            Some(offset) => incoming.writer.write_chunk_at(offset, data),
            None => incoming.writer.write_chunk(data).map(|_| true),
        };
        match result {
            Ok(true) => ChunkOutcome::Progress(
                incoming.writer.file_name.clone(),
                incoming.writer.received(),
                incoming.writer.expected_size,
            ),
            Ok(false) => ChunkOutcome::Duplicate,
            Err(error) if error.to_string().contains("lacuna") => {
                let received = incoming.writer.received();
                let transport = incoming.transport;
                let due = incoming
                    .last_gap_resume_at
                    .map(|at| at.elapsed() >= std::time::Duration::from_secs(1))
                    .unwrap_or(true);
                if due {
                    incoming.last_gap_resume_at = Some(std::time::Instant::now());
                    ChunkOutcome::Gap {
                        received,
                        transport,
                    }
                } else {
                    ChunkOutcome::Ignored
                }
            }
            Err(error) => {
                let incoming = guard.incoming_file.take().unwrap();
                let file_name = incoming.writer.file_name.clone();
                let total = incoming.writer.expected_size;
                let transport = incoming.transport;
                remember_finished_transfer(
                    &mut guard,
                    &transfer_id,
                    &file_name,
                    total,
                    FinishedOutcome::Cancelled,
                );
                incoming.writer.cleanup_failed();
                ChunkOutcome::Failed(file_name, total, transport, error.to_string())
            }
        }
    };
    match outcome {
        ChunkOutcome::Progress(file_name, received, total) => {
            let should_emit = {
                let state = app.state::<SharedState>();
                let mut guard = state.lock().unwrap();
                let due = guard
                    .last_file_progress_emit
                    .map(|at| at.elapsed() >= std::time::Duration::from_millis(200))
                    .unwrap_or(true);
                if due || received >= total {
                    guard.last_file_progress_emit = Some(std::time::Instant::now());
                    true
                } else {
                    false
                }
            };
            if should_emit {
                emit_progress(app, &file_name, true, received, total, false, false, None);
            }
        }
        ChunkOutcome::Duplicate => {
            // Chunk repetido da retomada: já está no arquivo.
        }
        ChunkOutcome::Gap {
            received,
            transport,
        } => {
            eprintln!(
                "[agent] lacuna no download {transfer_id}: pedindo retomada de {received} bytes"
            );
            send_file_json_via(
                app,
                transport,
                &[
                    ("type", serde_json::json!("FILE_TRANSFER_ACCEPT")),
                    ("transferId", serde_json::json!(transfer_id)),
                    ("receivedBytes", serde_json::json!(received)),
                    ("chunkOffset", serde_json::json!(true)),
                ],
            );
        }
        ChunkOutcome::Failed(file_name, total, transport, error) => {
            emit_progress(
                app,
                &file_name,
                true,
                0,
                total,
                true,
                false,
                Some("Erro ao gravar o arquivo"),
            );
            eprintln!("[agent] erro gravando chunk: {error}");
            send_file_json_via(
                app,
                transport,
                &[
                    ("type", serde_json::json!("FILE_TRANSFER_CANCEL")),
                    ("transferId", serde_json::json!(transfer_id)),
                ],
            );
        }
        ChunkOutcome::Ignored => {}
    }
}

fn finish_incoming_file(
    app: &AppHandle,
    transfer_id: &str,
    final_sha256: &str,
    transport: FileTransport,
) {
    // Verificação e registro do desfecho sob o mesmo lock: pedido
    // repetido durante a verificação espera e encontra o
    // desfecho registrado, nunca um estado vazio que abriria
    // consentimento de novo.
    enum FinishOutcome {
        Done {
            file_name: String,
            total: u64,
            transport: FileTransport,
            result: Result<std::path::PathBuf, String>,
        },
        AlreadyFinished(FinishedFileTransfer),
        Unknown,
    }
    let outcome = {
        let state = app.state::<SharedState>();
        let mut guard = state.lock().unwrap();
        match guard.incoming_file.take() {
            Some(t) if t.transfer_id == transfer_id => {
                let file_name = t.writer.file_name.clone();
                let total = t.writer.expected_size;
                let transport = t.transport;
                let result = t.writer.finish_and_verify_with(final_sha256);
                remember_finished_transfer(
                    &mut guard,
                    transfer_id,
                    &file_name,
                    total,
                    match &result {
                        Ok(_) => FinishedOutcome::Received,
                        Err(reason) => FinishedOutcome::Failed(reason.clone()),
                    },
                );
                FinishOutcome::Done {
                    file_name,
                    total,
                    transport,
                    result,
                }
            }
            other => {
                guard.incoming_file = other;
                match finished_transfer(&guard, transfer_id) {
                    Some(record) => FinishOutcome::AlreadyFinished(record),
                    None => FinishOutcome::Unknown,
                }
            }
        }
    };
    let (file_name, total, transport, result) = match outcome {
        FinishOutcome::Done {
            file_name,
            total,
            transport,
            result,
        } => (file_name, total, transport, result),
        FinishOutcome::AlreadyFinished(record) => {
            // COMPLETE repetido (confirmação perdida na
            // reconexão): reenvia o desfecho, sem baixar de novo.
            send_finished_outcome(app, &record, transport);
            return;
        }
        FinishOutcome::Unknown => return,
    };
    let session_id = {
        let state = app.state::<SharedState>();
        let guard = state.lock().unwrap();
        guard.active_session.clone().unwrap_or_default()
    };
    match result {
        Ok(saved) => {
            eprintln!("[agent] arquivo salvo: {}", saved.display());
            emit_progress(app, &file_name, true, total, total, true, true, None);
            send_file_json_via(
                app,
                transport,
                &[
                    ("type", serde_json::json!("FILE_TRANSFER_RECEIVED")),
                    ("remoteSessionId", serde_json::json!(session_id)),
                    ("transferId", serde_json::json!(transfer_id)),
                    ("fileName", serde_json::json!(file_name)),
                ],
            );
        }
        Err(reason) => {
            emit_progress(
                app,
                &file_name,
                true,
                0,
                total,
                true,
                false,
                Some("Falha na verificação"),
            );
            send_file_json_via(
                app,
                transport,
                &[
                    ("type", serde_json::json!("FILE_TRANSFER_FAILED")),
                    ("remoteSessionId", serde_json::json!(session_id)),
                    ("transferId", serde_json::json!(transfer_id)),
                    ("reason", serde_json::json!(reason)),
                ],
            );
        }
    }
}

/// Cancela a transferência ativa (nos dois sentidos). `notify_peer`
/// avisa o outro lado quando o cancelamento partiu daqui.
fn cancel_transfer_local(app: &AppHandle, transfer_id: &str, notify_peer: bool) {
    let (pending, incoming, outgoing) = {
        let Some(state) = app.try_state::<SharedState>() else {
            return;
        };
        let mut guard = state.lock().unwrap();
        let pending = match guard.pending_file.take() {
            Some(p) if p.transfer_id == transfer_id => Some(p),
            other => {
                guard.pending_file = other;
                None
            }
        };
        let incoming = match guard.incoming_file.take() {
            Some(t) if t.transfer_id == transfer_id => Some(t),
            other => {
                guard.incoming_file = other;
                None
            }
        };
        let outgoing = match guard.outgoing_file.take() {
            Some(outgoing) if outgoing.transfer_id == transfer_id => Some(outgoing),
            other => {
                guard.outgoing_file = other;
                None
            }
        };
        if let Some(p) = &pending {
            remember_finished_transfer(
                &mut guard,
                &p.transfer_id,
                &p.file_name,
                p.file_size,
                FinishedOutcome::Cancelled,
            );
        }
        if let Some(t) = &incoming {
            remember_finished_transfer(
                &mut guard,
                &t.transfer_id,
                &t.writer.file_name.clone(),
                t.writer.expected_size,
                FinishedOutcome::Cancelled,
            );
        }
        (pending, incoming, outgoing)
    };
    let mut notify_transport = preferred_file_transport(app);
    if let Some(pending) = pending {
        notify_transport = pending.transport;
        close_window(app, "file-consent");
    }
    if let Some(incoming) = incoming {
        notify_transport = incoming.transport;
        let file_name = incoming.writer.file_name.clone();
        let total = incoming.writer.expected_size;
        incoming.writer.cleanup_failed();
        emit_progress(
            app,
            &file_name,
            true,
            0,
            total,
            true,
            false,
            Some("Transferência cancelada"),
        );
    }
    if let Some(outgoing) = outgoing {
        notify_transport = outgoing.transport;
        outgoing
            .cancelled
            .store(true, std::sync::atomic::Ordering::Relaxed);
        emit_progress(
            app,
            &outgoing.file_name,
            false,
            0,
            outgoing.file_size,
            true,
            false,
            Some("Transferência cancelada"),
        );
    }
    if notify_peer {
        send_file_json_via(
            app,
            notify_transport,
            &[
                ("type", serde_json::json!("FILE_TRANSFER_CANCEL")),
                ("transferId", serde_json::json!(transfer_id)),
            ],
        );
    }
}

/// Canal direto de arquivos caiu (peer falhou/fechou ou foi
/// substituído): limpa só o que estava nele. O client mantém o
/// arquivo pendente e reenvia pelo WebSocket (ou pelo canal direto
/// quando ele voltar), sem esbarrar em transferência fantasma.
/// Canal direto de arquivos caiu (peer falhou/fechou ou foi
/// substituído): a transferência NÃO é apagada. Consentimento
/// aberto continua aberto e o download parcial continua no disco:
/// quando o client voltar (reconexão/reload dentro da graça) com
/// o mesmo transferId, ele retoma sem novo consentimento e sem
/// baixar de novo. Só expira se ninguém retomar em 180s — aí vira
/// cancelada registrada e o pedido repetido recebe o desfecho.
fn handle_webrtc_files_closed(app: &AppHandle) {
    let (pending_id, incoming_snapshot, outgoing_id) = {
        let Some(state) = app.try_state::<SharedState>() else {
            return;
        };
        let mut guard = state.lock().unwrap();
        let pending_id = guard
            .pending_file
            .as_ref()
            .filter(|p| p.transport == FileTransport::WebRtc)
            .map(|p| p.transfer_id.clone());
        let incoming_snapshot = guard
            .incoming_file
            .as_ref()
            .filter(|t| t.transport == FileTransport::WebRtc)
            .map(|t| (t.transfer_id.clone(), t.writer.received()));
        let outgoing_id = match guard.outgoing_file.as_mut() {
            Some(o) if o.transport == FileTransport::WebRtc => {
                // Para o stream atual; o registro fica para a
                // retomada pelo aceite repetido com receivedBytes.
                o.cancelled
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                Some(o.transfer_id.clone())
            }
            _ => None,
        };
        (pending_id, incoming_snapshot, outgoing_id)
    };
    if pending_id.is_some() || incoming_snapshot.is_some() {
        eprintln!(
            "[agent] canal direto de arquivos caiu; transferência mantida para retomada sem novo consentimento"
        );
    }
    if let Some((transfer_id, received)) = incoming_snapshot {
        schedule_retained_transfer_expiry(app, transfer_id, Some(received));
    }
    if let Some(transfer_id) = outgoing_id {
        schedule_retained_transfer_expiry(app, transfer_id, None);
    }
}

/// Expira transferência retida após queda do canal direto se
/// ninguém retomar: sem isso, download abandonado bloquearia
/// transferências novas para sempre.
fn schedule_retained_transfer_expiry(
    app: &AppHandle,
    transfer_id: String,
    received_snapshot: Option<u64>,
) {
    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(180)).await;
        let Some(state) = app_handle.try_state::<SharedState>() else {
            return;
        };
        let (incoming, outgoing) = {
            let mut guard = state.lock().unwrap();
            let webrtc_files_open = guard
                .webrtc
                .as_ref()
                .map(|session| session.files_open())
                .unwrap_or(false);
            // Retomado pelo canal direto e ele continua aberto:
            // não expira. Nos outros casos, só expira se nada
            // chegou desde a queda (snapshot igual).
            if webrtc_files_open
                && guard
                    .incoming_file
                    .as_ref()
                    .map(|t| t.transport == FileTransport::WebRtc)
                    .unwrap_or(false)
            {
                return;
            }
            let incoming = match guard.incoming_file.take() {
                Some(t)
                    if t.transfer_id == transfer_id
                        && received_snapshot == Some(t.writer.received()) =>
                {
                    remember_finished_transfer(
                        &mut guard,
                        &t.transfer_id,
                        &t.writer.file_name.clone(),
                        t.writer.expected_size,
                        FinishedOutcome::Cancelled,
                    );
                    Some(t)
                }
                other => {
                    guard.incoming_file = other;
                    None
                }
            };
            let outgoing = match guard.outgoing_file.take() {
                Some(o) if o.transfer_id == transfer_id && !o.streaming => Some(o),
                other => {
                    guard.outgoing_file = other;
                    None
                }
            };
            (incoming, outgoing)
        };
        if let Some(incoming) = incoming {
            eprintln!("[agent] download retido expirou sem retomada: {transfer_id}");
            let file_name = incoming.writer.file_name.clone();
            let total = incoming.writer.expected_size;
            incoming.writer.cleanup_failed();
            emit_progress(
                &app_handle,
                &file_name,
                true,
                0,
                total,
                true,
                false,
                Some("Conexão interrompida"),
            );
        }
        if let Some(outgoing) = outgoing {
            outgoing
                .cancelled
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });
}

fn stream_outgoing_file(
    app: &AppHandle,
    transfer_id: &str,
    path: &std::path::Path,
    file_name: &str,
    file_size: u64,
    cancelled: &std::sync::atomic::AtomicBool,
    transport: FileTransport,
    resume_offset: u64,
    chunk_offset: bool,
) {
    use std::io::Read;
    let id_bytes = parse_uuid_bytes(transfer_id).unwrap_or([0u8; 16]);
    let mut sent: u64 = 0;
    let mut hasher = FileHasher::new();
    let result = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::open(path)?;
        let mut buffer = vec![0u8; CHUNK_SIZE_BYTES];
        loop {
            if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
                return Ok(());
            }
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
            // Retomada: o hash cobre o arquivo inteiro, mas só o
            // que falta é enviado (offset negociado no aceite).
            let chunk_start = sent;
            let chunk_end = sent + read as u64;
            if chunk_end > resume_offset {
                let skip = resume_offset.saturating_sub(chunk_start) as usize;
                let data = &buffer[skip..read];
                let data_offset = chunk_start + skip as u64;
                if transport == FileTransport::WebRtc {
                    // O teto negociado do SCTP pode ser 64 KB ou menos:
                    // o chunk de 256 KB vai em sub-frames de 64 KB com o
                    // mesmo header, fragmentados em ≤16 KB no envio
                    // (webrtc.rs); o outro lado só concatena os dados,
                    // hash inalterado.
                    let session = webrtc_handle(app).ok_or_else(|| {
                        std::io::Error::new(std::io::ErrorKind::BrokenPipe, "canal direto caiu")
                    })?;
                    let mut sub_offset = data_offset;
                    for sub in data.chunks(64 * 1024) {
                        let frame = if chunk_offset {
                            chunk_frame_with_offset(&id_bytes, sub_offset, sub)
                        } else {
                            chunk_frame(&id_bytes, sub)
                        };
                        if !session.send_file_binary_blocking(frame) {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::BrokenPipe,
                                "canal direto caiu",
                            ));
                        }
                        sub_offset += sub.len() as u64;
                    }
                } else {
                    let frame = if chunk_offset {
                        chunk_frame_with_offset(&id_bytes, data_offset, data)
                    } else {
                        chunk_frame(&id_bytes, data)
                    };
                    send_file_command_blocking(app, FileCommand::Binary(frame));
                }
            }
            sent = chunk_end;
            emit_progress(app, file_name, false, sent, file_size, false, false, None);
            std::thread::sleep(std::time::Duration::from_millis(CHUNK_PACE_MS));
        }
        Ok(())
    })();
    let was_cancelled = cancelled.load(std::sync::atomic::Ordering::Relaxed);
    let channel_dropped = matches!(&result, Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe);
    {
        if let Some(state) = app.try_state::<SharedState>() {
            let mut guard = state.lock().unwrap();
            let retain = was_cancelled || channel_dropped;
            match guard.outgoing_file.as_mut() {
                Some(o) if o.transfer_id == transfer_id && retain => {
                    // Queda do canal: registro fica para a retomada
                    // pelo aceite repetido com receivedBytes.
                    o.streaming = false;
                    o.cancelled
                        .store(false, std::sync::atomic::Ordering::Relaxed);
                }
                Some(o) if o.transfer_id == transfer_id => {
                    guard.outgoing_file = None;
                }
                _ => {}
            }
        }
    }
    if was_cancelled {
        return; // o cancelamento já mostrou o estado final
    }
    match result {
        Ok(()) => {
            send_file_json_via(
                app,
                transport,
                &[
                    ("type", serde_json::json!("FILE_TRANSFER_COMPLETE")),
                    ("transferId", serde_json::json!(transfer_id)),
                    ("sha256", serde_json::json!(hasher.finalize_hex())),
                ],
            );
            emit_progress(app, file_name, false, sent, file_size, true, true, None);
        }
        Err(_error) if channel_dropped => {
            // Sem CANCEL: o client retoma pelo aceite repetido e o
            // envio continua de onde parou, sem duplicar download.
            eprintln!("[agent] envio interrompido pela queda do canal; aguardando retomada");
            emit_progress(
                app,
                file_name,
                false,
                sent,
                file_size,
                false,
                false,
                Some("Conexão interrompida"),
            );
            schedule_retained_transfer_expiry(app, transfer_id.to_string(), None);
        }
        Err(error) => {
            eprintln!("[agent] erro enviando arquivo: {error}");
            emit_progress(
                app,
                file_name,
                false,
                sent,
                file_size,
                true,
                false,
                Some("Erro ao enviar"),
            );
            send_file_json_via(
                app,
                transport,
                &[
                    ("type", serde_json::json!("FILE_TRANSFER_CANCEL")),
                    ("transferId", serde_json::json!(transfer_id)),
                ],
            );
        }
    }
}

fn uuid_string(bytes: &[u8; 16]) -> String {
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

fn parse_uuid_bytes(text: &str) -> Option<[u8; 16]> {
    let hex: String = text.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 {
        return None;
    }
    let mut bytes = [0u8; 16];
    for i in 0..16 {
        bytes[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(bytes)
}

fn random_uuid_bytes() -> [u8; 16] {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&nanos.to_be_bytes());
    let pid = std::process::id().to_be_bytes();
    for i in 0..4 {
        bytes[12 + i] ^= pid[i];
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes
}

#[tauri::command]
async fn file_consent_response(
    accept: bool,
    app: AppHandle,
    state: State<'_, SharedState>,
) -> Result<(), String> {
    // Transição pendente → aceito/recusado atômica sob o lock:
    // pedido repetido durante a resposta encontra o estado novo
    // (incoming ou desfecho registrado), nunca um vazio que
    // abriria consentimento de novo.
    enum ConsentOutcome {
        Accepted(PendingFile),
        Rejected(PendingFile),
        CreateFailed(PendingFile, String),
        None,
    }
    let outcome = {
        let mut guard = state.lock().unwrap();
        match guard.pending_file.take() {
            None => ConsentOutcome::None,
            Some(pending) if !accept => {
                remember_finished_transfer(
                    &mut guard,
                    &pending.transfer_id,
                    &pending.file_name,
                    pending.file_size,
                    FinishedOutcome::Rejected("User declined file transfer".to_string()),
                );
                ConsentOutcome::Rejected(pending)
            }
            Some(pending) => {
                match IncomingFileWriter::new(
                    &pending.transfer_id,
                    &pending.file_name,
                    pending.file_size,
                    &pending.sha256,
                    &downloads_dir(),
                ) {
                    Ok(writer) => {
                        guard.incoming_file = Some(IncomingTransfer {
                            transfer_id: pending.transfer_id.clone(),
                            writer,
                            transport: pending.transport,
                            chunk_offset: pending.chunk_offset,
                            last_gap_resume_at: None,
                        });
                        ConsentOutcome::Accepted(pending)
                    }
                    Err(error) => {
                        remember_finished_transfer(
                            &mut guard,
                            &pending.transfer_id,
                            &pending.file_name,
                            pending.file_size,
                            FinishedOutcome::Rejected("Failed to create local file".to_string()),
                        );
                        ConsentOutcome::CreateFailed(pending, error.to_string())
                    }
                }
            }
        }
    };
    close_window(&app, "file-consent");
    match outcome {
        ConsentOutcome::None => Ok(()),
        ConsentOutcome::Rejected(pending) => {
            reject_file(
                &app,
                &pending.transfer_id,
                "User declined file transfer",
                pending.transport,
            );
            Ok(())
        }
        ConsentOutcome::CreateFailed(pending, error) => {
            eprintln!("[agent] não foi possível preparar o destino: {error}");
            reject_file(
                &app,
                &pending.transfer_id,
                "Failed to create local file",
                pending.transport,
            );
            Ok(())
        }
        ConsentOutcome::Accepted(pending) => {
            send_file_json_via(
                &app,
                pending.transport,
                &[
                    ("type", serde_json::json!("FILE_TRANSFER_ACCEPT")),
                    ("transferId", serde_json::json!(pending.transfer_id)),
                    ("receivedBytes", serde_json::json!(0)),
                    ("chunkOffset", serde_json::json!(pending.chunk_offset)),
                ],
            );
            emit_progress(
                &app,
                &pending.file_name,
                true,
                0,
                pending.file_size,
                false,
                false,
                None,
            );
            Ok(())
        }
    }
}

/// Botão "Enviar arquivo" do overlay: seletor nativo e pedido ao client;
/// os chunks só vão depois do aceite do outro lado.
#[tauri::command]
async fn pick_and_send_file(app: AppHandle, state: State<'_, SharedState>) -> Result<(), String> {
    let (session_id, busy) = {
        let guard = state.lock().unwrap();
        (
            guard.active_session.clone(),
            guard.outgoing_file.is_some() || guard.incoming_file.is_some(),
        )
    };
    let Some(session_id) = session_id else {
        return Ok(());
    };
    if busy {
        return Ok(());
    }
    let Some(path) = rfd::AsyncFileDialog::new().pick_file().await else {
        return Ok(());
    };
    let path = path.path().to_path_buf();
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    if !is_valid_file_name(&file_name) {
        return Ok(());
    }
    // Pedido imediato: só o tamanho via metadata. O SHA-256 é
    // calculado durante o stream e vai no FILE_TRANSFER_COMPLETE
    // (antes o arquivo inteiro era lido pra memória e hashado aqui,
    // atrasando o aceite em arquivos grandes).
    let file_size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
    if file_size == 0 {
        return Ok(());
    }
    let transfer_id = uuid_string(&random_uuid_bytes());
    let transport = preferred_file_transport(&app);
    {
        let mut guard = state.lock().unwrap();
        guard.outgoing_file = Some(OutgoingFile {
            transfer_id: transfer_id.clone(),
            path,
            file_name: file_name.clone(),
            file_size,
            cancelled: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            transport,
            chunk_offset: false,
            streaming: false,
        });
    }
    send_file_json_via(
        &app,
        transport,
        &[
            ("type", serde_json::json!("FILE_TRANSFER_REQUEST")),
            ("remoteSessionId", serde_json::json!(session_id)),
            ("transferId", serde_json::json!(transfer_id)),
            ("fileName", serde_json::json!(file_name)),
            ("fileSize", serde_json::json!(file_size)),
            ("sha256", serde_json::json!("")),
            ("chunkOffset", serde_json::json!(true)),
        ],
    );
    emit_progress(&app, &file_name, false, 0, file_size, false, false, None);
    Ok(())
}

#[tauri::command]
async fn cancel_transfer(app: AppHandle, state: State<'_, SharedState>) -> Result<(), String> {
    let transfer_id = {
        let guard = state.lock().unwrap();
        guard
            .incoming_file
            .as_ref()
            .map(|t| t.transfer_id.clone())
            .or_else(|| guard.outgoing_file.as_ref().map(|o| o.transfer_id.clone()))
    };
    if let Some(transfer_id) = transfer_id {
        cancel_transfer_local(&app, &transfer_id, true);
    }
    Ok(())
}

// ---- Bandeja + iniciar com o sistema (issue #18) ----

/// Itens do menu da bandeja que mudam de texto conforme o estado.
struct TrayHandles {
    status: MenuItem<tauri::Wry>,
    pause: MenuItem<tauri::Wry>,
}

type SharedTray = Mutex<Option<TrayHandles>>;

/// Liga/desliga o início automático com o sistema (registro do
/// Windows / LaunchAgent / autostart, via plugin). Erro não é fatal:
/// a preferência continua salva e é reaplicada na próxima abertura.
fn apply_autostart(app: &AppHandle, enabled: bool) {
    let autolaunch = app.autolaunch();
    let result = if enabled {
        autolaunch.enable()
    } else {
        autolaunch.disable()
    };
    if let Err(error) = result {
        eprintln!("[agent] falha ao ajustar início com o sistema: {error}");
    }
}

/// Reflete online/offline/pausado no tooltip e no menu da bandeja.
fn update_tray(app: &AppHandle) {
    let Some(tray_state) = app.try_state::<SharedTray>() else {
        return;
    };
    let (status_text, pause_text, tooltip) = {
        let Some(state) = app.try_state::<SharedState>() else {
            return;
        };
        let guard = state.lock().unwrap();
        if !guard.settings.allow_remote_access {
            (
                "Acesso pausado".to_string(),
                "Retomar acesso".to_string(),
                "Órbita — acesso pausado".to_string(),
            )
        } else if guard.connected {
            (
                "Online · pronto para receber acesso".to_string(),
                "Pausar acesso".to_string(),
                "Órbita — online".to_string(),
            )
        } else {
            (
                "Offline — tentando reconectar".to_string(),
                "Pausar acesso".to_string(),
                "Órbita — offline".to_string(),
            )
        }
    };
    if let Some(handles) = tray_state.lock().unwrap().as_ref() {
        let _ = handles.status.set_text(status_text);
        let _ = handles.pause.set_text(pause_text);
    }
    if let Some(tray) = app.tray_by_id("orbita-tray") {
        let _ = tray.set_tooltip(Some(tooltip));
    }
}

fn open_home_window(app: &AppHandle) {
    let registered = app
        .try_state::<SharedState>()
        .map(|state| state.lock().unwrap().credentials.is_some())
        .unwrap_or(false);
    open_window(app, if registered { "main" } else { "login" });
}

fn toggle_allow_access(app: &AppHandle) {
    let Some(state) = app.try_state::<SharedState>() else {
        return;
    };
    let mut guard = state.lock().unwrap();
    guard.settings.allow_remote_access = !guard.settings.allow_remote_access;
    persist_settings(app, &guard.settings);
    if guard.settings.allow_remote_access {
        start_connection(app, &mut guard);
    } else {
        stop_connection(&mut guard);
    }
    drop(guard);
    update_tray(app);
    let _ = app.emit("agent-event", "allow-access-changed");
}

fn setup_tray(app: &AppHandle) {
    let status = MenuItem::with_id(app, "status", "Offline", false, None::<&str>);
    let open = MenuItem::with_id(app, "open", "Abrir Órbita", true, None::<&str>);
    let settings = MenuItem::with_id(app, "settings", "Configurações", true, None::<&str>);
    let pause = MenuItem::with_id(app, "pause", "Pausar acesso", true, None::<&str>);
    let quit = MenuItem::with_id(app, "quit", "Sair", true, None::<&str>);
    let separator = PredefinedMenuItem::separator(app);
    let (Ok(status), Ok(open), Ok(settings), Ok(pause), Ok(quit), Ok(separator)) =
        (status, open, settings, pause, quit, separator)
    else {
        eprintln!("[agent] falha ao montar o menu da bandeja");
        return;
    };
    let Ok(menu) = Menu::with_items(
        app,
        &[
            &status, &separator, &open, &settings, &pause, &separator, &quit,
        ],
    ) else {
        eprintln!("[agent] falha ao montar o menu da bandeja");
        return;
    };
    app.manage::<SharedTray>(Mutex::new(Some(TrayHandles { status, pause })));
    let mut builder = TrayIconBuilder::with_id("orbita-tray")
        .tooltip("Órbita")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => open_home_window(app),
            "settings" => {
                open_window(app, "settings");
            }
            "pause" => toggle_allow_access(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } = event
            {
                open_home_window(tray.app_handle());
            }
            let _ = MouseButtonState::Up;
        });
    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }
    if let Err(error) = builder.build(app) {
        eprintln!("[agent] falha ao criar ícone na bandeja: {error}");
    }
    update_tray(app);
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--minimized"]),
        ))
        .on_window_event(|window, event| {
            // Fechar a janela principal minimiza pra bandeja; sair de
            // verdade é pelo menu da bandeja ("Sair").
            if window.label() == "main" {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .setup(|app| {
            let handle = app.handle().clone();
            let state = load_state(&handle);
            let registered = state.credentials.is_some();
            // manage() ANTES de conectar: os eventos da conexão acessam
            // o estado gerenciado; conectar antes abria uma corrida em
            // que o primeiro evento derrubava a tarefa de eventos e a
            // UI ficava "Offline — tentando reconectar" para sempre.
            app.manage(Mutex::new(state));
            {
                let managed = app.state::<SharedState>();
                let mut guard = managed.lock().unwrap();
                if guard.credentials.is_some() && guard.settings.allow_remote_access {
                    start_connection(&handle, &mut guard);
                }
            }
            // Preferência salva manda no início com o sistema.
            let start_with_system = {
                let managed = app.state::<SharedState>();
                let enabled = managed.lock().unwrap().settings.start_with_system;
                enabled
            };
            apply_autostart(&handle, start_with_system);
            setup_tray(&handle);
            // Aberto pelo início automático: fica só na bandeja.
            let minimized = std::env::args().any(|arg| arg == "--minimized");
            if !(minimized && registered) {
                open_window(&handle, if registered { "main" } else { "login" });
            }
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
            save_settings,
            consent_response,
            end_active_session,
            show_window,
            file_consent_response,
            pick_and_send_file,
            cancel_transfer,
            set_overlay_expanded
        ])
        .run(tauri::generate_context!())
        .expect("erro ao iniciar o agent desktop");
}
