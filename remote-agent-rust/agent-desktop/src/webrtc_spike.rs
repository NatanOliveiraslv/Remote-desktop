//! Spike WebRTC (issue #23), atrás de `ORBITA_WEBRTC_SPIKE=1`.
//!
//! Etapa 1: os tiles JPEG atuais vão por um data channel P2P quando
//! ele abre; antes disso (e se ele cair) o caminho WebSocket atual
//! continua intacto — é o fallback automático. Input idem, pelo
//! canal `input`. O canal `files` só abre e loga nesta etapa: a
//! transferência continua no canal WebSocket dedicado.
//!
//! Este módulo é a fronteira da crate `webrtc` (webrtc-rs, fixada em
//! =0.21.0 por ser pré-1.0): nada fora daqui conhece os tipos dela,
//! para poder trocar a implementação sem tocar no resto do agent.
//! Desenho completo em docs/webrtc-23.md.
//!
//! Nunca logar SDP nem candidatos ICE: eles contêm IPs.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use agent_core::protocol::{parse_server_message, AgentMessage, ServerMessage};
use agent_core::ws::AgentCommand;
use bytes::BytesMut;
use tokio::sync::mpsc;
use webrtc::data_channel::{DataChannel, DataChannelEvent};
use webrtc::peer_connection::{
    register_default_interceptors, MediaEngine, PeerConnection, PeerConnectionBuilder,
    PeerConnectionEventHandler, RTCConfigurationBuilder, RTCIceCandidateInit, RTCIceGatheringState,
    RTCIceServer, RTCPeerConnectionState, RTCSessionDescription, Registry,
};

/// STUN público só pro spike. Fora da LAN, uma parcela das redes vai
/// precisar de TURN próprio com credenciais temporárias do servidor
/// (etapa seguinte, ver docs/webrtc-23.md).
const STUN_URL: &str = "stun:stun.l.google.com:19302";

/// A flag do spike no agent. O client tem a dele (?webrtc=1); os dois
/// lados precisam estar ligados para o P2P acontecer.
pub fn enabled() -> bool {
    std::env::var("ORBITA_WEBRTC_SPIKE").as_deref() == Ok("1")
}

enum SignalMsg {
    Signal(serde_json::Value),
    Close,
}

type InputCallback = Arc<dyn Fn(ServerMessage) + Send + Sync>;

/// Estado compartilhado entre o handler de eventos, a tarefa de
/// sinalização e a thread de captura.
struct Shared {
    session_id: String,
    commands: mpsc::Sender<AgentCommand>,
    on_input: InputCallback,
    force_keyframe: Arc<AtomicBool>,
    tiles_open: AtomicBool,
    tiles_channel: Mutex<Option<Arc<dyn DataChannel>>>,
    frames_sent: AtomicU64,
    bytes_sent: AtomicU64,
    frames_dropped: AtomicU64,
}

impl Shared {
    fn send_signal(&self, signal: serde_json::Value) {
        let message = AgentMessage::WebRtcSignal {
            remote_session_id: self.session_id.clone(),
            signal,
        };
        let _ = self.commands.try_send(AgentCommand::Message(message));
    }
}

struct SpikeHandler {
    shared: Arc<Shared>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for SpikeHandler {
    async fn on_ice_candidate(&self, event: webrtc::peer_connection::RTCPeerConnectionIceEvent) {
        if let Ok(candidate) = event.candidate.to_json() {
            if let Ok(value) = serde_json::to_value(&candidate) {
                self.shared
                    .send_signal(serde_json::json!({ "kind": "ice", "candidate": value }));
            }
        }
    }

    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        eprintln!("[webrtc] ICE gathering: {state:?}");
        if state == RTCIceGatheringState::Complete {
            self.shared
                .send_signal(serde_json::json!({ "kind": "ice", "candidate": null }));
        }
    }

    async fn on_ice_connection_state_change(
        &self,
        state: webrtc::peer_connection::RTCIceConnectionState,
    ) {
        eprintln!("[webrtc] ICE connection: {state:?}");
    }

    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        eprintln!("[webrtc] peer connection: {state}");
        if matches!(
            state,
            RTCPeerConnectionState::Failed
                | RTCPeerConnectionState::Closed
                | RTCPeerConnectionState::Disconnected
        ) {
            // Fallback: a captura volta a mandar pelo WebSocket e
            // força keyframe para recompor a tela do client.
            if self.shared.tiles_open.swap(false, Ordering::Relaxed) {
                eprintln!("[webrtc] canal de tiles caiu; voltando ao WebSocket");
                self.shared.force_keyframe.store(true, Ordering::Relaxed);
            }
        }
    }

    async fn on_data_channel(&self, data_channel: Arc<dyn DataChannel>) {
        let shared = self.shared.clone();
        tokio::spawn(async move {
            let label = data_channel.label().await.unwrap_or_default();
            eprintln!("[webrtc] data channel recebido: {label}");
            while let Some(event) = data_channel.poll().await {
                match event {
                    DataChannelEvent::OnOpen => {
                        eprintln!("[webrtc] data channel aberto: {label}");
                        if label == "tiles" {
                            *shared.tiles_channel.lock().unwrap() = Some(data_channel.clone());
                            shared.tiles_open.store(true, Ordering::Relaxed);
                            // A tela do client foi pintada pelo caminho
                            // WS até aqui; keyframe completo garante a
                            // transição sem tile faltando.
                            shared.force_keyframe.store(true, Ordering::Relaxed);
                        }
                    }
                    DataChannelEvent::OnMessage(message) => {
                        if label == "input" && message.is_string {
                            if let Ok(text) = std::str::from_utf8(&message.data) {
                                if let Ok(parsed) = parse_server_message(text) {
                                    (shared.on_input)(parsed);
                                }
                            }
                        }
                    }
                    DataChannelEvent::OnClose => {
                        eprintln!("[webrtc] data channel fechado: {label}");
                        if label == "tiles" && shared.tiles_open.swap(false, Ordering::Relaxed) {
                            shared.force_keyframe.store(true, Ordering::Relaxed);
                        }
                        break;
                    }
                    _ => {}
                }
            }
        });
    }
}

