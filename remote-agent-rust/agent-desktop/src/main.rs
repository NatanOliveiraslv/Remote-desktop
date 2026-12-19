//! Protótipo de UI em Tauri (decisão da Fase 1): tela de login do layout
//! v2 aprovado, ligada ao `agent-core` de verdade (login + cadastro).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use agent_core::api::ApiClient;
use serde::Serialize;

#[derive(Serialize)]
struct LoginResult {
    computer_id: String,
    masked_token: String,
    first_name: String,
}

/// Login e-mail/senha + cadastro automático do computador (fluxo da
/// issue #9), usando o núcleo Rust.
#[tauri::command]
async fn sign_in_and_register(email: String, password: String) -> Result<LoginResult, String> {
    let api = ApiClient::default();
    let access_token = api
        .sign_in(&email, &password)
        .await
        .map_err(|e| e.to_string())?;
    let first_name = api.fetch_first_name(&access_token).await;
    let computer_name = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "Meu computador".to_string());
    let credentials = api
        .register_computer(
            &access_token,
            &computer_name,
            std::env::consts::OS,
            "0.1.0-rust",
        )
        .await
        .map_err(|e| e.to_string())?;
    Ok(LoginResult {
        computer_id: credentials.computer_id.to_string(),
        masked_token: credentials.masked_token(),
        first_name,
    })
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![sign_in_and_register])
        .run(tauri::generate_context!())
        .expect("erro ao iniciar o agent desktop");
}
