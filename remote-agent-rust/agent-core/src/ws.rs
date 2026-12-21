//! Conexão WebSocket do agent com o servidor: mesmo handshake do Java
//! (query + headers), reconexão automática e eventos tipados para a
//! camada de plataforma consumir.

use std::time::Duration;

use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

use crate::config::DEFAULT_SERVER_WS;
use crate::credentials::AgentCredentials;
use crate::protocol::{parse_server_message, AgentMessage, ServerMessage};

pub const RECONNECT_DELAY: Duration = Duration::from_secs(5);
/// Keepalive: ping periódico nos dois canais para a conexão ociosa
/// não cair (proxy/NAT derrubam socket sem tráfego).
pub const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(20);

/// Comandos da camada de plataforma para o servidor.
#[derive(Debug)]
pub enum AgentCommand {
    Message(AgentMessage),
    Binary(Vec<u8>),
}

#[derive(Debug)]
pub enum AgentEvent {
    Connected,
    Disconnected,
    /// Falha ao (re)conectar, já categorizada para a UI mostrar o motivo
    /// sem exibir endereço nem credencial (o erro bruto pode conter a URL
    /// do handshake, que carrega o token).
    ConnectionFailed(&'static str),
    Message(ServerMessage),
    /// Frame binário completo (já remontado).
    Binary(Vec<u8>),
}

/// Monta a URL do handshake igual ao Java:
/// `?computerId=...&token=...&agentToken=...`
pub fn handshake_url(base: &str, credentials: &AgentCredentials) -> String {
    let separator = if base.contains('?') { '&' } else { '?' };
    format!(
        "{base}{separator}computerId={}&token={}&agentToken={}",
        credentials.computer_id, credentials.agent_token, credentials.agent_token
    )
}

/// Roda a conexão até o canal de comandos fechar, reconectando sozinho
/// quando a conexão cai. Eventos vão para `events`; mensagens para o
/// servidor entram por `commands`.
pub async fn run_connection(
    credentials: AgentCredentials,
    unattended_enabled: bool,
    events: mpsc::Sender<AgentEvent>,
    mut commands: mpsc::Receiver<AgentCommand>,
) {
    loop {
        match connect_once(&credentials).await {
            Ok(mut ws) => {
                let _ = events.send(AgentEvent::Connected).await;
                let status = AgentMessage::AgentStatus { unattended_enabled };
                if ws.send(Message::Text(status.to_json().into())).await.is_err() {
                    let _ = events.send(AgentEvent::Disconnected).await;
                    tokio::time::sleep(RECONNECT_DELAY).await;
                    continue;
                }
                let mut assembler = crate::files::BinaryFrameAssembler::new();
                let mut keepalive = tokio::time::interval(KEEPALIVE_INTERVAL);
                keepalive.tick().await; // primeiro tick é imediato
                loop {
                    tokio::select! {
                        _ = keepalive.tick() => {
                            if ws.send(Message::Ping(Vec::new().into())).await.is_err() {
                                break;
                            }
                        }
                        command = commands.recv() => {
                            match command {
                                Some(AgentCommand::Message(message)) => {
                                    if ws.send(Message::Text(message.to_json().into())).await.is_err() {
                                        break;
                                    }
                                }
                                Some(AgentCommand::Binary(data)) => {
                                    if ws.send(Message::Binary(data.into())).await.is_err() {
                                        break;
                                    }
                                }
                                None => return, // quem comanda encerrou
                            }
                        }
                        incoming = ws.next() => {
                            match incoming {
                                Some(Ok(Message::Text(text))) => {
                                    if let Ok(parsed) = parse_server_message(&text) {
                                        let _ = events.send(AgentEvent::Message(parsed)).await;
                                    }
                                }
                                Some(Ok(Message::Binary(data))) => {
                                    // tungstenite já entrega a mensagem
                                    // remontada; o assembler mantém a
                                    // garantia explícita do protocolo.
                                    if let Some(frame) = assembler.feed(&data, true) {
                                        let _ = events.send(AgentEvent::Binary(frame)).await;
                                    }
                                }
                                Some(Ok(Message::Ping(payload))) => {
                                    let _ = ws.send(Message::Pong(payload)).await;
                                }
                                Some(Ok(Message::Close(_))) | None => break,
                                Some(Err(_)) => break,
                                _ => {}
                            }
                        }
                    }
                }
                let _ = events.send(AgentEvent::Disconnected).await;
            }
            Err(error) => {
                let kind = connection_error_kind(&format!("{error:#}"));
                eprintln!("[agent] falha ao conectar: {kind}");
                let _ = events.send(AgentEvent::ConnectionFailed(kind)).await;
                let _ = events.send(AgentEvent::Disconnected).await;
            }
        }
        tokio::time::sleep(RECONNECT_DELAY).await;
    }
}

/// Categoriza a falha de conexão num código estável para a UI traduzir.
/// Nunca devolve o erro bruto: ele pode conter a URL com o token.
pub fn connection_error_kind(error: &str) -> &'static str {
    let lower = error.to_lowercase();
    if lower.contains("401") || lower.contains("403") || lower.contains("unauthorized") {
        "credential_rejected"
    } else if lower.contains("refused") || lower.contains("10061") {
        "unreachable"
    } else if lower.contains("timed out") || lower.contains("timeout") {
        "timeout"
    } else {
        "unknown"
    }
}