/// Handle do spike de uma sessão. A thread de captura pergunta
/// `tiles_open()` e entrega frames com `try_send_frame`; a
/// sinalização entra por `handle_signal`.
pub struct WebRtcSpike {
    shared: Arc<Shared>,
    signal_tx: mpsc::Sender<SignalMsg>,
    frame_tx: mpsc::Sender<Vec<u8>>,
}

impl WebRtcSpike {
    pub fn start(
        session_id: String,
        commands: mpsc::Sender<AgentCommand>,
        on_input: InputCallback,
        force_keyframe: Arc<AtomicBool>,
    ) -> Arc<Self> {
        let shared = Arc::new(Shared {
            session_id,
            commands,
            on_input,
            force_keyframe,
            tiles_open: AtomicBool::new(false),
            tiles_channel: Mutex::new(None),
            frames_sent: AtomicU64::new(0),
            bytes_sent: AtomicU64::new(0),
            frames_dropped: AtomicU64::new(0),
        });
        let (signal_tx, signal_rx) = mpsc::channel::<SignalMsg>(64);
        // Fila curta de frames: rede atrás do ritmo descarta frame
        // (a captura não confirma os hashes e reenvia), nunca
        // enfileira vídeo velho — mesma regra do caminho WS. Dois
        // lugares bastam pra absorver jitter; mais que isso vira
        // latência de vídeo velho em cena pesada (~90 KB/frame).
        let (frame_tx, frame_rx) = mpsc::channel::<Vec<u8>>(2);
        tokio::spawn(run_signaling(shared.clone(), signal_rx));
        tokio::spawn(run_frame_sender(shared.clone(), frame_rx));
        tokio::spawn(run_metrics(shared.clone()));
        eprintln!("[webrtc] spike armado para a sessão (aguardando offer)");
        Arc::new(Self {
            shared,
            signal_tx,
            frame_tx,
        })
    }

    pub fn handle_signal(&self, signal: serde_json::Value) {
        let _ = self.signal_tx.try_send(SignalMsg::Signal(signal));
    }

    pub fn tiles_open(&self) -> bool {
        self.shared.tiles_open.load(Ordering::Relaxed)
    }

    /// Entrega um frame de tiles pro data channel. `false` = fila
    /// cheia/canal fechado: a captura descarta sem confirmar hashes.
    pub fn try_send_frame(&self, payload: Vec<u8>) -> bool {
        if !self.tiles_open() {
            return false;
        }
        match self.frame_tx.try_send(payload) {
            Ok(()) => true,
            Err(_) => {
                self.shared.frames_dropped.fetch_add(1, Ordering::Relaxed);
                false
            }
        }
    }

    pub fn shutdown(&self) {
        self.shared.tiles_open.store(false, Ordering::Relaxed);
        let _ = self.signal_tx.try_send(SignalMsg::Close);
    }
}

