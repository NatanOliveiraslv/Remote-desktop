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
                loop {
                    tokio::select! {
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
                eprintln!("[agent] falha ao conectar no servidor: {error:#}");
                let _ = events.send(AgentEvent::Disconnected).await;
            }
        }
        tokio::time::sleep(RECONNECT_DELAY).await;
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
    fn handshake_url_matches_java_agent() {
        let creds = AgentCredentials::new(Uuid::nil(), "tok123".into());
        assert_eq!(
            handshake_url(DEFAULT_SERVER_WS, &creds),
            "ws://localhost:8080/api/v1/ws/agent?computerId=00000000-0000-0000-0000-000000000000&token=tok123&agentToken=tok123"
        );
    }
}