async fn connect_once(
    credentials: &AgentCredentials,
) -> Result<tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>>
{
    let url = handshake_url(DEFAULT_SERVER_WS, credentials);
    let mut request = url.into_client_request().context("URL do WebSocket inválida")?;
    request.headers_mut().insert(
        "X-Computer-Id",
        HeaderValue::from_str(&credentials.computer_id.to_string())
            .context("id inválido")?,
    );
    request.headers_mut().insert(
        "X-Agent-Token",
        HeaderValue::from_str(&credentials.agent_token).context("token inválido")?,
    );
    let (ws, _) = tokio_tungstenite::connect_async(request)
        .await
        .context("falha ao conectar no WebSocket do agent")?;
    Ok(ws)
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn connection_error_kind_categorizes_without_leaking() {
        assert_eq!(
            connection_error_kind("HTTP error: 401 Unauthorized"),
            "credential_rejected"
        );
        assert_eq!(
            connection_error_kind("IO error: Connection refused (os error 10061)"),
            "unreachable"
        );
        assert_eq!(connection_error_kind("connection timed out"), "timeout");
        assert_eq!(connection_error_kind("algo inesperado"), "unknown");
    }

    #[test]
    fn handshake_url_matches_java_agent() {
        let creds = AgentCredentials::new(Uuid::nil(), "tok123".into());
        assert_eq!(
            handshake_url(DEFAULT_SERVER_WS, &creds),
            "ws://localhost:8080/api/v1/ws/agent?computerId=00000000-0000-0000-0000-000000000000&token=tok123&agentToken=tok123"
        );
    }
}

/// Comandos/eventos do canal dedicado de arquivos (`/ws/files/agent`),
/// separado do canal de tela como no Java: abrir na sessão, fechar no fim.
#[derive(Debug)]
pub enum FileCommand {
    Text(String),
    Binary(Vec<u8>),
}

#[derive(Debug)]
pub enum FileEvent {
    Message(crate::files::FileMessage),
    Binary(Vec<u8>),
    Closed,
}

/// Roda o canal de arquivos de uma sessão: handshake igual ao Java,
/// registra a sessão (`FILE_CHANNEL_REGISTER`) ao abrir e repassa
/// mensagens/chunks. Se a conexão cair no meio da sessão, reconecta e
/// registra de novo (o outro lado pode ter caído/reconectado também);
/// termina quando o canal de comandos fecha (fim da sessão).
pub async fn run_file_connection(
    credentials: AgentCredentials,
    remote_session_id: String,
    events: mpsc::Sender<FileEvent>,
    mut commands: mpsc::Receiver<FileCommand>,
) {
    loop {
        if commands.is_closed() {
            break;
        }
        run_file_connection_once(&credentials, &remote_session_id, &events, &mut commands).await;
        if commands.is_closed() {
            break;
        }
        eprintln!("[agent] canal de arquivos caiu, reconectando...");
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    let _ = events.send(FileEvent::Closed).await;
}

async fn run_file_connection_once(
    credentials: &AgentCredentials,
    remote_session_id: &str,
    events: &mpsc::Sender<FileEvent>,
    commands: &mut mpsc::Receiver<FileCommand>,
) {
    let url = handshake_url(crate::config::DEFAULT_FILES_WS, credentials);
    let request = match url.into_client_request() {
        Ok(mut request) => {
            if let Ok(value) = HeaderValue::from_str(&credentials.computer_id.to_string()) {
                request.headers_mut().insert("X-Computer-Id", value);
            }
            if let Ok(value) = HeaderValue::from_str(&credentials.agent_token) {
                request.headers_mut().insert("X-Agent-Token", value);
            }
            request
        }
        Err(_) => return,
    };
    let (mut ws, _) = match tokio_tungstenite::connect_async(request).await {
        Ok(pair) => pair,
        Err(error) => {
            eprintln!(
                "[agent] canal de arquivos não conectou: {}",
                connection_error_kind(&format!("{error}"))
            );
            return;
        }
    };
    let register = crate::files::file_message_json(&[
        ("type", serde_json::json!("FILE_CHANNEL_REGISTER")),
        ("remoteSessionId", serde_json::json!(remote_session_id)),
    ]);
    if ws.send(Message::Text(register.into())).await.is_err() {
        return;
    }
    let mut assembler = crate::files::BinaryFrameAssembler::new();
    let mut keepalive = tokio::time::interval(KEEPALIVE_INTERVAL);
    keepalive.tick().await;
    loop {
        tokio::select! {
            _ = keepalive.tick() => {
                if ws.send(Message::Ping(Vec::new().into())).await.is_err() { break; }
            }
            command = commands.recv() => {
                match command {
                    Some(FileCommand::Text(text)) => {
                        if ws.send(Message::Text(text.into())).await.is_err() { break; }
                    }
                    Some(FileCommand::Binary(data)) => {
                        if ws.send(Message::Binary(data.into())).await.is_err() { break; }
                    }
                    None => return,
                }
            }
            incoming = ws.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        if let Some(parsed) = crate::files::parse_file_message(&text) {
                            let _ = events.send(FileEvent::Message(parsed)).await;
                        }
                    }
                    Some(Ok(Message::Binary(data))) => {
                        if let Some(frame) = assembler.feed(&data, true) {
                            let _ = events.send(FileEvent::Binary(frame)).await;
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = ws.send(Message::Pong(payload)).await;
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }
}
