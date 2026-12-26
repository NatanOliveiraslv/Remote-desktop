//! WebRTC (issue #23), caminho padrão da sessão com fallback
//! automático para o WebSocket.
//!
//! Tiles JPEG, input e arquivos vão por data channels P2P quando
//! eles abrem; antes disso (e se caírem) o caminho WebSocket atual
//! continua intacto — é o fallback automático, sem pedir PIN de
//! novo e sem derrubar a sessão. Para diagnóstico, `ORBITA_WEBRTC=0`
//! desliga o WebRTC no agent (a sessão segue 100% pelo WebSocket,
//! como antes da #23).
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
use webrtc::data_channel::{DataChannel, DataChannelEvent, RTCDataChannelState};
use webrtc::peer_connection::{
    register_default_interceptors, MediaEngine, PeerConnection, PeerConnectionBuilder,
    PeerConnectionEventHandler, RTCConfigurationBuilder, RTCIceCandidateInit, RTCIceGatheringState,
    RTCIceServer, RTCPeerConnectionState, RTCSessionDescription, Registry,
};

/// STUN público. Fora da LAN, uma parcela das redes vai precisar de
/// TURN próprio com credenciais temporárias do servidor (etapa do
/// deploy, ver docs/webrtc-23.md); até lá, essas redes caem no
/// fallback WebSocket.
const STUN_URL: &str = "stun:stun.l.google.com:19302";

/// Fragmentação de mensagens dos data channels.
///
/// O teto negociado do SCTP (`a=max-message-size`) pode ser bem
/// menor que o esperado: no navegador do Natan, sub-frames de
/// arquivo de 64 KB + header e keyframes de tiles a 1920 estouravam
/// com "outbound packet larger than maximum message size", e cada
/// falha derrubava o canal pro fallback em loop. A crate expõe o
/// teto via `PeerConnection::sctp().max_message_size()` — lemos e
/// logamos — mas fragmentamos sempre em pedaços conservadores de
/// até 16 KB no total, seguros em qualquer navegador, com
/// remontagem no receptor. O protocolo interno (tiles 16B,
/// arquivos header 16B + hash) não muda: a fragmentação é uma
/// camada por baixo dele, só nos data channels; o fallback
/// WebSocket continua sem fragmentação.
///
/// Formato do fragmento (10 bytes de cabeçalho + dados):
///   [0..4]  magic "ORBF"
///   [4]     versão = 1
///   [5]     flags: bit0 = último fragmento, bit1 = mensagem de texto
///   [6..10] id da mensagem (u32 BE, sequencial por sessão)
/// Mensagem sem o magic é entregue crua (peer antigo). O envio
/// fragmentado só acontece se o outro lado anunciou suporte na
/// sinalização (`"frag": true` na offer/answer); sem anúncio,
/// mensagem acima do teto não é tentada — cai pro fallback uma
/// vez, sem loop.
const FRAG_MAGIC: &[u8; 4] = b"ORBF";
const FRAG_HEADER: usize = 10;
const FRAG_MAX_MESSAGE: usize = 16 * 1024;
const FRAG_FLAG_LAST: u8 = 0b01;
const FRAG_FLAG_TEXT: u8 = 0b10;
/// Teto de remontagem: keyframe 1920 e chunk de arquivo de 256 KB
/// cabem com folga; acima disso é peer quebrado/malicioso.
const FRAG_MAX_REASSEMBLED: usize = 8 * 1024 * 1024;

fn fragment_payload(id: u32, payload: &[u8], is_text: bool, max_message: usize) -> Vec<Vec<u8>> {
    let chunk = max_message.saturating_sub(FRAG_HEADER).max(1);
    let parts: Vec<&[u8]> = if payload.is_empty() {
        vec![&[][..]]
    } else {
        payload.chunks(chunk).collect()
    };
    let last = parts.len() - 1;
    parts
        .into_iter()
        .enumerate()
        .map(|(i, part)| {
            let mut out = Vec::with_capacity(FRAG_HEADER + part.len());
            out.extend_from_slice(FRAG_MAGIC);
            out.push(1);
            let mut flags = if is_text { FRAG_FLAG_TEXT } else { 0 };
            if i == last {
                flags |= FRAG_FLAG_LAST;
            }
            out.push(flags);
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(part);
            out
        })
        .collect()
}

