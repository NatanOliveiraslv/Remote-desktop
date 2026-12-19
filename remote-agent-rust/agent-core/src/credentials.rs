//! Credenciais do agent (computerId + token).
//!
//! A criptografia em repouso é responsabilidade da camada de plataforma
//! (cofre do sistema / arquivo cifrado), como no Java. Aqui fica o modelo
//! e a serialização.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCredentials {
    #[serde(rename = "computerId")]
    pub computer_id: Uuid,
    #[serde(rename = "agentToken")]
    pub agent_token: String,
}

impl AgentCredentials {
    pub fn new(computer_id: Uuid, agent_token: String) -> Self {
        Self {
            computer_id,
            agent_token,
        }
    }

    /// Token mascarado para log/tela — nunca mostrar o token inteiro.
    pub fn masked_token(&self) -> String {
        let token = &self.agent_token;
        if token.len() <= 8 {
            return "••••".to_string();
        }
        format!("{}••••{}", &token[..4], &token[token.len() - 4..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masked_token_hides_middle() {
        let creds = AgentCredentials::new(Uuid::nil(), "abcdefghijklmnop".into());
        assert_eq!(creds.masked_token(), "abcd••••mnop");
        let short = AgentCredentials::new(Uuid::nil(), "abc".into());
        assert_eq!(short.masked_token(), "••••");
    }

    #[test]
    fn serializes_with_java_field_names() {
        let creds = AgentCredentials::new(Uuid::nil(), "token123".into());
        let json = serde_json::to_string(&creds).unwrap();
        assert!(json.contains("\"computerId\""));
        assert!(json.contains("\"agentToken\":\"token123\""));
        let back: AgentCredentials = serde_json::from_str(&json).unwrap();
        assert_eq!(back, creds);
    }
}