/// Tarefa única de sinalização: processa offer/ICE em ordem, sem
/// corrida entre mensagens.
async fn run_signaling(shared: Arc<Shared>, mut signal_rx: mpsc::Receiver<SignalMsg>) {
    let mut peer: Option<Arc<dyn PeerConnection>> = None;
    let mut pending_candidates: Vec<RTCIceCandidateInit> = Vec::new();
    while let Some(message) = signal_rx.recv().await {
        match message {
            SignalMsg::Close => break,
            SignalMsg::Signal(signal) => {
                match signal.get("kind").and_then(|k| k.as_str()) {
                    Some("offer") => match build_peer(&shared).await {
                        Ok(pc) => {
                            let description = signal.get("description").cloned();
                            let offer: Option<RTCSessionDescription> =
                                description.and_then(|d| serde_json::from_value(d).ok());
                            let Some(offer) = offer else {
                                eprintln!("[webrtc] offer inválida, ignorando");
                                continue;
                            };
                            if let Err(error) = pc.set_remote_description(offer).await {
                                eprintln!("[webrtc] set_remote_description falhou: {error}");
                                continue;
                            }
                            for candidate in pending_candidates.drain(..) {
                                let _ = pc.add_ice_candidate(candidate).await;
                            }
                            match pc.create_answer(None).await {
                                Ok(answer) => {
                                    if let Err(error) =
                                        pc.set_local_description(answer.clone()).await
                                    {
                                        eprintln!("[webrtc] set_local_description falhou: {error}");
                                        continue;
                                    }
                                    if let Ok(value) = serde_json::to_value(&answer) {
                                        shared.send_signal(serde_json::json!({
                                            "kind": "answer",
                                            "description": value,
                                        }));
                                        eprintln!("[webrtc] answer enviada");
                                    }
                                    peer = Some(Arc::new(pc));
                                }
                                Err(error) => {
                                    eprintln!("[webrtc] create_answer falhou: {error}");
                                }
                            }
                        }
                        Err(error) => {
                            eprintln!("[webrtc] não foi possível criar o peer: {error}");
                        }
                    },
                    Some("ice") => {
                        let candidate = signal.get("candidate").cloned();
                        match candidate {
                            Some(serde_json::Value::Null) | None => {
                                // Fim dos candidatos do client.
                            }
                            Some(value) => {
                                if let Ok(init) =
                                    serde_json::from_value::<RTCIceCandidateInit>(value)
                                {
                                    match &peer {
                                        Some(pc) => {
                                            if let Err(error) = pc.add_ice_candidate(init).await {
                                                eprintln!(
                                                    "[webrtc] add_ice_candidate falhou: {error}"
                                                );
                                            }
                                        }
                                        None => pending_candidates.push(init),
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if let Some(pc) = peer {
        let _ = pc.close().await;
    }
    eprintln!("[webrtc] spike encerrado");
}

async fn build_peer(
    shared: &Arc<Shared>,
) -> Result<impl PeerConnection, Box<dyn std::error::Error + Send + Sync>> {
    let mut media_engine = MediaEngine::default();
    media_engine.register_default_codecs()?;
    let registry = register_default_interceptors(Registry::new(), &mut media_engine)?;
    let config = RTCConfigurationBuilder::new()
        .with_ice_servers(vec![RTCIceServer {
            urls: vec![STUN_URL.to_string()],
            ..Default::default()
        }])
        .build();
    let peer = PeerConnectionBuilder::new()
        .with_configuration(config)
        .with_media_engine(media_engine)
        .with_interceptor_registry(registry)
        .with_handler(Arc::new(SpikeHandler {
            shared: shared.clone(),
        }))
        // Teto de fila do data channel: send() bloqueia a tarefa de
        // envio (não a captura) em vez de acumular memória. 512 KB
        // ≈ meio segundo no pico medido (~1 MB/s); os 4 MB de antes
        // podiam virar segundos de vídeo velho bufferizado no SCTP
        // antes do backpressure chegar na captura.
        .with_data_channel_send_buffer_limit(512 * 1024)
        .with_udp_addrs(vec!["0.0.0.0:0"])
        .build()
        .await?;
    Ok(peer)
}

/// Envia os frames da fila pelo canal `tiles`, em ordem. Falha de
/// envio fecha o caminho P2P (fallback WS) e força keyframe.
async fn run_frame_sender(shared: Arc<Shared>, mut frame_rx: mpsc::Receiver<Vec<u8>>) {
    while let Some(payload) = frame_rx.recv().await {
        let channel = shared.tiles_channel.lock().unwrap().clone();
        let Some(channel) = channel else {
            shared.frames_dropped.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        let len = payload.len() as u64;
        match channel.send(BytesMut::from(&payload[..])).await {
            Ok(()) => {
                shared.frames_sent.fetch_add(1, Ordering::Relaxed);
                shared.bytes_sent.fetch_add(len, Ordering::Relaxed);
            }
            Err(error) => {
                eprintln!("[webrtc] envio de frame falhou ({error}); voltando ao WebSocket");
                shared.tiles_open.store(false, Ordering::Relaxed);
                shared.force_keyframe.store(true, Ordering::Relaxed);
                shared.frames_dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// Métricas comparáveis com o [fps] do caminho atual, a cada 5 s
/// enquanto o canal de tiles estiver aberto.
async fn run_metrics(shared: Arc<Shared>) {
    let mut last_frames = 0u64;
    let mut last_bytes = 0u64;
    let mut last_dropped = 0u64;
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        if !shared.tiles_open.load(Ordering::Relaxed) {
            continue;
        }
        let frames = shared.frames_sent.load(Ordering::Relaxed);
        let bytes = shared.bytes_sent.load(Ordering::Relaxed);
        let dropped = shared.frames_dropped.load(Ordering::Relaxed);
        eprintln!(
            "[webrtc] tiles {:.1} frames/s | {} KB/s | descartados {} (total {} frames)",
            (frames - last_frames) as f64 / 5.0,
            ((bytes - last_bytes) as f64 / 5.0 / 1024.0).round() as i64,
            dropped - last_dropped,
            frames,
        );
        last_frames = frames;
        last_bytes = bytes;
        last_dropped = dropped;
    }
}