/// Remontagem no receptor. Canais são ordenados e cada um tem um
/// único remetente serializado, então os fragmentos de uma
/// mensagem chegam em sequência; o id protege contra resto de uma
/// mensagem abandonada (ex.: canal caiu no meio).
#[derive(Default)]
struct Reassembler {
    id: Option<u32>,
    buf: Vec<u8>,
    is_text: bool,
}

impl Reassembler {
    /// `Some((dados, é_texto))` = mensagem completa (fragmentada
    /// remontada ou crua de peer antigo); `None` = aguardando
    /// fragmentos.
    fn push(&mut self, data: &[u8], is_string: bool) -> Option<(Vec<u8>, bool)> {
        let is_fragment = data.len() >= FRAG_HEADER
            && &data[0..4] == FRAG_MAGIC
            && data[4] == 1;
        if !is_fragment {
            self.id = None;
            self.buf.clear();
            return Some((data.to_vec(), is_string));
        }
        let flags = data[5];
        let id = u32::from_be_bytes([data[6], data[7], data[8], data[9]]);
        if self.id != Some(id) {
            self.id = Some(id);
            self.buf.clear();
            self.is_text = flags & FRAG_FLAG_TEXT != 0;
        }
        self.buf.extend_from_slice(&data[FRAG_HEADER..]);
        if self.buf.len() > FRAG_MAX_REASSEMBLED {
            eprintln!(
                "[webrtc] remontagem estourou {} bytes; descartando mensagem {}",
                FRAG_MAX_REASSEMBLED, id
            );
            self.id = None;
            self.buf.clear();
            return None;
        }
        if flags & FRAG_FLAG_LAST == 0 {
            return None;
        }
        self.id = None;
        Some((std::mem::take(&mut self.buf), self.is_text))
    }
}

/// WebRTC é o padrão. Opt-out de diagnóstico: `ORBITA_WEBRTC=0`
/// (também aceita `false`/`off`) volta ao WebSocket puro.
pub fn enabled() -> bool {
    !matches!(
        std::env::var("ORBITA_WEBRTC").as_deref(),
        Ok("0") | Ok("false") | Ok("off")
    )
}

enum SignalMsg {
    Signal(serde_json::Value),
    Close,
}

type InputCallback = Arc<dyn Fn(ServerMessage) + Send + Sync>;

/// Eventos do data channel `files`, no mesmo protocolo do canal
/// WebSocket dedicado (JSON de controle + frames binários de chunk
/// com header de 16 bytes): quem trata não precisa saber o
/// transporte, só por onde responder.
pub enum FileChannelEvent {
    Text(String),
    Binary(Vec<u8>),
    /// Canal direto caiu: transferência que estava nele deve ser
    /// limpa para o reenvio (pendente do client) não esbarrar em
    /// "outra transferência em andamento".
    Closed,
}

type FileCallback = Arc<dyn Fn(FileChannelEvent) + Send + Sync>;

/// Saída do canal `files`: texto e binário na mesma fila para
/// preservar a ordem (ex.: chunks antes do FILE_TRANSFER_COMPLETE).
enum FileOut {
    Text(String),
    Binary(Vec<u8>),
}

/// Estado compartilhado entre o handler de eventos, a tarefa de
/// sinalização e a thread de captura.
struct Shared {
    session_id: String,
    commands: mpsc::Sender<AgentCommand>,
    on_input: InputCallback,
    on_file: FileCallback,
    force_keyframe: Arc<AtomicBool>,
    tiles_open: AtomicBool,
    tiles_channel: Mutex<Option<Arc<dyn DataChannel>>>,
    files_open: AtomicBool,
    files_channel: Mutex<Option<Arc<dyn DataChannel>>>,
    frames_sent: AtomicU64,
    bytes_sent: AtomicU64,
    frames_dropped: AtomicU64,
    /// Outro lado anunciou remontagem na sinalização.
    frag_peer: AtomicBool,
    /// Teto negociado do SCTP (0 = ainda não lido/ilimitado).
    max_message_size: AtomicU64,
    next_frag_id: AtomicU64,
    /// Falha de tamanho já aconteceu: canal não reabre sozinho
    /// nesta sessão (sem loop de fallback/restart).
    tiles_broken: AtomicBool,
    files_broken: AtomicBool,
}

