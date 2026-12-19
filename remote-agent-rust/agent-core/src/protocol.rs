//! Protocolo JSON com o servidor — idêntico ao do agent Java, para o
//! servidor e o client não precisarem mudar na migração.

use serde::{Deserialize, Serialize};

/// Mensagens que o servidor envia ao agent.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type")]
pub enum ServerMessage {
    #[serde(rename = "REMOTE_CONNECTION_REQUEST")]
    RemoteConnectionRequest {
        #[serde(rename = "computerId")]
        computer_id: String,
        #[serde(rename = "requestedBy")]
        requested_by: String,
        #[serde(rename = "remoteSessionId")]
        remote_session_id: String,
        /// PIN informado pelo client, quando o acesso é sem aprovação.
        #[serde(default)]
        pin: Option<String>,
    },
    #[serde(rename = "REMOTE_SESSION_CLOSED")]
    RemoteSessionClosed {
        #[serde(rename = "remoteSessionId")]
        remote_session_id: String,
    },
    #[serde(rename = "REMOTE_CONNECTION_CLOSED")]
    RemoteConnectionClosed {
        #[serde(rename = "remoteSessionId")]
        remote_session_id: String,
    },
    #[serde(rename = "MOUSE_MOVE")]
    MouseMove { x: i32, y: i32 },
    #[serde(rename = "MOUSE_BUTTON_DOWN")]
    MouseButtonDown { button: String },
    #[serde(rename = "MOUSE_BUTTON_UP")]
    MouseButtonUp { button: String },
    #[serde(rename = "MOUSE_WHEEL")]
    MouseWheel { delta: i32 },
    #[serde(rename = "KEY_DOWN")]
    KeyDown { code: String },
    #[serde(rename = "KEY_UP")]
    KeyUp { code: String },
    #[serde(rename = "RELEASE_ALL_KEYS")]
    ReleaseAllKeys,
    #[serde(rename = "TYPE_TEXT")]
    TypeText { text: String },
    #[serde(rename = "SET_QUALITY")]
    SetQuality { quality: String },
    #[serde(rename = "SET_ZOOM")]
    SetZoom { zoom: f64 },
    #[serde(rename = "ERROR")]
    Error {
        #[serde(default)]
        message: Option<String>,
    },
    /// Tipo desconhecido: ignorado sem derrubar a conexão (compatibilidade
    /// com mensagens futuras do servidor).
    #[serde(other)]
    Unknown,
}

/// Mensagens que o agent envia ao servidor.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum AgentMessage {
    #[serde(rename = "AGENT_STATUS")]
    AgentStatus {
        #[serde(rename = "unattendedEnabled")]
        unattended_enabled: bool,
    },
    #[serde(rename = "CONNECTION_ACCEPTED")]
    ConnectionAccepted {
        #[serde(rename = "remoteSessionId")]
        remote_session_id: String,
        #[serde(rename = "screenWidth")]
        screen_width: u32,
        #[serde(rename = "screenHeight")]
        screen_height: u32,
    },
    #[serde(rename = "CONNECTION_REJECTED")]
    ConnectionRejected {
        #[serde(rename = "remoteSessionId")]
        remote_session_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    #[serde(rename = "REMOTE_SESSION_CLOSED")]
    RemoteSessionClosed {
        #[serde(rename = "remoteSessionId")]
        remote_session_id: String,
    },
}

impl AgentMessage {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("AgentMessage sempre serializa")
    }
}

pub fn parse_server_message(json: &str) -> Result<ServerMessage, serde_json::Error> {
    serde_json::from_str(json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_connection_request_from_server() {
        let json = r#"{"computerId":"a7b21c6f-ccd0-4578-8909-e429771199bf","requestedBy":"natan@teste.com","remoteSessionId":"05aa5b88-9c0f-471b-96d0-0960d977861d","type":"REMOTE_CONNECTION_REQUEST"}"#;
        let msg = parse_server_message(json).unwrap();
        assert_eq!(
            msg,
            ServerMessage::RemoteConnectionRequest {
                computer_id: "a7b21c6f-ccd0-4578-8909-e429771199bf".into(),
                requested_by: "natan@teste.com".into(),
                remote_session_id: "05aa5b88-9c0f-471b-96d0-0960d977861d".into(),
                pin: None,
            }
        );
    }

    #[test]
    fn unknown_type_is_ignored_not_an_error() {
        let msg = parse_server_message(r#"{"type":"FUTURE_MESSAGE","x":1}"#).unwrap();
        assert_eq!(msg, ServerMessage::Unknown);
    }

    #[test]
    fn agent_status_serializes_like_java_agent() {
        let json = AgentMessage::AgentStatus {
            unattended_enabled: false,
        }
        .to_json();
        assert_eq!(json, r#"{"type":"AGENT_STATUS","unattendedEnabled":false}"#);
    }
}
