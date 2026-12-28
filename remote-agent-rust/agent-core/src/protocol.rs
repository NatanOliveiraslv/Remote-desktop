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
    /// O client manda x/y junto (no celular não há MOUSE_MOVE antes do
    /// toque): o agent move o mouse pra posição antes de clicar, igual
    /// ao Java. Opcionais pra compatibilidade com clientes antigos.
    #[serde(rename = "MOUSE_BUTTON_DOWN")]
    MouseButtonDown {
        button: String,
        #[serde(default)]
        x: Option<i32>,
        #[serde(default)]
        y: Option<i32>,
    },
    #[serde(rename = "MOUSE_BUTTON_UP")]
    MouseButtonUp {
        button: String,
        #[serde(default)]
        x: Option<i32>,
        #[serde(default)]
        y: Option<i32>,
    },
    #[serde(rename = "MOUSE_WHEEL")]
    MouseWheel {
        #[serde(rename = "deltaY", alias = "delta")]
        delta: i32,
        #[serde(default)]
        x: Option<i32>,
        #[serde(default)]
        y: Option<i32>,
    },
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
    /// Client reconectou/retomou após reload: próximo frame completo.
    #[serde(rename = "REQUEST_KEYFRAME")]
    RequestKeyframe,
    /// Sinalização WebRTC (#23) repassada pelo servidor: offer/ICE do
    /// client, só de sessão já autorizada e ativa. O conteúdo
    /// (`signal`) é opaco pro core; quem interpreta é o módulo
    /// WebRTC do agent-desktop. Nunca logar: SDP/ICE contêm IPs.
    #[serde(rename = "WEBRTC_SIGNAL")]
    WebRtcSignal {
        #[serde(rename = "remoteSessionId")]
        remote_session_id: String,
        signal: serde_json::Value,
    },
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
        /// Código tipado da recusa (ex.: "PIN_INCORRECT"), para o
        /// client distinguir PIN errado de recusa/tempo esgotado sem
        /// depender do texto do `reason`.
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },
    #[serde(rename = "REMOTE_SESSION_CLOSED")]
    RemoteSessionClosed {
        #[serde(rename = "remoteSessionId")]
        remote_session_id: String,
    },
    /// Sinalização WebRTC (#23): answer/ICE pro client, via servidor.
    #[serde(rename = "WEBRTC_SIGNAL")]
    WebRtcSignal {
        #[serde(rename = "remoteSessionId")]
        remote_session_id: String,
        signal: serde_json::Value,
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
    fn parses_mouse_button_with_coordinates_from_touch() {
        // Toque no celular: DOWN/UP chegam com x/y, sem MOUSE_MOVE antes.
        let down =
            parse_server_message(r#"{"type":"MOUSE_BUTTON_DOWN","button":"LEFT","x":640,"y":360}"#)
                .unwrap();
        assert_eq!(
            down,
            ServerMessage::MouseButtonDown {
                button: "LEFT".into(),
                x: Some(640),
                y: Some(360),
            }
        );
        let up = parse_server_message(r#"{"type":"MOUSE_BUTTON_UP","button":"LEFT"}"#).unwrap();
        assert_eq!(
            up,
            ServerMessage::MouseButtonUp {
                button: "LEFT".into(),
                x: None,
                y: None,
            }
        );
        let wheel =
            parse_server_message(r#"{"type":"MOUSE_WHEEL","x":100,"y":200,"deltaY":-3}"#).unwrap();
        assert_eq!(
            wheel,
            ServerMessage::MouseWheel {
                delta: -3,
                x: Some(100),
                y: Some(200),
            }
        );
    }

    #[test]
    fn parses_request_keyframe_from_client() {
        let msg = parse_server_message(
            r#"{"type":"REQUEST_KEYFRAME","remoteSessionId":"05aa5b88-9c0f-471b-96d0-0960d977861d"}"#,
        )
        .unwrap();
        assert_eq!(msg, ServerMessage::RequestKeyframe);
    }

    #[test]
    fn parses_webrtc_signal_offer() {
        let msg = parse_server_message(
            r#"{"type":"WEBRTC_SIGNAL","remoteSessionId":"05aa5b88-9c0f-471b-96d0-0960d977861d","signal":{"kind":"offer","description":{"type":"offer","sdp":"v=0"}}}"#,
        )
        .unwrap();
        match msg {
            ServerMessage::WebRtcSignal {
                remote_session_id,
                signal,
            } => {
                assert_eq!(remote_session_id, "05aa5b88-9c0f-471b-96d0-0960d977861d");
                assert_eq!(signal["kind"], "offer");
            }
            other => panic!("esperava WebRtcSignal, veio {other:?}"),
        }
        let json = AgentMessage::WebRtcSignal {
            remote_session_id: "05aa5b88-9c0f-471b-96d0-0960d977861d".into(),
            signal: serde_json::json!({"kind": "ice", "candidate": null}),
        }
        .to_json();
        assert!(json.contains(r#""type":"WEBRTC_SIGNAL""#));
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