impl Shared {
    /// Tamanho máximo de cada fragmento: conservador (16 KB) e
    /// nunca acima do teto negociado, se ele for menor.
    fn frag_max_message(&self) -> usize {
        let negotiated = self.max_message_size.load(Ordering::Relaxed) as usize;
        if negotiated > FRAG_HEADER && negotiated < FRAG_MAX_MESSAGE {
            negotiated
        } else {
            FRAG_MAX_MESSAGE
        }
    }

    fn next_frag_id(&self) -> u32 {
        self.next_frag_id.fetch_add(1, Ordering::Relaxed) as u32
    }
}

impl Shared {
    fn send_signal(&self, signal: serde_json::Value) {
        let message = AgentMessage::WebRtcSignal {
            remote_session_id: self.session_id.clone(),
            signal,
        };
        let _ = self.commands.try_send(AgentCommand::Message(message));
    }

    /// Canal de tiles caiu/fechou: captura volta ao WebSocket e
    /// força keyframe para recompor a tela do client.
    fn tiles_down(&self) {
        if self.tiles_open.swap(false, Ordering::Relaxed) {
            eprintln!("[webrtc] canal de tiles caiu; voltando ao WebSocket");
            self.force_keyframe.store(true, Ordering::Relaxed);
        }
    }

    /// Canal de arquivos caiu/fechou: avisa quem trata arquivos para
    /// limpar a transferência que estava no canal direto.
    /// Falha definitiva de envio (ex.: tamanho): além de cair pro
    /// fallback, marca o canal como quebrado nesta sessão para o
    /// ICE restart não reabrir e falhar de novo em loop.
    fn tiles_broken_down(&self) {
        self.tiles_broken.store(true, Ordering::Relaxed);
        self.tiles_down();
    }

    fn files_broken_down(&self) {
        self.files_broken.store(true, Ordering::Relaxed);
        self.files_down();
    }

    fn files_down(&self) {
        if self.files_open.swap(false, Ordering::Relaxed) {
            eprintln!("[webrtc] canal de arquivos caiu; arquivos voltam ao WebSocket");
            (self.on_file)(FileChannelEvent::Closed);
        }
    }
}

struct SessionHandler {
    shared: Arc<Shared>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for SessionHandler {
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
        match state {
            RTCPeerConnectionState::Connected => {
                // Pós ICE restart os canais continuam os mesmos e o
                // OnOpen não dispara de novo: religa as flags a
                // partir do estado real dos canais.
                let shared = self.shared.clone();
                tokio::spawn(async move {
                    let tiles = shared.tiles_channel.lock().unwrap().clone();
                    if let Some(channel) = tiles {
                        if channel.ready_state().await == Ok(RTCDataChannelState::Open)
                            && !shared.tiles_broken.load(Ordering::Relaxed)
                            && !shared.tiles_open.swap(true, Ordering::Relaxed)
                        {
                            eprintln!("[webrtc] canal de tiles de volta (P2P retomado)");
                            shared.force_keyframe.store(true, Ordering::Relaxed);
                        }
                    }
                    let files = shared.files_channel.lock().unwrap().clone();
                    if let Some(channel) = files {
                        if channel.ready_state().await == Ok(RTCDataChannelState::Open)
                            && !shared.files_broken.load(Ordering::Relaxed)
                        {
                            shared.files_open.store(true, Ordering::Relaxed);
                        }
                    }
                });
            }
            RTCPeerConnectionState::Disconnected => {
                // Pode ser suspensão/troca de rede: tiles voltam ao
                // WebSocket já (tela não espera), mas o canal de
                // arquivos só é dado como caído no Failed/Closed —
                // o ICE restart do client pode retomar o mesmo peer.
                self.shared.tiles_down();
            }
            RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed => {
                self.shared.tiles_down();
                self.shared.files_down();
            }
            _ => {}
        }
    }

