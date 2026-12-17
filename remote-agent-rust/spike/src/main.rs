//! Spike da Fase 0 da migração para Rust (issue #30).
//!
//! Prova de conceito descartável: login -> cadastro do computador ->
//! WebSocket do agent -> captura de tela. Critério de pronto: conectar no
//! servidor atual e aparecer online no client, com um frame capturado.
//!
//! Uso:
//!   cargo run --release
//! Pede e-mail/senha no terminal (ou usa SPIKE_EMAIL/SPIKE_PASSWORD).
//! Servidor fixo em localhost, igual ao agent Java.

use std::io::{self, Write};
use std::time::Instant;

use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

const HTTP_BASE: &str = "http://localhost:8080/api/v1";
const WS_BASE: &str = "ws://localhost:8080/api/v1/ws/agent";

#[derive(Deserialize)]
struct SignInResponse {
    #[serde(rename = "accessToken")]
    access_token: String,
}

#[derive(Deserialize)]
struct RegisteredComputer {
    id: String,
    #[serde(rename = "nameComputer")]
    name_computer: String,
    #[serde(rename = "agentToken")]
    agent_token: String,
}

fn prompt(label: &str, env_var: &str) -> Result<String> {
    if let Ok(value) = std::env::var(env_var) {
        if !value.trim().is_empty() {
            return Ok(value.trim().to_string());
        }
    }
    print!("{label}");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_string())
}

async fn sign_in(client: &reqwest::Client, email: &str, password: &str) -> Result<String> {
    let response = client
        .post(format!("{HTTP_BASE}/auth/sign-in"))
        .json(&serde_json::json!({ "username": email, "password": password }))
        .send()
        .await
        .context("não foi possível falar com o servidor (ele está rodando?)")?;
    if !response.status().is_success() {
        anyhow::bail!("login recusado: HTTP {}", response.status());
    }
    let body: SignInResponse = response.json().await.context("resposta de login inválida")?;
    Ok(body.access_token)
}

async fn register_computer(
    client: &reqwest::Client,
    access_token: &str,
) -> Result<RegisteredComputer> {
    let response = client
        .post(format!("{HTTP_BASE}/computers/create"))
        .bearer_auth(access_token)
        .json(&serde_json::json!({
            "nameComputer": "PC (spike Rust)",
            "operatingSystem": std::env::consts::OS,
            "agentVersion": "0.1.0-spike",
        }))
        .send()
        .await
        .context("falha ao cadastrar o computador")?;
    if !response.status().is_success() {
        anyhow::bail!("cadastro recusado: HTTP {}", response.status());
    }
    response.json().await.context("resposta de cadastro inválida")
}

#[cfg(not(windows))]
fn capture_frame_and_benchmark() -> Result<()> {
    println!("Captura de tela do spike é só no Windows; pulando neste sistema.");
    Ok(())
}

#[cfg(windows)]
fn capture_frame_and_benchmark() -> Result<()> {
    let monitors = xcap::Monitor::all().context("não foi possível listar os monitores")?;
    let monitor = monitors
        .into_iter()
        .find(|m| m.is_primary().unwrap_or(false))
        .context("nenhum monitor primário encontrado")?;

    let frame = monitor
        .capture_image()
        .context("falha ao capturar a tela")?;
    println!(
        "Frame capturado: {}x{}",
        frame.width(),
        frame.height()
    );
    frame
        .save("spike-frame.png")
        .context("falha ao salvar spike-frame.png")?;
    println!("Frame salvo em spike-frame.png");

    // Benchmark simples de captura: quantos frames/segundo a captura sustenta.
    let rounds = 30;
    let start = Instant::now();
    for _ in 0..rounds {
        let _ = monitor.capture_image().context("falha na captura do benchmark")?;
    }
    let elapsed = start.elapsed();
    println!(
        "Captura: {} frames em {:?} ({:.1} ms/frame, ~{:.0} FPS só de captura)",
        rounds,
        elapsed,
        elapsed.as_secs_f64() * 1000.0 / rounds as f64,
        rounds as f64 / elapsed.as_secs_f64()
    );
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    println!("== Spike Rust do agent (Fase 0, issue #30) ==");

    let email = prompt("E-mail: ", "SPIKE_EMAIL")?;
    let password = prompt("Senha: ", "SPIKE_PASSWORD")?;

    let client = reqwest::Client::new();
    let access_token = sign_in(&client, &email, &password).await?;
    println!("Login OK.");

    let computer = register_computer(&client, &access_token).await?;
    println!(
        "Computador cadastrado: {} ({})",
        computer.name_computer, computer.id
    );

    // Mesmo handshake do agent Java: query + headers com id e token.
    let url = format!(
        "{WS_BASE}?computerId={}&token={}&agentToken={}",
        computer.id, computer.agent_token, computer.agent_token
    );
    let mut request = url.into_client_request().context("URL do WebSocket inválida")?;
    request.headers_mut().insert(
        "X-Computer-Id",
        HeaderValue::from_str(&computer.id).context("id inválido")?,
    );
    request.headers_mut().insert(
        "X-Agent-Token",
        HeaderValue::from_str(&computer.agent_token).context("token inválido")?,
    );

    let (mut ws, _) = tokio_tungstenite::connect_async(request)
        .await
        .context("falha ao conectar no WebSocket do agent")?;
    println!("WebSocket conectado — o computador deve aparecer ONLINE no client.");

    ws.send(Message::Text(
        serde_json::json!({ "type": "AGENT_STATUS", "unattendedEnabled": false })
            .to_string()
            .into(),
    ))
    .await
    .context("falha ao enviar AGENT_STATUS")?;

    capture_frame_and_benchmark()?;

    println!("\nSpike de pé. Ctrl+C para encerrar.");
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                println!("Encerrando spike.");
                break;
            }
            message = ws.next() => {
                match message {
                    Some(Ok(Message::Text(text))) => println!("Servidor -> agent: {text}"),
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = ws.send(Message::Pong(payload)).await;
                    }
                    Some(Ok(Message::Close(_))) | None => {
                        println!("Conexão fechada pelo servidor.");
                        break;
                    }
                    Some(Err(e)) => {
                        println!("Erro no WebSocket: {e}");
                        break;
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}
