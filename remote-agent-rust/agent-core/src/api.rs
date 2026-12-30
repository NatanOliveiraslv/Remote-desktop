//! Cliente HTTP da API — mesmos endpoints e mensagens amigáveis do
//! `AgentApiClient` Java. Servidor nunca aparece na UI: base fixa em
//! localhost em dev; produção via ORBITA_SERVER_URL (config.rs).

use anyhow::{Context, Result};
use serde::Deserialize;
use uuid::Uuid;

use crate::config::http_base;
use crate::credentials::AgentCredentials;

#[derive(Debug, Clone)]
pub struct ApiClient {
    http: reqwest::Client,
    base_url: String,
}

#[derive(Deserialize)]
struct SignInResponse {
    #[serde(rename = "accessToken")]
    access_token: String,
}

#[derive(Deserialize)]
struct RegisteredComputer {
    id: Uuid,
    #[serde(rename = "agentToken")]
    agent_token: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IceServer {
    pub urls: Vec<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub credential: Option<String>,
}

#[derive(Deserialize)]
struct IceServersResponse {
    #[serde(rename = "iceServers")]
    ice_servers: Vec<IceServer>,
}

#[derive(Deserialize)]
struct UserMe {
    #[serde(rename = "firstName")]
    first_name: Option<String>,
}

impl Default for ApiClient {
    fn default() -> Self {
        Self::new(&http_base())
    }
}

impl ApiClient {
    pub fn new(base_url: &str) -> Self {
        Self {
            http: reqwest::Client::new(),
            base_url: base_url.trim_end_matches('/').to_string(),
        }
    }

    pub async fn sign_in(&self, email: &str, password: &str) -> Result<String> {
        let response = self
            .http
            .post(format!("{}/auth/sign-in", self.base_url))
            .json(&serde_json::json!({ "username": email, "password": password }))
            .send()
            .await
            .context("Não foi possível falar com o servidor. Confira se ele está rodando e tente de novo.")?;
        match response.status().as_u16() {
            200 => Ok(response
                .json::<SignInResponse>()
                .await
                .context("Resposta de login inválida.")?
                .access_token),
            401 | 403 => anyhow::bail!("E-mail ou senha incorretos."),
            status => anyhow::bail!("O servidor respondeu com erro {status}."),
        }
    }

    pub async fn create_account(
        &self,
        first_name: &str,
        last_name: &str,
        email: &str,
        password: &str,
    ) -> Result<()> {
        let response = self
            .http
            .post(format!("{}/auth/register", self.base_url))
            .json(&serde_json::json!({
                "firstName": first_name,
                "lastName": last_name,
                "email": email,
                "password": password,
            }))
            .send()
            .await
            .context("Não foi possível falar com o servidor. Confira se ele está rodando e tente de novo.")?;
        match response.status().as_u16() {
            200 | 201 => Ok(()),
            409 => anyhow::bail!("Este e-mail já tem uma conta. Volte e entre com ele."),
            400 => anyhow::bail!(
                "Dados inválidos. A senha precisa de 8+ caracteres, com maiúscula, minúscula, número e caractere especial."
            ),
            status => anyhow::bail!("O servidor respondeu com erro {status}."),
        }
    }

    pub async fn register_computer(
        &self,
        access_token: &str,
        name: &str,
        operating_system: &str,
        agent_version: &str,
    ) -> Result<AgentCredentials> {
        let response = self
            .http
            .post(format!("{}/computers/create", self.base_url))
            .bearer_auth(access_token)
            .json(&serde_json::json!({
                "nameComputer": name,
                "operatingSystem": operating_system,
                "agentVersion": agent_version,
            }))
            .send()
            .await
            .context("Não foi possível falar com o servidor. Confira se ele está rodando e tente de novo.")?;
        if !response.status().is_success() {
            anyhow::bail!(
                "Não foi possível cadastrar o computador (erro {}).",
                response.status()
            );
        }
        let registered: RegisteredComputer = response
            .json()
            .await
            .context("Resposta de cadastro inválida.")?;
        Ok(AgentCredentials::new(registered.id, registered.agent_token))
    }

    /// Nome do usuário para exibição; falha vira vazio, nunca trava o fluxo.
    pub async fn fetch_first_name(&self, access_token: &str) -> String {
        let result = async {
            let response = self
                .http
                .get(format!("{}/user/me", self.base_url))
                .bearer_auth(access_token)
                .send()
                .await
                .ok()?;
            if !response.status().is_success() {
                return None;
            }
            response.json::<UserMe>().await.ok()?.first_name
        }
        .await;
        result.unwrap_or_default()
    }

    /// ICE servers da sessão (STUN + TURN com credencial efêmera,
    /// quando o servidor tem coturn). Qualquer falha cai pro STUN
    /// público — nunca trava a sessão.
    pub async fn fetch_ice_servers(&self, credentials: &AgentCredentials) -> Vec<IceServer> {
        let fallback = vec![IceServer {
            urls: vec!["stun:stun.l.google.com:19302".to_string()],
            username: None,
            credential: None,
        }];
        let result = async {
            let response = self
                .http
                .get(format!("{}/webrtc/ice-servers", self.base_url))
                .header("X-Agent-Computer-Id", credentials.computer_id.to_string())
                .header("X-Agent-Token", &credentials.agent_token)
                .send()
                .await
                .ok()?;
            if !response.status().is_success() {
                return None;
            }
            let body: IceServersResponse = response.json().await.ok()?;
            if body.ice_servers.is_empty() {
                None
            } else {
                Some(body.ice_servers)
            }
        }
        .await;
        result.unwrap_or(fallback)
    }

    /// URL de login com Google pedindo o retorno para o agent
    /// (redirect loopback validado pelo servidor).
    pub fn google_login_url(&self, loopback_redirect_uri: &str) -> String {
        format!(
            "{}/oauth2/authorization/google?redirect_uri={}",
            self.base_url,
            url_encode(loopback_redirect_uri)
        )
    }
}

/// E-mail (`sub`) de um JWT, só para exibição — sem verificar assinatura,
/// igual ao Java.
pub fn email_from_access_token(token: &str) -> Option<String> {
    let payload = token.split('.').nth(1)?;
    let decoded = base64_url_decode(payload)?;
    let json: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    json.get("sub")?.as_str().map(str::to_string)
}

fn url_encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn base64_url_decode(input: &str) -> Option<Vec<u8>> {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut values = Vec::with_capacity(input.len());
    for ch in input.bytes() {
        if ch == b'=' {
            break;
        }
        values.push(TABLE.iter().position(|&c| c == ch)? as u32);
    }
    let mut out = Vec::new();
    for chunk in values.chunks(4) {
        let mut acc = 0u32;
        for (i, v) in chunk.iter().enumerate() {
            acc |= v << (18 - 6 * i);
        }
        out.push((acc >> 16) as u8);
        if chunk.len() > 2 {
            out.push((acc >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(acc as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn google_url_encodes_loopback_redirect() {
        let api = ApiClient::default();
        assert_eq!(
            api.google_login_url("http://127.0.0.1:54321/callback"),
            "http://localhost:8080/api/v1/oauth2/authorization/google?redirect_uri=http%3A%2F%2F127.0.0.1%3A54321%2Fcallback"
        );
    }

    #[test]
    fn email_from_jwt_payload() {
        // header.payload.signature com payload {"sub":"natan@teste.com"}
        let token = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJuYXRhbkB0ZXN0ZS5jb20ifQ.assinatura";
        assert_eq!(
            email_from_access_token(token).as_deref(),
            Some("natan@teste.com")
        );
        assert_eq!(email_from_access_token("invalido"), None);
    }
}