    async fn on_data_channel(&self, data_channel: Arc<dyn DataChannel>) {
        let shared = self.shared.clone();
        tokio::spawn(async move {
            let mut reassembler = Reassembler::default();
            let label = data_channel.label().await.unwrap_or_default();
            eprintln!("[webrtc] data channel recebido: {label}");
            while let Some(event) = data_channel.poll().await {
                match event {
                    DataChannelEvent::OnOpen => {
                        eprintln!("[webrtc] data channel aberto: {label}");
                        match label.as_str() {
                            "tiles" => {
                                *shared.tiles_channel.lock().unwrap() =
                                    Some(data_channel.clone());
                                if shared.tiles_broken.load(Ordering::Relaxed) {
                                    eprintln!("[webrtc] canal de tiles reabriu, mas segue no WebSocket (falha de envio anterior)");
                                } else {
                                shared.tiles_open.store(true, Ordering::Relaxed);
                                // A tela do client foi pintada pelo
                                // caminho WS até aqui; keyframe
                                // completo garante a transição sem
                                // tile faltando.
                                shared.force_keyframe.store(true, Ordering::Relaxed);
                                }
                            }
                            "files" => {
                                *shared.files_channel.lock().unwrap() =
                                    Some(data_channel.clone());
                                if !shared.files_broken.load(Ordering::Relaxed) {
                                    shared.files_open.store(true, Ordering::Relaxed);
                                }
                            }
                            _ => {}
                        }
                    }
                    DataChannelEvent::OnMessage(message) => {
                        // Remonta fragmentos (arquivos client→agent e
                        // input grande); mensagem crua de peer antigo
                        // passa direto.
                        let Some((data, is_text)) =
                            reassembler.push(&message.data, message.is_string)
                        else {
                            continue;
                        };
                        match label.as_str() {
                            "input" if is_text => {
                                if let Ok(text) = std::str::from_utf8(&data) {
                                    if let Ok(parsed) = parse_server_message(text) {
                                        (shared.on_input)(parsed);
                                    }
                                }
                            }
                            "files" => {
                                if is_text {
                                    if let Ok(text) = std::str::from_utf8(&data) {
                                        (shared.on_file)(FileChannelEvent::Text(
                                            text.to_string(),
                                        ));
                                    }
                                } else {
                                    (shared.on_file)(FileChannelEvent::Binary(data));
                                }
                            }
                            _ => {}
                        }
                    }
                    DataChannelEvent::OnClose => {
                        eprintln!("[webrtc] data channel fechado: {label}");
                        match label.as_str() {
                            "tiles" => shared.tiles_down(),
                            "files" => shared.files_down(),
                            _ => {}
                        }
                        break;
                    }
                    _ => {}
                }
            }
        });
    }
}

/// Handle do WebRTC de uma sessão. A thread de captura pergunta
/// `tiles_open()` e entrega frames com `try_send_frame`; arquivos
/// usam `files_open()`/`send_file_*`; a sinalização entra por
/// `handle_signal`.
pub struct WebRtcSession {
    shared: Arc<Shared>,
    signal_tx: mpsc::Sender<SignalMsg>,
    frame_tx: mpsc::Sender<Vec<u8>>,
    file_tx: mpsc::Sender<FileOut>,
}

impl WebRtcSession {
    pub fn start(
        session_id: String,
        commands: mpsc::Sender<AgentCommand>,
        on_input: InputCallback,
        on_file: FileCallback,
        force_keyframe: Arc<AtomicBool>,
    ) -> Arc<Self> {
        let shared = Arc::new(Shared {
            session_id,
            commands,
            on_input,
            on_file,
            force_keyframe,
            tiles_open: AtomicBool::new(false),
            tiles_channel: Mutex::new(None),
            files_open: AtomicBool::new(false),
            files_channel: Mutex::new(None),
            frames_sent: AtomicU64::new(0),
            bytes_sent: AtomicU64::new(0),
            frames_dropped: AtomicU64::new(0),
            frag_peer: AtomicBool::new(false),
            max_message_size: AtomicU64::new(0),
            next_frag_id: AtomicU64::new(1),
            tiles_broken: AtomicBool::new(false),
            files_broken: AtomicBool::new(false),
        });
        let (signal_tx, signal_rx) = mpsc::channel::<SignalMsg>(64);
        // Fila curta de frames: rede atrás do ritmo descarta frame
        // (a captura não confirma os hashes e reenvia), nunca
        // enfileira vídeo velho — mesma regra do caminho WS. Dois
        // lugares bastam pra absorver jitter; mais que isso vira
        // latência de vídeo velho em cena pesada (~90 KB/frame).
        let (frame_tx, frame_rx) = mpsc::channel::<Vec<u8>>(2);
        // Fila de arquivos: sub-frames de até 64 KB no canal direto
        // (fragmentados em ≤16 KB no envio). 16 lugares ≈ 1 MB de
        // backpressure; o stream de saída espera vaga em vez de
        // acumular o arquivo.
        let (file_tx, file_rx) = mpsc::channel::<FileOut>(16);
        tokio::spawn(run_signaling(shared.clone(), signal_rx));
        tokio::spawn(run_frame_sender(shared.clone(), frame_rx));
        tokio::spawn(run_file_sender(shared.clone(), file_rx));
        tokio::spawn(run_metrics(shared.clone()));
        eprintln!("[webrtc] armado para a sessão (aguardando offer)");
        Arc::new(Self {
            shared,
            signal_tx,
            frame_tx,
            file_tx,
        })
    }

