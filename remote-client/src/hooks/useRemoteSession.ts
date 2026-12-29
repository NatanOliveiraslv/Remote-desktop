import { useEffect, useRef, useState } from "react";
import type { RefObject } from "react";
import { API_BASE, expireSession } from "../api/http";
import { requestWsTicket } from "../api/wsTicket";
import { paintTilesToCanvas, parseTileFrame } from "../utils/tileFrame";
import { DcReassembler, FRAG_MAX_MESSAGE, sendFragmented } from "../utils/dcFragment";
import {
  clearRecoverableSession,
  saveRecoverableSession,
} from "../utils/sessionRecovery";
import type { RecoverableSession } from "../utils/sessionRecovery";

// Janela usada para calcular o FPS exibido ao vivo. O agent manda um
// frame vazio (0 tiles) no ritmo da captura quando a tela está
// estática, então o número é a taxa real de captura/atualização —
// antes, tela parada derrubava o FPS pra 2–3 sem problema nenhum.
const FPS_WINDOW_MS = 1000;
// Keepalive: sem tráfego, navegadores móveis/proxies derrubam o
// WebSocket ocioso em segundos (ex.: com o seletor de arquivos aberto).
const KEEPALIVE_MS = 20_000;
// Reconexão automática após queda inesperada: o servidor segura a
// sessão por um período de graça aguardando o RECONNECT.
const RECONNECT_WINDOW_MS = 90_000;
// WebRTC (#23): caminho padrão da sessão. Tiles/input/arquivos vão
// P2P por data channel quando ele abre; até lá — e se o ICE falhar
// ou cair — o WebSocket carrega tudo (fallback automático, sem
// pedir PIN de novo). Opt-out de diagnóstico: ?webrtc=0 na URL ou
// localStorage orbita-webrtc=0 (no agent, ORBITA_WEBRTC=0).
const WEBRTC_FALLBACK_TIMEOUT_MS = 10_000;
const WEBRTC_STUN_URL = "stun:stun.l.google.com:19302";
// ICE restart: tentativas por episódio de queda (o contador zera
// quando o canal de tiles volta a abrir). Depois disso, a sessão
// segue no WebSocket — que já estava carregando tudo.
const WEBRTC_MAX_RESTARTS = 3;

function webrtcEnabled(): boolean {
  try {
    return (
      new URLSearchParams(window.location.search).get("webrtc") !== "0" &&
      window.localStorage.getItem("orbita-webrtc") !== "0"
    );
  } catch {
    return true;
  }
}

export type Transport = "websocket" | "webrtc";

export type ConnectionStatus =
  | "disconnected"
  | "connecting"
  | "connected"
  | "error";

type ServerMessage = {
  type?: string;
  // Código tipado de erro (ex.: RECONNECT_REFUSED): distingue uma
  // recusa definitiva de um ERROR transitório sem depender do texto.
  code?: string;
  message?: string;
  remoteSessionId?: string;
  computerId?: string;
  screenWidth?: number;
  screenHeight?: number;
  // Sinalização WebRTC (#23): offer/answer/ICE, opaco pro hook.
  signal?: {
    kind?: string;
    // Agent anuncia remontagem de fragmentos (dcFragment).
    frag?: boolean;
    // Agent tenta a track de vídeo H.264 (#34); o <video> só
    // aparece quando frame chegar de verdade (ontrack/playing).
    video?: boolean;
    description?: RTCSessionDescriptionInit;
    candidate?: RTCIceCandidateInit | null;
  };
};

// Mensagens de erro do servidor, traduzidas para exibir ao usuário.
const SERVER_ERRORS: Record<string, string> = {
  "Computer offline": "O computador está offline.",
  "Computer already has an active session": "Este computador já está em uso em outra sessão.",
  "Agent disconnected": "O computador foi desconectado.",
  "Invalid or inactive remote session": "A sessão remota não está mais ativa.",
  "Failed to initiate remote session": "Não foi possível iniciar a sessão remota.",
  "Access denied": "Você não tem permissão para acessar este computador.",
  "Invalid unattended PIN": "PIN incorreto.",
  "Connection rejected by remote user or timed out": "Conexão recusada ou tempo de aprovação esgotado.",
  "Too many rejected or failed attempts. Try again later.": "Muitas tentativas recusadas ou PINs inválidos. Tente novamente mais tarde.",
  "User not authorized for this computer": "Seu usuário não está autorizado neste computador.",
  "Session closed due to inactivity": "Sessão encerrada por inatividade.",
  "Session ended by remote host": "Sessão encerrada pelo computador remoto.",
};

function translateServerError(message?: string): string {
  if (!message) return "Não foi possível conectar ao computador.";
  return SERVER_ERRORS[message] ?? message;
}

export interface RemoteSessionState {
  status: ConnectionStatus;
  statusMessage: string;
  // Código tipado do último erro terminal (ex.: PIN_INCORRECT),
  // para a tela reagir (reabrir o modal de PIN) sem ler o texto.
  errorCode: string | null;
  remoteSessionId: string | null;
  hasFrame: boolean;
  canvasRef: RefObject<HTMLCanvasElement | null>;
  // Track de vídeo H.264 (#34): elemento <video> e se ele é quem
  // está mostrando a tela agora (false = canvas de tiles).
  videoRef: RefObject<HTMLVideoElement | null>;
  videoActive: boolean;
  remoteScreenWidth: number | null;
  remoteScreenHeight: number | null;
  // Quadros apresentados no último segundo (tiles pintados ou
  // frames de vídeo apresentados pelo decoder) — inclusive com a
  // tela parada, quando o agent só manda frame de manutenção e o
  // número fica em 1–2 por desenho. Latência: nos tiles, tempo
  // entre a captura no Agent e a chegada aqui (timestamp do
  // quadro); no vídeo, RTT do par ICE selecionado (getStats),
  // porque a track não carrega timestamp nosso. `null` enquanto
  // nenhuma medição chegou ainda.
  fps: number;
  latencyMs: number | null;
  // Transporte carregando tiles/input agora: WebSocket (fallback)
  // ou WebRTC P2P (#23).
  transport: Transport;
  // Canal direto de arquivos quando aberto (null = arquivos pelo
  // WebSocket dedicado). Quem transfere decide o transporte na
  // hora do envio e responde pelo mesmo canal do pedido.
  filesChannel: RTCDataChannel | null;
  // Agent anunciou fragmentação: arquivos/input pelo canal direto
  // vão em fragmentos de até 16 KB (teto do SCTP pode ser menor).
  filesFragmentation: boolean;
  socketRef: RefObject<WebSocket | null>;
  // Envia controle/input pelo data channel quando aberto, senão WS.
  sendControl: (message: Record<string, unknown>) => void;
  connect: (computerId: string, pin?: string, computerName?: string) => Promise<void>;
  // Retoma uma sessão salva antes de um recarregamento da página
  // (aba descartada pelo navegador móvel), sem novo consentimento.
  resumeSession: (saved: RecoverableSession) => Promise<void>;
  disconnect: () => void;
}

