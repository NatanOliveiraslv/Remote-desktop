import { useEffect, useRef, useState } from "react";
import type { RefObject } from "react";
import { API_BASE, expireSession } from "../api/http";
import { requestWsTicket } from "../api/wsTicket";
import { paintTilesToCanvas, parseTileFrame } from "../utils/tileFrame";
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

export type ConnectionStatus =
  | "disconnected"
  | "connecting"
  | "connected"
  | "error";

type ServerMessage = {
  type?: string;
  message?: string;
  remoteSessionId?: string;
  computerId?: string;
  screenWidth?: number;
  screenHeight?: number;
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
  remoteSessionId: string | null;
  hasFrame: boolean;
  canvasRef: RefObject<HTMLCanvasElement | null>;
  remoteScreenWidth: number | null;
  remoteScreenHeight: number | null;
  // Quadros recebidos no último segundo e latência do último quadro
  // (tempo entre a captura no Agent e a chegada aqui). `null` enquanto
  // nenhum quadro com cabeçalho de timestamp chegou ainda.
  fps: number;
  latencyMs: number | null;
  socketRef: RefObject<WebSocket | null>;
  connect: (computerId: string, pin?: string, computerName?: string) => Promise<void>;
  // Retoma uma sessão salva antes de um recarregamento da página
  // (aba descartada pelo navegador móvel), sem novo consentimento.
  resumeSession: (saved: RecoverableSession) => Promise<void>;
  disconnect: () => void;
}

export function useRemoteSession(): RemoteSessionState {
  const [status, setStatus] = useState<ConnectionStatus>("disconnected");
  const [statusMessage, setStatusMessage] = useState("");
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

  const canvasRef = useRef<HTMLCanvasElement | null>(null);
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
  const userDisconnectedRef = useRef(false);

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

  async function connect(computerId: string, pin?: string, computerName?: string) {
    // Conexão nova invalida qualquer recuperação salva de uma
    // sessão anterior.
    clearRecoverableSession();
    computerNameRef.current = computerName ?? "";
    await startConnection(computerId, pin, null, 0);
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
    resumeDeadline: number
  ) {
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

      function requestKeyframe() {
        const now = Date.now();
        if (now - lastKeyframeRequestAtRef.current < 2_000) return;
        if (socket.readyState !== WebSocket.OPEN || !sessionRef.current) return;
        lastKeyframeRequestAtRef.current = now;
        socket.send(
          JSON.stringify({
            type: "REQUEST_KEYFRAME",
            remoteSessionId: sessionRef.current.remoteSessionId,
          })
        );
      }

      async function paintLatest(owner: WebSocket, first: import("../utils/tileFrame").TileFrame) {
        let frame: import("../utils/tileFrame").TileFrame | null = first;
        while (frame) {
          try {
            const canvas = canvasRef.current;
            const ctx = canvas?.getContext("2d");
            if (canvas && ctx && socketRef.current === owner) {
              await paintTilesToCanvas(canvas, ctx, frame);
              if (socketRef.current === owner) {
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
        if (droppedTilesRef.current && socketRef.current === owner) {
          droppedTilesRef.current = false;
          requestKeyframe();
        }
      }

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

          const frame = parseTileFrame(buffer);
          if (!frame) return;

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
            void paintLatest(socket, frame);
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

          case "CONNECTION_ACCEPTED":
            reconnectAnswered = true;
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
            break;

          case "ERROR": {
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
              openSocket(freshTicket, 1, reconnectSessionId, reconnectDeadline);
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
      const socket = socketRef.current;
      if (
        socket &&
        socket.readyState === WebSocket.OPEN &&
        sessionRef.current &&
        Date.now() - lastMessageAtRef.current > 25_000
      ) {
        console.info("[sessão] socket mudo após suspensão, forçando reconexão");
        socket.close();
      }
    };
    document.addEventListener("visibilitychange", onResume);
    window.addEventListener("online", onResume);
    return () => {
      document.removeEventListener("visibilitychange", onResume);
      window.removeEventListener("online", onResume);
    };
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
    };
  }, []);

  return {
    status,
    statusMessage,
    remoteSessionId,
    hasFrame,
    canvasRef,
    remoteScreenWidth,
    remoteScreenHeight,
    fps,
    latencyMs,
    socketRef,
    connect,
    resumeSession,
    disconnect,
  };
}