    pub fn handle_signal(&self, signal: serde_json::Value) {
        let _ = self.signal_tx.try_send(SignalMsg::Signal(signal));
    }

    pub fn tiles_open(&self) -> bool {
        self.shared.tiles_open.load(Ordering::Relaxed)
    }

    pub fn files_open(&self) -> bool {
        self.shared.files_open.load(Ordering::Relaxed)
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

    /// Texto de controle de arquivos pelo canal direto. `false` =
    /// canal fechado: quem chama cai pro WebSocket. Se a fila
    /// estiver cheia de chunks, espera numa thread separada para
    /// não perder a ordem (ex.: COMPLETE depois dos chunks) nem
    /// bloquear quem chamou.
    pub fn send_file_text(&self, text: String) -> bool {
        if !self.files_open() {
            return false;
        }
        match self.file_tx.try_send(FileOut::Text(text)) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(FileOut::Text(text))) => {
                let file_tx = self.file_tx.clone();
                let shared = self.shared.clone();
                std::thread::spawn(move || {
                    for _ in 0..300 {
                        if !shared.files_open.load(Ordering::Relaxed) {
                            return;
                        }
                        match file_tx.try_send(FileOut::Text(text.clone())) {
                            Ok(()) => return,
                            Err(mpsc::error::TrySendError::Closed(_)) => return,
                            Err(_) => std::thread::sleep(std::time::Duration::from_millis(100)),
                        }
                    }
                });
                true
            }
            Err(_) => false,
        }
    }

    /// Chunk binário pelo canal direto, com backpressure: espera
    /// vaga na fila (chamado da thread de stream de saída).
    /// `false` = canal caiu no meio: o stream aborta e o outro lado
    /// reenvia pelo caminho que estiver vivo.
    pub fn send_file_binary_blocking(&self, payload: Vec<u8>) -> bool {
        // Reserva um lugar da fila para a mensagem de controle que
        // vem depois dos chunks (COMPLETE/CANCEL).
        loop {
            if !self.files_open() {
                return false;
            }
            if self.file_tx.capacity() >= 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        self.file_tx.try_send(FileOut::Binary(payload)).is_ok()
    }

    pub fn shutdown(&self) {
        self.shared.tiles_open.store(false, Ordering::Relaxed);
        self.shared.files_open.store(false, Ordering::Relaxed);
        let _ = self.signal_tx.try_send(SignalMsg::Close);
    }
}