export function useRemoteSession(): RemoteSessionState {
  const [status, setStatus] = useState<ConnectionStatus>("disconnected");
  const [statusMessage, setStatusMessage] = useState("");
  const [errorCode, setErrorCode] = useState<string | null>(null);
  const [remoteSessionId, setRemoteSessionId] = useState<string | null>(null);
  const [hasFrame, setHasFrame] = useState(false);
  const [remoteScreenWidth, setRemoteScreenWidth] = useState<number | null>(
    null
  );
  const [remoteScreenHeight, setRemoteScreenHeight] = useState<number | null>(
    null
  );
  const [fps, setFps] = useState(0);
  const [latencyMs, setLatencyMs] = useState<number | null>(null);
  const [transport, setTransport] = useState<Transport>("websocket");
  const [filesChannel, setFilesChannel] = useState<RTCDataChannel | null>(null);
  const [videoActive, setVideoActive] = useState(false);
  const [filesFragmentation, setFilesFragmentation] = useState(false);

  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const videoRef = useRef<HTMLVideoElement | null>(null);
  const videoActiveRef = useRef(false);
  const lastVideoFrameAtRef = useRef(0);
  const lastTileAtRef = useRef(0);
  // Pintura de frames limitada: no máximo um frame pintando e um
  // pendente (o mais recente). Antes era uma fila sem limite: ao
  // retomar de uma suspensão no celular, os frames acumulados
  // estouravam a memória e o navegador recarregava a página.
  // Frame descartado pode conter tiles sujos: nesse caso pedimos
  // um keyframe completo para recompor a imagem.
  const paintingRef = useRef(false);
  const pendingFrameRef = useRef<import("../utils/tileFrame").TileFrame | null>(null);
  const droppedTilesRef = useRef(false);
  const hasFrameRef = useRef(false);
  const lastStatsAtRef = useRef(0);
  const lastKeyframeRequestAtRef = useRef(0);
  // Instante (Date.now) de cada quadro recebido no último segundo.
  const frameTimestampsRef = useRef<number[]>([]);
  const socketRef = useRef<WebSocket | null>(null);
  // Cada conexão ganha um número; se outra começar (ou o usuário cancelar)
  // enquanto esta espera o ticket, ela é descartada.
  const attemptRef = useRef(0);
  // Para reconectar na mesma sessão após queda (ex.: página suspensa
  // no celular): guarda sessão/computador e até quando tentar.
  const sessionRef = useRef<{ remoteSessionId: string; computerId: string } | null>(null);
  // Nome/dimensões da sessão ativa, para persistir a recuperação
  // após reload (sessionStorage) e retomar direto na tela da sessão.
  const computerNameRef = useRef("");
  const screenSizeRef = useRef<{ width: number; height: number } | null>(null);

  // Persiste o mínimo para retomar a sessão se a página recarregar
  // (aba suspensa descartada no celular). savedAt é atualizado
  // periodicamente enquanto conectado: ele marca o último instante
  // em que a página estava viva, referência da janela de graça.
  function persistRecovery() {
    const session = sessionRef.current;
    if (!session || userDisconnectedRef.current) return;
    saveRecoverableSession({
      remoteSessionId: session.remoteSessionId,
      computerId: session.computerId,
      computerName: computerNameRef.current,
      screenWidth: screenSizeRef.current?.width,
      screenHeight: screenSizeRef.current?.height,
      savedAt: Date.now(),
    });
  }
  // Última mensagem recebida: com a tela transmitindo, silêncio longo
  // = socket meio-aberto (página suspensa no celular).
  const lastMessageAtRef = useRef(0);
  const staleProbeRef = useRef<number | null>(null);
  const userDisconnectedRef = useRef(false);
  // WebRTC (#23): peer e canais da sessão atual.
  const peerRef = useRef<RTCPeerConnection | null>(null);
  const tilesChannelRef = useRef<RTCDataChannel | null>(null);
  const inputChannelRef = useRef<RTCDataChannel | null>(null);
  const filesChannelRef = useRef<RTCDataChannel | null>(null);
  const webrtcSessionRef = useRef<string | null>(null);
  const webrtcStatsTimerRef = useRef<number | null>(null);
  const webrtcStatsPeerRef = useRef<RTCPeerConnection | null>(null);
  // requestVideoFrameCallback disponível: FPS do vídeo vem dos
  // frames apresentados; sem ele, do delta de framesDecoded.
  const videoFrameCallbackRef = useRef(false);
  const lastDecodedFramesRef = useRef<{ count: number; at: number } | null>(null);
  const webrtcRestartTimerRef = useRef<number | null>(null);
  const webrtcRestartsRef = useRef(0);
  const webrtcSendSignalRef = useRef<((signal: Record<string, unknown>) => void) | null>(null);
  const pendingIceRef = useRef<RTCIceCandidateInit[]>([]);
  const agentFragRef = useRef(false);

  function closeWebRtc(reason: string) {
    if (webrtcStatsTimerRef.current !== null) {
      window.clearInterval(webrtcStatsTimerRef.current);
      webrtcStatsTimerRef.current = null;
    }
    webrtcStatsPeerRef.current = null;
    if (webrtcRestartTimerRef.current !== null) {
      window.clearTimeout(webrtcRestartTimerRef.current);
      webrtcRestartTimerRef.current = null;
    }
    tilesChannelRef.current = null;
    inputChannelRef.current = null;
    filesChannelRef.current = null;
    videoActiveRef.current = false;
    setVideoActive(false);
    if (videoRef.current) videoRef.current.srcObject = null;
    setFilesChannel(null);
    agentFragRef.current = false;
    setFilesFragmentation(false);
    webrtcSessionRef.current = null;
    webrtcSendSignalRef.current = null;
    pendingIceRef.current = [];
    const peer = peerRef.current;
    peerRef.current = null;
    if (peer && peer.connectionState !== "closed") {
      console.info("[webrtc] fechando peer:", reason);
      peer.close();
    }
    setTransport("websocket");
  }

  function sendControl(message: Record<string, unknown>) {
    const session = sessionRef.current;
    if (!session) return;
    const payload = JSON.stringify({ ...message, remoteSessionId: session.remoteSessionId });
    const input = inputChannelRef.current;
    if (input && input.readyState === "open") {
      try {
        if (agentFragRef.current) {
          sendFragmented(input, new TextEncoder().encode(payload), true);
        } else if (payload.length <= FRAG_MAX_MESSAGE) {
          input.send(payload);
        } else {
          // Sem fragmentação anunciada, texto grande (colar texto)
          // estouraria o teto do SCTP: vai pelo WebSocket.
          throw new Error("payload grande sem fragmentação");
        }
        return;
      } catch {
        // Cai pro WebSocket abaixo, sem derrubar o canal.
      }
    }
    const socket = socketRef.current;
    if (socket && socket.readyState === WebSocket.OPEN) {
      socket.send(payload);
    }
  }

  // ICE restart no mesmo peer (suspensão/troca de rede no celular):
  // nova offer com iceRestart, sinalizada pela sessão já autorizada.
  // Se o peer morreu de vez ou as tentativas acabaram, a sessão
  // segue no WebSocket — sem derrubar nada e sem novo PIN.
  async function attemptIceRestart(peer: RTCPeerConnection, remoteSessionId: string) {
    if (peerRef.current !== peer || userDisconnectedRef.current) return;
    if (sessionRef.current?.remoteSessionId !== remoteSessionId) return;
    if (webrtcRestartsRef.current >= WEBRTC_MAX_RESTARTS) {
      console.warn("[webrtc] tentativas de ICE restart esgotadas; seguindo no WebSocket");
      return;
    }
    const socket = socketRef.current;
    if (!socket || socket.readyState !== WebSocket.OPEN) {
      // Sem sinalização não há restart: quando o WebSocket voltar
      // (graça de 90s), o CONNECTION_ACCEPTED chama startWebRtc e
      // a recuperação acontece lá.
      console.info("[webrtc] ICE restart aguardando o WebSocket de sinalização");
      return;
    }
    webrtcRestartsRef.current++;
    console.info(
      "[webrtc] ICE restart, tentativa",
      webrtcRestartsRef.current,
      "de",
      WEBRTC_MAX_RESTARTS
    );
    try {
      const offer = await peer.createOffer({ iceRestart: true });
      if (peerRef.current !== peer) return;
      await peer.setLocalDescription(offer);
      webrtcSendSignalRef.current?.({
        kind: "offer",
        restart: true,
        frag: true,
        description: peer.localDescription,
      });
    } catch (error) {
      console.warn("[webrtc] ICE restart falhou; seguindo no WebSocket", error);
    }
  }

  function scheduleWebRtcRecovery(remoteSessionId: string, delayMs: number) {
    if (webrtcRestartTimerRef.current !== null) return;
    webrtcRestartTimerRef.current = window.setTimeout(() => {
      webrtcRestartTimerRef.current = null;
      if (userDisconnectedRef.current) return;
      if (sessionRef.current?.remoteSessionId !== remoteSessionId) return;
      // Canal "open" com peer disconnected/failed não é P2P vivo:
      // o readyState do canal não muda na queda do ICE.
      if (
        tilesChannelRef.current?.readyState === "open" &&
        peerRef.current?.connectionState === "connected"
      ) {
        return;
      }
      void startWebRtc(remoteSessionId);
    }, delayMs);
  }

  // Track de vídeo H.264 (#34): o agent manda a tela como vídeo
  // quando o encoder de hardware abre; até o primeiro frame
  // decodificado — e se a track falhar/cair — o canvas de tiles
  // continua mostrando a tela, sem novo PIN.
  function setVideoShowing(showing: boolean, reason: string) {
    if (videoActiveRef.current === showing) return;
    videoActiveRef.current = showing;
    setVideoActive(showing);
    console.info(
      showing
        ? "[webrtc] vídeo H.264 mostrando a tela"
        : `[webrtc] vídeo H.264 fora (${reason}); tela nos tiles`
    );
    if (showing) {
      hasFrameRef.current = true;
      setHasFrame(true);
      setTransport("webrtc");
      // Latência de captura não existe na track (sem timestamp
      // nosso): zera até o timer de stats trazer o RTT do par ICE
      // (startWebRtcStats), em vez de mostrar o número dos tiles.
      setLatencyMs(null);
      frameTimestampsRef.current = [];
      lastDecodedFramesRef.current = null;
    } else {
      lastKeyframeRequestAtRef.current = 0;
      requestKeyframe();
    }
  }

  function handleVideoTrack(peer: RTCPeerConnection, event: RTCTrackEvent) {
    if (event.track.kind !== "video") return;
    console.info("[webrtc] track de vídeo recebida:", event.track.id);
    const stream = event.streams[0] ?? new MediaStream([event.track]);
    event.track.onmute = () => {
      if (peerRef.current === peer) setVideoShowing(false, "track muda");
    };
    event.track.onended = () => {
      if (peerRef.current === peer) setVideoShowing(false, "track encerrada");
    };
    const attach = (): HTMLVideoElement | null => {
      const video = videoRef.current;
      if (!video) return null;
      if (video.srcObject !== stream) video.srcObject = stream;
      video.muted = true;
      video.playsInline = true;
      void video.play().catch(() => {
        // Autoplay pode esperar gesto em alguns navegadores; o
        // canvas segue mostrando até o vídeo tocar.
      });
      return video;
    };
    const attached = attach();
    if (!attached) {
      // <video> ainda não montado (sessão abrindo): tenta de novo
      // em seguida; os tiles cobrem o intervalo.
      window.setTimeout(() => {
        if (peerRef.current === peer) {
          const video = attach();
          if (video) setupVideoFrames(peer, event, video);
        }
      }, 300);
      return;
    }
    setupVideoFrames(peer, event, attached);
  }

  // FPS honesto da track: frames apresentados pelo decoder.
  function setupVideoFrames(
    peer: RTCPeerConnection,
    event: RTCTrackEvent,
    video: HTMLVideoElement
  ) {
    type VideoFrameCallback = (
      now: number,
      metadata: { presentedFrames?: number }
    ) => void;
    const rvfc = (
      video as unknown as {
        requestVideoFrameCallback?: (cb: VideoFrameCallback) => number;
      }
    ).requestVideoFrameCallback?.bind(video);
    if (rvfc) {
      videoFrameCallbackRef.current = true;
      const onFrame: VideoFrameCallback = () => {
        if (peerRef.current !== peer || event.track.readyState !== "live") return;
        lastVideoFrameAtRef.current = Date.now();
        lastMessageAtRef.current = Date.now();
        if (!videoActiveRef.current) setVideoShowing(true, "primeiro frame");
        const now = Date.now();
        const timestamps = frameTimestampsRef.current;
        timestamps.push(now);
        const cutoff = now - FPS_WINDOW_MS;
        while (timestamps.length > 0 && timestamps[0] < cutoff) {
          timestamps.shift();
        }
        if (now - lastStatsAtRef.current >= 500) {
          lastStatsAtRef.current = now;
          setFps(timestamps.length);
        }
        rvfc(onFrame);
      };
      rvfc(onFrame);
    } else {
      // Sem requestVideoFrameCallback: o evento playing marca a
      // ativação e o FPS vem das stats da track (timer de 5 s).
      video.onplaying = () => {
        if (peerRef.current !== peer) return;
        lastVideoFrameAtRef.current = Date.now();
        setVideoShowing(true, "playing");
      };
    }
  }

  // WebRTC (#23): cria o peer e os canais, manda a offer pela
  // sinalização do servidor e espera answer/ICE. Se o canal de
  // tiles não abrir no timeout, tenta ICE restart e segue no
  // WebSocket — que já está carregando a sessão desde o aceite.
  // Chamado de novo na reconexão da sessão (graça de 90s): peer
  // vivo com tiles aberto é mantido; peer caído tenta restart;
  // peer morto é substituído por um novo.
  async function startWebRtc(remoteSessionId: string) {
    if (!webrtcEnabled()) return;
    const existing = peerRef.current;
    if (existing && webrtcSessionRef.current === remoteSessionId) {
      if (
        tilesChannelRef.current?.readyState === "open" &&
        existing.connectionState === "connected"
      ) {
        return;
      }
      if (existing.connectionState === "closed") {
        closeWebRtc("peer fechado, criando outro");
      } else {
        await attemptIceRestart(existing, remoteSessionId);
        return;
      }
    } else if (existing) {
      closeWebRtc("nova sessão WebRTC");
    }
    webrtcSessionRef.current = remoteSessionId;
    webrtcRestartsRef.current = 0;
    console.info("[webrtc] iniciando P2P para a sessão");

    const peer = new RTCPeerConnection({
      iceServers: [{ urls: WEBRTC_STUN_URL }],
    });
    peerRef.current = peer;

    const tiles = peer.createDataChannel("tiles", { ordered: true });
    const input = peer.createDataChannel("input", { ordered: true });
    // Arquivos pelo canal direto quando aberto; senão, o canal
    // WebSocket dedicado continua valendo (useFileTransfer decide).
    const files = peer.createDataChannel("files", { ordered: true });
    tiles.binaryType = "arraybuffer";
    files.binaryType = "arraybuffer";
    tilesChannelRef.current = tiles;
    inputChannelRef.current = input;
    filesChannelRef.current = files;

    // Track de vídeo H.264 (#34), recvonly: o agent adiciona a
    // track dele na answer. Preferência por H.264 (é o que o
    // encoder de hardware gera); sem suporte no navegador, a
    // m-line volta rejeitada e os tiles seguem.
    try {
      const transceiver = peer.addTransceiver("video", {
        direction: "recvonly",
      });
      const capabilities = RTCRtpReceiver.getCapabilities?.("video");
      if (capabilities && transceiver.setCodecPreferences) {
        const h264 = capabilities.codecs.filter(
          (codec) => codec.mimeType.toLowerCase() === "video/h264"
        );
        const rest = capabilities.codecs.filter(
          (codec) => codec.mimeType.toLowerCase() !== "video/h264"
        );
        if (h264.length > 0) {
          transceiver.setCodecPreferences([...h264, ...rest]);
        }
      }
    } catch (error) {
      console.warn("[webrtc] transceiver de vídeo indisponível; tiles seguem", error);
    }
    peer.ontrack = (event) => handleVideoTrack(peer, event);

    const sendSignal = (signal: Record<string, unknown>) => {
      const socket = socketRef.current;
      if (socket && socket.readyState === WebSocket.OPEN) {
        socket.send(
          JSON.stringify({ type: "WEBRTC_SIGNAL", remoteSessionId, signal })
        );
      }
    };
    webrtcSendSignalRef.current = sendSignal;

    peer.onicecandidate = (event) => {
      sendSignal({ kind: "ice", candidate: event.candidate?.toJSON() ?? null });
    };
    peer.oniceconnectionstatechange = () => {
      console.info("[webrtc] ICE:", peer.iceConnectionState);
    };
    peer.onconnectionstatechange = () => {
      console.info("[webrtc] peer:", peer.connectionState);
      if (peerRef.current !== peer) return;
      if (peer.connectionState === "connected") {
        webrtcRestartsRef.current = 0;
        startWebRtcStats(peer);
        if (tiles.readyState === "open") {
          setTransport("webrtc");
          lastKeyframeRequestAtRef.current = 0;
          requestKeyframe();
        }
      } else if (peer.connectionState === "disconnected") {
        // Suspensão/troca de rede: tela volta ao WebSocket já e o
        // ICE restart tenta retomar o mesmo peer em seguida.
        setVideoShowing(false, "peer desconectado");
        setTransport("websocket");
        lastKeyframeRequestAtRef.current = 0;
        requestKeyframe();
        scheduleWebRtcRecovery(remoteSessionId, 3_000);
      } else if (peer.connectionState === "failed") {
        setVideoShowing(false, "peer falhou");
        setTransport("websocket");
        lastKeyframeRequestAtRef.current = 0;
        requestKeyframe();
        scheduleWebRtcRecovery(remoteSessionId, 1_000);
      } else if (peer.connectionState === "closed") {
        setTransport("websocket");
      }
    };

    tiles.onopen = () => {
      console.info("[webrtc] canal tiles aberto — P2P carregando a tela");
      webrtcRestartsRef.current = 0;
      setTransport("webrtc");
      lastKeyframeRequestAtRef.current = 0;
      requestKeyframe();
      startWebRtcStats(peer);
    };
    tiles.onclose = () => {
      console.info("[webrtc] canal tiles fechado");
      if (tilesChannelRef.current === tiles) {
        setTransport("websocket");
        lastKeyframeRequestAtRef.current = 0;
        requestKeyframe();
        scheduleWebRtcRecovery(remoteSessionId, 2_000);
      }
    };
    const tilesReassembler = new DcReassembler();
    tiles.onmessage = (event: MessageEvent) => {
      lastMessageAtRef.current = Date.now();
      if (event.data instanceof ArrayBuffer) {
        const complete = tilesReassembler.push(new Uint8Array(event.data), false);
        if (complete) {
          processTileBuffer(
            complete.data.buffer as ArrayBuffer,
            () => peerRef.current === peer
          );
        }
      }
    };
    input.onopen = () => console.info("[webrtc] canal input aberto");
    files.onopen = () => {
      console.info("[webrtc] canal files aberto — arquivos pelo canal direto");
      if (filesChannelRef.current === files) setFilesChannel(files);
    };
    files.onclose = () => {
      console.info("[webrtc] canal files fechado");
      if (filesChannelRef.current === files) setFilesChannel(null);
    };

    window.setTimeout(() => {
      if (peerRef.current === peer && tiles.readyState !== "open") {
        console.warn(
          "[webrtc] tiles não abriu em",
          WEBRTC_FALLBACK_TIMEOUT_MS / 1000,
          "s; tentando ICE restart (fallback WebSocket carregando)"
        );
        void attemptIceRestart(peer, remoteSessionId);
      }
    }, WEBRTC_FALLBACK_TIMEOUT_MS);

    try {
      const offer = await peer.createOffer();
      await peer.setLocalDescription(offer);
      sendSignal({ kind: "offer", frag: true, description: peer.localDescription });
      console.info("[webrtc] offer enviada");
    } catch (error) {
      console.warn("[webrtc] falha ao criar offer; seguindo no WebSocket", error);
      closeWebRtc("offer falhou");
    }
  }

  // Stats do peer a cada 1 s: alimenta o indicador (RTT do par
  // ICE selecionado como latência do vídeo; FPS decaindo com a
  // tela parada) e loga o resumo a cada 5 s, como antes.
  function startWebRtcStats(peer: RTCPeerConnection) {
    if (webrtcStatsPeerRef.current === peer && webrtcStatsTimerRef.current !== null) {
      return;
    }
    if (webrtcStatsTimerRef.current !== null) {
      window.clearInterval(webrtcStatsTimerRef.current);
    }
    webrtcStatsPeerRef.current = peer;
    let lastBytes = 0;
    let lastBytesAt = Date.now();
    let tick = 0;
    webrtcStatsTimerRef.current = window.setInterval(() => {
      if (peerRef.current !== peer) return;
      tick++;
      const logNow = tick % 5 === 0;
      // Watchdog da track: vídeo mostrando mas sem frame novo e
      // tiles chegando = volta pro canvas (agent em fallback).
      if (
        videoActiveRef.current &&
        Date.now() - lastVideoFrameAtRef.current > 3_000 &&
        Date.now() - lastTileAtRef.current < 3_000
      ) {
        setVideoShowing(false, "sem frame de vídeo, tiles vivos");
      }
      // Tela parada: nenhum frame novo dispara o callback de
      // apresentação, então o FPS precisa decair por aqui — o
      // número exibido continua sendo o real da última janela.
      if (videoActiveRef.current && videoFrameCallbackRef.current) {
        const cutoff = Date.now() - FPS_WINDOW_MS;
        const timestamps = frameTimestampsRef.current;
        while (timestamps.length > 0 && timestamps[0] < cutoff) {
          timestamps.shift();
        }
        setFps(timestamps.length);
      }
      void peer.getStats().then((report) => {
        if (peerRef.current !== peer) return;
        let selectedPairId: string | undefined;
        type CandidatePairStat = RTCStats & {
          nominated?: boolean;
          currentRoundTripTime?: number;
          bytesReceived?: number;
          localCandidateId?: string;
          remoteCandidateId?: string;
        };
        const pairs: CandidatePairStat[] = [];
        report.forEach((stat) => {
          if (stat.type === "transport") {
            selectedPairId = stat.selectedCandidatePairId;
          } else if (stat.type === "candidate-pair" && stat.state === "succeeded") {
            pairs.push(stat as CandidatePairStat);
          }
        });
        const pair =
          pairs.find((candidate) => candidate.id === selectedPairId) ??
          pairs.find((candidate) => candidate.nominated) ??
          pairs[0];
        if (pair) {
          const rttMs = (pair.currentRoundTripTime ?? NaN) * 1000;
          // Vídeo mostrando a tela: a latência exibida é o RTT do
          // par ICE (a track não tem timestamp nosso). Nos tiles,
          // quem manda é o timestamp do quadro — não sobrescrever.
          if (videoActiveRef.current && Number.isFinite(rttMs)) {
            setLatencyMs(Math.round(rttMs));
          }
          if (logNow) {
            const bytes = pair.bytesReceived ?? 0;
            const elapsedSec = Math.max(1, (Date.now() - lastBytesAt) / 1000);
            console.info(
              "[webrtc] stats: RTT",
              Math.round(rttMs),
              "ms | recebido",
              Math.round((bytes - lastBytes) / elapsedSec / 1024),
              "KB/s | par",
              pair.localCandidateId,
              "->",
              pair.remoteCandidateId
            );
            lastBytes = bytes;
            lastBytesAt = Date.now();
          }
        }
        report.forEach((stat) => {
          if (stat.type === "inbound-rtp" && stat.kind === "video") {
            if (logNow) {
              console.info(
                "[webrtc] vídeo inbound: frames decodificados",
                stat.framesDecoded,
                "| perdidos",
                stat.framesDropped ?? 0,
                "| bytes",
                stat.bytesReceived
              );
            }
            const decoded = stat.framesDecoded ?? 0;
            const previous = lastDecodedFramesRef.current;
            const now = Date.now();
            if (videoActiveRef.current && decoded > 0 && (!previous || decoded > previous.count)) {
              lastVideoFrameAtRef.current = now;
            }
            // Sem requestVideoFrameCallback, o FPS do vídeo é o
            // delta de frames decodificados entre leituras.
            if (
              videoActiveRef.current &&
              !videoFrameCallbackRef.current &&
              previous &&
              decoded >= previous.count &&
              now > previous.at
            ) {
              setFps(
                Math.round(((decoded - previous.count) * 1000) / (now - previous.at))
              );
            }
            lastDecodedFramesRef.current = { count: decoded, at: now };
          }
          if (logNow && stat.type === "data-channel" && stat.label === "tiles") {
            console.info(
              "[webrtc] canal tiles: mensagens",
              stat.messagesReceived,
              "| bytes",
              stat.bytesReceived
            );
          }
        });
      });
    }, 1_000);
  }

  async function handleWebRtcSignal(data: ServerMessage) {
    const peer = peerRef.current;
    const signal = data.signal;
    if (!peer || !signal) return;
    try {
      if (signal.kind === "answer" && signal.description) {
        agentFragRef.current = signal.frag === true;
        setFilesFragmentation(agentFragRef.current);
        console.info(
          "[webrtc] vídeo H.264 do agent:",
          signal.video ? "anunciado" : "não anunciado (tiles)"
        );
        console.info(
          "[webrtc] fragmentação do agent:",
          agentFragRef.current ? "anunciada (fragmentos de até 16 KB)" : "não anunciada"
        );
        await peer.setRemoteDescription(signal.description);
        console.info("[webrtc] answer aplicada");
        for (const candidate of pendingIceRef.current.splice(0)) {
          await peer.addIceCandidate(candidate);
        }
      } else if (signal.kind === "ice" && signal.candidate) {
        if (peer.remoteDescription) {
          await peer.addIceCandidate(signal.candidate);
        } else {
          pendingIceRef.current.push(signal.candidate);
        }
      }
    } catch (error) {
      console.warn("[webrtc] erro na sinalização; seguindo no WebSocket", error);
    }
  }

  function requestKeyframe() {
    const now = Date.now();
    if (now - lastKeyframeRequestAtRef.current < 2_000) return;
    if (!sessionRef.current) return;
    lastKeyframeRequestAtRef.current = now;
    sendControl({ type: "REQUEST_KEYFRAME" });
  }

  async function paintLatest(
    isCurrent: () => boolean,
    first: import("../utils/tileFrame").TileFrame
  ) {
    let frame: import("../utils/tileFrame").TileFrame | null = first;
    while (frame) {
      try {
        const canvas = canvasRef.current;
        const ctx = canvas?.getContext("2d");
        if (canvas && ctx && isCurrent()) {
          await paintTilesToCanvas(canvas, ctx, frame);
          if (isCurrent()) {
            // Frame vazio (heartbeat de tela estática) não conta
            // como imagem: se o keyframe se perdeu, o pedido de
            // keyframe continua valendo.
            if (frame.tiles.length > 0) {
              hasFrameRef.current = true;
              setHasFrame(true);
            }
            if (frame.isKeyframe) droppedTilesRef.current = false;
          }
        }
      } catch (err) {
        console.error("Erro ao pintar tiles no canvas:", err);
      }
      frame = pendingFrameRef.current;
      pendingFrameRef.current = null;
    }
    paintingRef.current = false;
    if (droppedTilesRef.current && isCurrent()) {
      droppedTilesRef.current = false;
      requestKeyframe();
    }
  }

  // Um frame de tiles, venha pelo WebSocket ou pelo data channel
  // WebRTC (#23): mesmo parse, mesma pintura limitada, mesmas
  // métricas de FPS/latência para comparar os transportes.
  function processTileBuffer(buffer: ArrayBuffer, isCurrent: () => boolean) {
    const frame = parseTileFrame(buffer);
    if (!frame) return;
    lastTileAtRef.current = Date.now();
    if (videoActiveRef.current) {
      // Vídeo H.264 mostrando a tela: heartbeat de tiles é só
      // sinal de vida. Tile com conteúdo + vídeo parado há mais
      // de 1,5 s = agent caiu pros tiles: volta pro canvas.
      const videoStale = Date.now() - lastVideoFrameAtRef.current > 1_500;
      if (frame.tiles.length === 0) {
        // Heartbeat no ritmo da captura: só sinal de vida. O FPS
        // exibido é o dos frames de vídeo apresentados (1–2/s com
        // a tela parada, por desenho) — número real, sem rótulo.
        return;
      }
      if (!videoStale) {
        return;
      }
      setVideoShowing(false, "agent voltou pros tiles");
    }

    // Canvas em branco (reload/reconexão) recebendo só tiles
    // sujos = partes pretas: pede um keyframe completo.
    if (!frame.isKeyframe && !hasFrameRef.current) {
      requestKeyframe();
    }
    if (paintingRef.current) {
      if (pendingFrameRef.current && !pendingFrameRef.current.isKeyframe) {
        droppedTilesRef.current = true;
      }
      // Keyframe pendente nunca é descartado por frame sujo.
      if (!pendingFrameRef.current?.isKeyframe || frame.isKeyframe) {
        pendingFrameRef.current = frame;
      } else {
        droppedTilesRef.current = true;
      }
    } else {
      paintingRef.current = true;
      void paintLatest(isCurrent, frame);
    }

    // Math.max(0, ...) porque o relógio do Agent e o do navegador não são
    // o mesmo: uma pequena diferença de ajuste entre eles pode dar um
    // número negativo, que não existe como latência.
    const now = Date.now();
    const timestamps = frameTimestampsRef.current;
    timestamps.push(now);
    const cutoff = now - FPS_WINDOW_MS;
    while (timestamps.length > 0 && timestamps[0] < cutoff) {
      timestamps.shift();
    }
    // Atualizar estado a cada frame re-renderiza a tela inteira
    // ~20x/s no celular; 2x/s basta para o indicador.
    if (now - lastStatsAtRef.current >= 500) {
      lastStatsAtRef.current = now;
      setLatencyMs(Math.max(0, now - frame.captureTimestamp));
      setFps(timestamps.length);
    }
  }

  // Fecha o socket atual. Zerar a ref antes faz os handlers antigos
  // (onclose/onmessage) ignorarem eventos de um socket descartado.
  function closeSocket(reason: string) {
    const socket = socketRef.current;
    socketRef.current = null;

    if (socket && socket.readyState < WebSocket.CLOSING) {
      socket.close(1000, reason);
    }
  }

  // Limpa o canvas e os dados da sessão anterior.
  function resetSession() {
    closeWebRtc("reset da sessão");
    const canvas = canvasRef.current;
    if (canvas) {
      const ctx = canvas.getContext("2d");
      ctx?.clearRect(0, 0, canvas.width, canvas.height);
    }

    pendingFrameRef.current = null;
    droppedTilesRef.current = false;
    hasFrameRef.current = false;
    setHasFrame(false);
    setRemoteSessionId(null);
    setRemoteScreenWidth(null);
    setRemoteScreenHeight(null);
    setFps(0);
    setLatencyMs(null);
    frameTimestampsRef.current = [];
  }

  async function connect(
    computerId: string,
    pin?: string,
    computerName?: string,
    restartedAfterRefusal = false
  ) {
    // Conexão nova invalida qualquer recuperação salva de uma
    // sessão anterior.
    clearRecoverableSession();
    computerNameRef.current = computerName ?? "";
    await startConnection(computerId, pin, null, 0, restartedAfterRefusal);
  }

  async function resumeSession(saved: RecoverableSession) {
    computerNameRef.current = saved.computerName;
    if (saved.screenWidth && saved.screenHeight) {
      screenSizeRef.current = { width: saved.screenWidth, height: saved.screenHeight };
      setRemoteScreenWidth(saved.screenWidth);
      setRemoteScreenHeight(saved.screenHeight);
    }
    sessionRef.current = {
      remoteSessionId: saved.remoteSessionId,
      computerId: saved.computerId,
    };
    setRemoteSessionId(saved.remoteSessionId);
    // A graça do servidor (90s) conta da queda do socket antigo,
    // que aconteceu em algum momento após o último savedAt; dá uma
    // margem além dele para as tentativas de retomada.
    const deadline = saved.savedAt + RECONNECT_WINDOW_MS + 15_000;
    console.info("[sessão] página recarregada, retomando sessão salva");
    await startConnection(saved.computerId, undefined, saved.remoteSessionId, deadline);
  }

  async function startConnection(
    computerId: string,
    pin: string | undefined,
    resumeSessionId: string | null,
    resumeDeadline: number,
    restartedAfterRefusal = false
  ) {
    // Sessão retomada já foi aceita antes (graça); sessão nova só
    // vira "aceita" no CONNECTION_ACCEPTED. ERROR antes do aceite
    // (ex.: agent recusou) é terminal, não transitório: a graça do
    // servidor só segura sessão ativa, então RECONNECT de sessão
    // pendente seria recusado e viraria loop de prompts no agent.
    let sessionAccepted = resumeSessionId != null;
    const id = computerId.trim();
    const trimmedPin = pin?.trim();

    if (!id) {
      setStatus("error");
      setStatusMessage("Computador inválido.");
      return;
    }

    userDisconnectedRef.current = false;
    const attempt = ++attemptRef.current;

    // Evita manter uma conexão anterior aberta.
    closeSocket("Starting a new connection");
    if (!resumeSessionId) {
      resetSession();
      sessionRef.current = null;
      screenSizeRef.current = null;
    }

    setErrorCode(null);
    setStatus("connecting");
    setStatusMessage(resumeSessionId ? "Retomando sessão…" : "Conectando…");

    // O navegador não envia headers no WebSocket, então a autenticação
    // usa um ticket de uso único: pede um em POST /ws/ticket e o envia
    // na URL do handshake. O ticket vale 10s e é descartado pelo servidor
    // no handshake — o access token não vai mais na URL.
    let ticket: string | null = null;

    // Na retomada após reload, a rede pode ainda estar voltando:
    // falhar ao pedir o ticket não pode desistir da sessão com a
    // janela de graça ainda viva.
    for (;;) {
      try {
        ticket = await requestWsTicket();
        break;
      } catch {
        if (attempt !== attemptRef.current) return;
        if (resumeSessionId && Date.now() < resumeDeadline && !userDisconnectedRef.current) {
          console.warn("[sessão] ticket da retomada falhou, tentando de novo");
          await new Promise((resolve) => window.setTimeout(resolve, 1000));
          if (attempt !== attemptRef.current) return;
          continue;
        }
        if (resumeSessionId) clearRecoverableSession();
        setStatus("error");
        setStatusMessage("Não foi possível conectar. Tente novamente.");
        return;
      }
    }

    if (attempt !== attemptRef.current) return;

    if (!ticket) {
      clearRecoverableSession();
      expireSession();
      return;
    }

    openSocket(ticket, 0, resumeSessionId, resumeDeadline);

    // Abre o WebSocket com um ticket. Se o handshake falhar antes de
    // abrir (o ticket pode expirar nos segundos entre pedir e conectar),
    // tenta uma única vez com um ticket novo. Com `reconnectSessionId`,
    // retoma a sessão existente (período de graça no servidor) em vez
    // de pedir uma nova conexão (sem novo consentimento).
    function openSocket(ticketValue: string, retry: number, reconnectSessionId: string | null, reconnectDeadline = 0, reconnectErrors = 0) {
      const protocol = window.location.protocol === "https:" ? "wss:" : "ws:";
      const url = new URL(`${protocol}//${window.location.host}${API_BASE}/ws/client`);
      url.searchParams.set("ticket", ticketValue);

      const socket = new WebSocket(url);

      socket.binaryType = "arraybuffer";
      socketRef.current = socket;

      // Verdadeiro depois do primeiro onopen: distingue falha de
      // handshake de uma queda no meio da sessão.
      let opened = false;
      let reconnectAnswered = false;
      const keepalive = window.setInterval(() => {
        if (socket.readyState === WebSocket.OPEN) {
          socket.send(JSON.stringify({ type: "PING" }));
        }
      }, KEEPALIVE_MS);

      socket.onopen = () => {
        if (socketRef.current !== socket) return;

        opened = true;
        if (reconnectSessionId) {
          console.info("[sessão] socket novo aberto, enviando RECONNECT");
          setStatusMessage("Reconectando à sessão...");
          socket.send(
            JSON.stringify({ type: "RECONNECT", remoteSessionId: reconnectSessionId })
          );
          window.setTimeout(() => {
            if (
              socketRef.current === socket &&
              socket.readyState === WebSocket.OPEN &&
              sessionRef.current?.remoteSessionId === reconnectSessionId &&
              !reconnectAnswered
            ) {
              console.warn("[sessão] RECONNECT sem resposta, forçando nova tentativa");
              socket.close();
            }
          }, 10_000);
          return;
        }
        setStatusMessage("Solicitando acesso…");

        socket.send(
          JSON.stringify({
            type: "CONNECT",
            computerId: id,
            ...(trimmedPin ? { pin: trimmedPin } : {}),
          })
        );
      };

      socket.onmessage = (event: MessageEvent) => {
        if (socketRef.current !== socket) return;
        lastMessageAtRef.current = Date.now();

        // Mensagem binária: quadro de dirty tiles enviado pelo Agent.
        if (typeof event.data !== "string") {
          const buffer =
            event.data instanceof ArrayBuffer ? event.data : null;
          if (!buffer) return;
          processTileBuffer(buffer, () => socketRef.current === socket);
          return;
        }

        // A partir daqui continua o tratamento de mensagens JSON.
        let data: ServerMessage;

        try {
          data = JSON.parse(event.data) as ServerMessage;
        } catch {
          console.error("Mensagem inválida recebida:", event.data);
          return;
        }

        switch (data.type) {
          case "CONNECTING":
            setStatus("connecting");
            setStatusMessage(
              "Solicitação enviada. Aguardando o computador responder…"
            );

            if (data.remoteSessionId) {
              setRemoteSessionId(data.remoteSessionId);
              sessionRef.current = { remoteSessionId: data.remoteSessionId, computerId: id };
            }
            break;

          case "PONG":
            break;

          case "WEBRTC_SIGNAL":
            void handleWebRtcSignal(data);
            break;

          case "CONNECTION_ACCEPTED":
            reconnectAnswered = true;
            sessionAccepted = true;
            setStatus("connected");
            setStatusMessage("Conectado ao computador remoto.");

            if (data.remoteSessionId) {
              setRemoteSessionId(data.remoteSessionId);
              sessionRef.current = { remoteSessionId: data.remoteSessionId, computerId: id };
            }
            if (
              data.screenWidth &&
              data.screenHeight &&
              data.screenWidth > 0 &&
              data.screenHeight > 0
            ) {
              setRemoteScreenWidth(data.screenWidth);
              setRemoteScreenHeight(data.screenHeight);
              screenSizeRef.current = {
                width: data.screenWidth,
                height: data.screenHeight,
              };
            }
            // Sessão aceita: a partir daqui, se a página recarregar,
            // dá para retomar sem novo consentimento.
            persistRecovery();
            if (reconnectSessionId) {
              // Reconexão/retomada: o canvas pode estar em branco ou
              // desatualizado; pede a tela completa de uma vez.
              lastKeyframeRequestAtRef.current = 0;
              requestKeyframe();
            }
            // WebRTC (#23): sessão autorizada e ativa é o único
            // momento em que a sinalização pode começar. Na
            // reconexão dentro da graça, startWebRtc mantém o peer
            // vivo, tenta ICE restart no caído ou cria um novo —
            // sem novo PIN em nenhum dos casos.
            if (data.remoteSessionId) {
              void startWebRtc(data.remoteSessionId);
            }
            break;

          case "ERROR": {
            // PIN incorreto: erro claro e para. Nunca reconectar —
            // a sessão nunca foi aceita, então não há o que retomar
            // (era o "Conexão interrompida. Reconectando..." com
            // RECONNECT recusado no servidor). O fallback pelo texto
            // cobre agent/servidor antigos sem o code tipado.
            if (data.code === "PIN_INCORRECT" || data.message === "PIN incorreto") {
              sessionRef.current = null;
              clearRecoverableSession();
              closeSocket("Incorrect PIN");
              resetSession();
              setErrorCode("PIN_INCORRECT");
              setStatus("error");
              setStatusMessage("PIN incorreto. Tente novamente.");
              return;
            }
            // Recusa definitiva do RECONNECT: a sessão guardada não
            // existe mais no servidor (reinício dele esvazia o
            // registro, graça expirou, Agent caiu). Repetir o
            // RECONNECT nunca vai funcionar — era o loop de
            // "Conexão interrompida. Reconectando...". Descarta a
            // sessão salva e inicia uma conexão nova no mesmo
            // computador (PIN desta tentativa, se houver; senão o
            // fluxo de aprovação normal). O fallback pela message
            // cobre servidor antigo, que não manda o code: só vale
            // enquanto o RECONNECT ainda aguarda resposta, para não
            // confundir com o mesmo texto vindo de um comando.
            const reconnectRefused =
              data.code === "RECONNECT_REFUSED" ||
              (!!reconnectSessionId &&
                !reconnectAnswered &&
                data.message === "Invalid or inactive remote session");
            if (reconnectRefused && !userDisconnectedRef.current) {
              sessionRef.current = null;
              clearRecoverableSession();
              closeSocket("Reconnect refused, starting fresh connection");
              if (restartedAfterRefusal) {
                // Já reiniciamos uma vez após recusa e caiu de novo:
                // não insistir em loop; volta pro dashboard com erro.
                resetSession();
                setStatus("error");
                setStatusMessage(translateServerError(data.message));
                return;
              }
              console.warn("[sessão] RECONNECT recusado, iniciando conexão nova");
              void connect(id, trimmedPin, computerNameRef.current || undefined, true);
              return;
            }
            if (data.message?.startsWith("Unsupported message type")) {
              // Servidor antigo sem suporte a algum comando novo
              // (ex.: REQUEST_KEYFRAME): ignora, sessão segue normal.
              console.warn("[sessão] comando não suportado pelo servidor:", data.message);
              break;
            }
            // Com sessão já aceita, um ERROR pode ser transitório (ex.:
            // o servidor ainda não processou a queda do socket antigo,
            // ou um comando enviado durante a suspensão): não mata a
            // sessão nem volta pro dashboard — trata como queda e
            // tenta retomar dentro da janela de graça. Só desiste com
            // a graça expirada ou após recusas repetidas do RECONNECT.
            const activeSessionId = reconnectSessionId ?? sessionRef.current?.remoteSessionId;
            const deadline = reconnectDeadline || Date.now() + RECONNECT_WINDOW_MS;
            if (
              sessionAccepted &&
              activeSessionId &&
              reconnectErrors < 5 &&
              Date.now() < deadline &&
              !userDisconnectedRef.current
            ) {
              console.warn("[sessão] ERROR com sessão ativa, reconectando:", data.message);
              closeSocket("Retrying reconnect");
              scheduleReconnectRetry(activeSessionId, deadline, reconnectErrors + 1);
              return;
            }
            // Todo erro do servidor inutiliza a sessão: encerra a conexão.
            sessionRef.current = null;
            clearRecoverableSession();
            closeSocket("Server error");
            resetSession();
            setErrorCode(data.code ?? null);
            setStatus("error");
            setStatusMessage(translateServerError(data.message));
            break;
          }

          default:
            console.log("Mensagem recebida do servidor:", data);
        }
      };

      socket.onerror = () => {
        if (socketRef.current !== socket) return;

        if (!opened && retry === 0) {
          // Fecha o socket falhado antes de pedir outro ticket: assim o
          // onclose dele é ignorado (socketRef já é null) e não marca a
          // sessão como desconectada.
          closeSocket("Retrying with fresh ticket");
          void requestWsTicket()
            .then((freshTicket) => {
              if (attempt !== attemptRef.current) return;
              openSocket(freshTicket, 1, reconnectSessionId, reconnectDeadline, reconnectErrors);
            })
            .catch(() => {
              if (attempt !== attemptRef.current) return;
              if (reconnectSessionId && !userDisconnectedRef.current) {
                console.warn("[sessão] ticket da reconexão falhou, tentando de novo");
                scheduleReconnectRetry(
                  reconnectSessionId,
                  reconnectDeadline || Date.now() + RECONNECT_WINDOW_MS,
                  reconnectErrors
                );
                return;
              }
              resetSession();
              setStatus("error");
              setStatusMessage(
                "Não foi possível abrir a conexão. Verifique sua internet e tente novamente."
              );
            });
          return;
        }

        if (sessionRef.current && !userDisconnectedRef.current) {
          // Queda no meio da sessão: o onclose seguinte trata a
          // reconexão automática; não derruba a sessão aqui.
          return;
        }
        sessionRef.current = null;
        clearRecoverableSession();
        closeSocket("Socket error");
        resetSession();
        setStatus("error");
        setStatusMessage(
          "Não foi possível abrir a conexão. Verifique sua internet e tente novamente."
        );
      };

      // Reconexão com novas tentativas até o fim da janela de graça:
      // falhar ao pedir ticket (rede ainda voltando após suspensão)
      // não pode encerrar a sessão na primeira tentativa.
      function scheduleReconnectRetry(sessionId: string, deadline: number, errors = 0) {
        if (attempt !== attemptRef.current || userDisconnectedRef.current) return;
        if (Date.now() >= deadline) {
          sessionRef.current = null;
          clearRecoverableSession();
          resetSession();
          setStatus("disconnected");
          setStatusMessage("Conexão interrompida.");
          return;
        }
        console.info("[sessão] agendando reconexão, restam", Math.round((deadline - Date.now()) / 1000), "s de graça");
        setStatus("connecting");
        setStatusMessage("Conexão interrompida. Reconectando...");
        window.setTimeout(() => {
          if (attempt !== attemptRef.current || userDisconnectedRef.current) return;
          void requestWsTicket()
            .then((freshTicket) => {
              if (attempt !== attemptRef.current) return;
              openSocket(freshTicket, 0, sessionId, deadline, errors);
            })
            .catch(() => scheduleReconnectRetry(sessionId, deadline, errors));
        }, 1000);
      }

      socket.onclose = (event: CloseEvent) => {
        window.clearInterval(keepalive);
        if (socketRef.current !== socket) return;

        socketRef.current = null;

        // Queda inesperada com sessão ativa (celular suspendeu a página
        // no seletor de arquivos, rede oscilou): tenta retomar a mesma
        // sessão dentro do período de graça do servidor.
        const saved = sessionRef.current;
        const deadline = reconnectDeadline || Date.now() + RECONNECT_WINDOW_MS;
        if (
          saved &&
          !userDisconnectedRef.current &&
          attempt === attemptRef.current &&
          Date.now() < deadline
        ) {
          console.info("[sessão] socket caiu, reconectando na mesma sessão");
          scheduleReconnectRetry(saved.remoteSessionId, deadline, reconnectErrors);
          return;
        }

        sessionRef.current = null;
        clearRecoverableSession();
        resetSession();
        setStatus("disconnected");
        setStatusMessage(
          event.wasClean
            ? "Conexão encerrada."
            : "Conexão interrompida."
        );
      };
    }
  }

  function disconnect() {
    userDisconnectedRef.current = true;
    // Avisa o servidor que o encerramento é explícito, para ele fechar
    // a sessão na hora em vez de segurá-la no período de graça de
    // reconexão (que é só para queda inesperada).
    const socket = socketRef.current;
    if (socket && socket.readyState === WebSocket.OPEN && sessionRef.current) {
      socket.send(
        JSON.stringify({
          type: "DISCONNECT",
          remoteSessionId: sessionRef.current.remoteSessionId,
        })
      );
    }
    sessionRef.current = null;
    clearRecoverableSession();
    attemptRef.current++;
    closeSocket("Client disconnected");
    resetSession();
    setStatus("disconnected");
    setStatusMessage("");
  }

  // Mantém o savedAt da recuperação fresco enquanto a sessão está
  // ativa, e grava na hora ao esconder/fechar a página: se o
  // navegador descartar a aba suspensa, a retomada sabe que a
  // sessão ainda está dentro da janela de graça.
  useEffect(() => {
    if (status !== "connected") return;
    persistRecovery();
    const timer = window.setInterval(persistRecovery, 5_000);
    const onHide = () => persistRecovery();
    document.addEventListener("visibilitychange", onHide);
    window.addEventListener("pagehide", onHide);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", onHide);
      window.removeEventListener("pagehide", onHide);
    };
    // persistRecovery só usa refs; status é o gatilho.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [status]);

  useEffect(() => {
    const onResume = () => {
      if (document.visibilityState !== "visible") return;
      // Voltou da suspensão (seletor de arquivos, tela bloqueada):
      // se o P2P caiu, tenta retomar sem derrubar a sessão.
      const session = sessionRef.current;
      if (
        session &&
        !userDisconnectedRef.current &&
        (tilesChannelRef.current?.readyState !== "open" ||
          peerRef.current?.connectionState !== "connected")
      ) {
        scheduleWebRtcRecovery(session.remoteSessionId, 1_000);
      }
      const socket = socketRef.current;
      if (
        socket &&
        socket.readyState === WebSocket.OPEN &&
        sessionRef.current &&
        Date.now() - lastMessageAtRef.current > 25_000 &&
        staleProbeRef.current === null
      ) {
        // Não derruba de cara: socket mudo após o seletor de
        // arquivos pode estar vivo (só suspenso). Derrubar
        // recarregava a conexão e duplicava pedido de arquivo.
        // Prova com PING; só reconecta se continuar mudo.
        const lastSeen = lastMessageAtRef.current;
        console.info("[sessão] socket mudo após suspensão, provando com PING antes de reconectar");
        try {
          socket.send(JSON.stringify({ type: "PING" }));
        } catch { /* o timeout abaixo decide */ }
        staleProbeRef.current = window.setTimeout(() => {
          staleProbeRef.current = null;
          if (
            socketRef.current === socket &&
            socket.readyState === WebSocket.OPEN &&
            sessionRef.current &&
            lastMessageAtRef.current <= lastSeen
          ) {
            console.warn("[sessão] socket não respondeu ao PING, forçando reconexão");
            socket.close();
          }
        }, 5_000);
      }
    };
    document.addEventListener("visibilitychange", onResume);
    window.addEventListener("online", onResume);
    return () => {
      document.removeEventListener("visibilitychange", onResume);
      window.removeEventListener("online", onResume);
    };
    // onResume só usa refs e funções estáveis do hook.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    return () => {
      // Invalida uma conexão que ainda esteja esperando o ticket.
      attemptRef.current = -1;

      const socket = socketRef.current;
      socketRef.current = null;

      if (socket && socket.readyState < WebSocket.CLOSING) {
        socket.close(1000, "Component unmounted");
      }
      closeWebRtc("componente desmontado");
    };
  }, []);

  return {
    status,
    statusMessage,
    errorCode,
    remoteSessionId,
    hasFrame,
    canvasRef,
    videoRef,
    videoActive,
    remoteScreenWidth,
    remoteScreenHeight,
    fps,
    latencyMs,
    transport,
    filesChannel,
    filesFragmentation,
    socketRef,
    sendControl,
    connect,
    resumeSession,
    disconnect,
  };
}