/// Tarefa única de sinalização: processa offer/ICE em ordem, sem
/// corrida entre mensagens.
///
/// Offer com `restart: true` é ICE restart do client (suspensão/
/// troca de rede): reaproveita o mesmo peer e os mesmos canais.
/// Offer sem restart é peer novo (primeira conexão ou client que
/// descartou o peer antigo): fecha o anterior e começa do zero —
/// os canais antigos são dados como caídos para limpar o estado
/// (tiles voltam ao WS, transferência direta é limpa).
async fn run_signaling(shared: Arc<Shared>, mut signal_rx: mpsc::Receiver<SignalMsg>) {
    let mut peer: Option<Arc<dyn PeerConnection>> = None;
    let mut pending_candidates: Vec<RTCIceCandidateInit> = Vec::new();
    while let Some(message) = signal_rx.recv().await {
        match message {
            SignalMsg::Close => break,
            SignalMsg::Signal(signal) => {
                match signal.get("kind").and_then(|k| k.as_str()) {
                    Some("offer") => {
                        let description = signal.get("description").cloned();
                        let offer: Option<RTCSessionDescription> =
                            description.and_then(|d| serde_json::from_value(d).ok());
                        let Some(offer) = offer else {
                            eprintln!("[webrtc] offer inválida, ignorando");
                            continue;
                        };
                        let restart = signal
                            .get("restart")
                            .and_then(|r| r.as_bool())
                            .unwrap_or(false);
                        let frag = signal
                            .get("frag")
                            .and_then(|f| f.as_bool())
                            .unwrap_or(false);
                        shared.frag_peer.store(frag, Ordering::Relaxed);
                        if !frag {
                            eprintln!("[webrtc] client sem fragmentação anunciada; mensagens acima do teto caem pro WebSocket");
                        }
                        let pc = if restart && peer.is_some() {
                            eprintln!("[webrtc] offer de ICE restart recebida");
                            peer.clone().unwrap()
                        } else {
                            if restart {
                                eprintln!("[webrtc] restart sem peer existente; criando peer novo");
                            }
                            if let Some(old) = peer.take() {
                                eprintln!("[webrtc] offer nova: fechando peer anterior");
                                shared.tiles_down();
                                shared.files_down();
                                *shared.tiles_channel.lock().unwrap() = None;
                                *shared.files_channel.lock().unwrap() = None;
                                let _ = old.close().await;
                            }
                            match build_peer(&shared).await {
                                Ok(pc) => Arc::new(pc) as Arc<dyn PeerConnection>,
                                Err(error) => {
                                    eprintln!("[webrtc] não foi possível criar o peer: {error}");
                                    continue;
                                }
                            }
                        };
                        if let Some(sctp) = pc.sctp().await {
                            if let Ok(max) = sctp.max_message_size().await {
                                shared.max_message_size.store(max as u64, Ordering::Relaxed);
                                eprintln!("[webrtc] max-message-size negociado: {max} bytes (fragmentos de até {} bytes)", shared.frag_max_message());
                            }
                        }
                        if let Err(error) = pc.set_remote_description(offer).await {
                            eprintln!("[webrtc] set_remote_description falhou: {error}");
                            continue;
                        }
                        for candidate in pending_candidates.drain(..) {
                            let _ = pc.add_ice_candidate(candidate).await;
                        }
                        match pc.create_answer(None).await {
                            Ok(answer) => {
                                if let Err(error) = pc.set_local_description(answer.clone()).await
                                {
                                    eprintln!("[webrtc] set_local_description falhou: {error}");
                                    continue;
                                }
                                if let Ok(value) = serde_json::to_value(&answer) {
                                    shared.send_signal(serde_json::json!({
                                        "kind": "answer",
                                        "frag": true,
                                        "description": value,
                                    }));
                                    eprintln!("[webrtc] answer enviada");
                                }
                                peer = Some(pc);
                            }
                            Err(error) => {
                                eprintln!("[webrtc] create_answer falhou: {error}");
                            }
                        }
                    }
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
    eprintln!("[webrtc] encerrado");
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
        .with_handler(Arc::new(SessionHandler {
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

/// Envia uma mensagem (possivelmente fragmentada) por um canal.
/// Sem anúncio de fragmentação do outro lado, mensagem acima do
/// teto nem é tentada: erro claro em vez de estourar o SCTP.
async fn send_message(
    shared: &Shared,
    channel: &Arc<dyn DataChannel>,
    payload: &[u8],
    is_text: bool,
) -> Result<(), String> {
    let max = shared.frag_max_message();
    if !shared.frag_peer.load(Ordering::Relaxed) {
        if payload.len() > max {
            return Err(format!(
                "mensagem de {} bytes acima do teto de {} sem fragmentação anunciada pelo client",
                payload.len(),
                max
            ));
        }
        // Peer antigo: cru, como antes.
        let result = if is_text {
            channel
                .send_text(std::str::from_utf8(payload).unwrap_or_default())
                .await
        } else {
            channel.send(BytesMut::from(payload)).await
        };
        return result.map_err(|e| e.to_string());
    }
    let id = shared.next_frag_id();
    for fragment in fragment_payload(id, payload, is_text, max) {
        channel
            .send(BytesMut::from(&fragment[..]))
            .await
            .map_err(|e| format!("{e} (fragmento de {} bytes, teto {max})", fragment.len()))?;
    }
    Ok(())
}

/// Envia os frames da fila pelo canal `tiles`, em ordem, em
/// fragmentos de até 16 KB. Falha de envio fecha o caminho P2P
/// nesta sessão (fallback WS, sem loop) e força keyframe.
async fn run_frame_sender(shared: Arc<Shared>, mut frame_rx: mpsc::Receiver<Vec<u8>>) {
    while let Some(payload) = frame_rx.recv().await {
        let channel = shared.tiles_channel.lock().unwrap().clone();
        let Some(channel) = channel else {
            shared.frames_dropped.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        let len = payload.len() as u64;
        match send_message(&shared, &channel, &payload, false).await {
            Ok(()) => {
                shared.frames_sent.fetch_add(1, Ordering::Relaxed);
                shared.bytes_sent.fetch_add(len, Ordering::Relaxed);
            }
            Err(error) => {
                eprintln!(
                    "[webrtc] envio de frame de {len} bytes falhou ({error}); tiles seguem no WebSocket nesta sessão"
                );
                shared.tiles_broken_down();
                shared.frames_dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// Envia texto/chunks de arquivo pelo canal `files`, em ordem.
/// Falha de envio dá o canal como caído: quem trata arquivos limpa
/// a transferência direta e o reenvio segue pelo WebSocket.
async fn run_file_sender(shared: Arc<Shared>, mut file_rx: mpsc::Receiver<FileOut>) {
    while let Some(message) = file_rx.recv().await {
        let channel = shared.files_channel.lock().unwrap().clone();
        let Some(channel) = channel else {
            continue;
        };
        let (payload, is_text): (&[u8], bool) = match &message {
            FileOut::Text(text) => (text.as_bytes(), true),
            FileOut::Binary(payload) => (payload, false),
        };
        if let Err(error) = send_message(&shared, &channel, payload, is_text).await {
            eprintln!(
                "[webrtc] envio de arquivo de {} bytes falhou ({error}); arquivos seguem no WebSocket nesta sessão",
                payload.len()
            );
            shared.files_broken_down();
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

#[cfg(test)]
mod frag_tests {
    use super::*;

    fn roundtrip(payload: &[u8], is_text: bool) -> (Vec<u8>, bool) {
        let mut reassembler = Reassembler::default();
        let fragments = fragment_payload(7, payload, is_text, FRAG_MAX_MESSAGE);
        assert!(fragments.iter().all(|f| f.len() <= FRAG_MAX_MESSAGE));
        let mut out = None;
        for fragment in &fragments {
            out = reassembler.push(fragment, false);
        }
        out.expect("mensagem completa")
    }

    #[test]
    fn keyframe_grande_fragmenta_e_remonta() {
        let payload = vec![0xABu8; 300 * 1024];
        let (data, is_text) = roundtrip(&payload, false);
        assert_eq!(data, payload);
        assert!(!is_text);
    }

    #[test]
    fn subframe_de_arquivo_64k_mais_header() {
        let payload = vec![0xCDu8; 64 * 1024 + 16];
        let (data, _) = roundtrip(&payload, false);
        assert_eq!(data, payload);
    }

    #[test]
    fn texto_e_vazio() {
        let (data, is_text) = roundtrip(b"{\"type\":\"PING\"}", true);
        assert_eq!(data, b"{\"type\":\"PING\"}");
        assert!(is_text);
        let (data, _) = roundtrip(&[], false);
        assert!(data.is_empty());
    }

    #[test]
    fn mensagem_crua_de_peer_antigo_passa() {
        let mut reassembler = Reassembler::default();
        let (data, is_text) = reassembler.push(b"hello", true).unwrap();
        assert_eq!(data, b"hello");
        assert!(is_text);
    }

    #[test]
    fn teto_menor_que_16k_respeitado() {
        let payload = vec![1u8; 50_000];
        let fragments = fragment_payload(1, &payload, false, 4096);
        assert!(fragments.iter().all(|f| f.len() <= 4096));
    }
}
