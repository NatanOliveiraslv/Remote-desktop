import { useEffect, useRef, useState } from "react";
import type {
  PointerEvent as ReactPointerEvent,
  RefObject,
  WheelEvent as ReactWheelEvent,
} from "react";
import type { ConnectionStatus, Transport } from "../hooks/useRemoteSession";
import { useFileTransfer } from "../hooks/useFileTransfer";
import { useZoomPan } from "../hooks/useZoomPan";
import {
  CloseIcon,
  ExpandIcon,
  KeyboardIcon,
  MinusIcon,
  MoveIcon,
  OrbitaSymbol,
  PlusIcon,
  ShrinkIcon,
  UploadIcon,
} from "./icons";

type QualityPreset = "LOW" | "MEDIUM" | "HIGH";

// Distância (px) que um toque precisa percorrer para virar scroll, e não clique.
// 18px evita que pequenas oscilações do polegar cancelem toques rápidos ou long-press.
const TAP_SLOP = 18;
// Quantos pixels de arrasto vertical no celular equivalem a 1 passo de scroll do mouse.
const TOUCH_SCROLL_PX_PER_NOTCH = 16;
// Tempo (ms) segurando o dedo parado para disparar clique direito.
const LONG_PRESS_DELAY_MS = 400;
// Janela (ms) e distância máxima (px) na tela para considerar dois toques como duplo clique.
const DOUBLE_TAP_DELAY_MS = 500;
const DOUBLE_TAP_MAX_DIST = 40;

interface RemoteScreenProps {
  computerId: string;
  computerName: string;
  status: ConnectionStatus;
  statusMessage: string;
  hasFrame: boolean;
  canvasRef: RefObject<HTMLCanvasElement | null>;
  // Track de vídeo H.264 (#34): quando ativa, o <video> mostra a
  // tela e o canvas (transparente, por cima) segue como superfície
  // de input/zoom — overlay e controles não mudam.
  videoRef: RefObject<HTMLVideoElement | null>;
  videoActive: boolean;
  remoteSessionId: string | null;
  remoteScreenWidth: number | null;
  remoteScreenHeight: number | null;
  fps: number;
  screenStatic: boolean;
  latencyMs: number | null;
  transport: Transport;
  filesChannel: RTCDataChannel | null;
  filesFragmentation: boolean;
  socketRef: RefObject<WebSocket | null>;
  sendControl: (message: Record<string, unknown>) => void;
  onDisconnect: () => void;
}

// Converte o botão numérico do evento para o nome string do protocolo.
function getMouseButton(button: number): string | null {
  switch (button) {
    case 0:
      return "LEFT";
    case 1:
      return "MIDDLE";
    case 2:
      return "RIGHT";
    default:
      return null;
  }
}

function clamp01(value: number): number {
  return Math.max(0, Math.min(1, value));
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "–";
  if (bytes < 1024) return `${bytes} B`;
  const kb = bytes / 1024;
  if (kb < 1024) return `${kb.toFixed(1).replace(".", ",")} KB`;
  const mb = kb / 1024;
  if (mb < 1024) return `${mb.toFixed(1).replace(".", ",")} MB`;
  return `${(mb / 1024).toFixed(2).replace(".", ",")} GB`;
}

// Converte coordenadas do evento para pixels do monitor remoto.
// A imagem usa object-fit: contain; por isso descontamos as faixas vazias
// (letterbox) que aparecem quando a proporção da janela difere da remota.
function toRemoteCoords(
  event: { currentTarget: HTMLCanvasElement; clientX: number; clientY: number },
  screenWidth: number,
  screenHeight: number
): { x: number; y: number } | null {
  const rect = event.currentTarget.getBoundingClientRect();
  if (rect.width <= 0 || rect.height <= 0) return null;

  const scale = Math.min(rect.width / screenWidth, rect.height / screenHeight);
  const drawnWidth = screenWidth * scale;
  const drawnHeight = screenHeight * scale;
  const offsetX = (rect.width - drawnWidth) / 2;
  const offsetY = (rect.height - drawnHeight) / 2;

  const relX = clamp01((event.clientX - rect.left - offsetX) / drawnWidth);
  const relY = clamp01((event.clientY - rect.top - offsetY) / drawnHeight);

  return {
    x: Math.min(screenWidth - 1, Math.floor(relX * screenWidth)),
    y: Math.min(screenHeight - 1, Math.floor(relY * screenHeight)),
  };
}

/**
 * Sessão remota em tela cheia: mostra o carregamento até chegar o primeiro
 * frame e, depois, a tela do PC com uma barra de controles flutuante.
 */
export function RemoteScreen({
  computerId,
  computerName,
  status,
  statusMessage,
  hasFrame,
  canvasRef,
  videoRef,
  videoActive,
  remoteSessionId,
  remoteScreenWidth,
  remoteScreenHeight,
  fps,
  screenStatic,
  latencyMs,
  transport,
  filesChannel,
  filesFragmentation,
  socketRef,
  sendControl,
  onDisconnect,
}: RemoteScreenProps) {
  const pressedMouseButtonRef = useRef<string | null>(null);
  const lastMouseMoveAtRef = useRef(0);
  // Toque ainda indeciso entre clique e arrasto (ou início de uma pinça).
  const touchPendingRef = useRef<{
    button: string;
    x: number;
    y: number;
    clientX: number;
    clientY: number;
  } | null>(null);
  const touchScrollRef = useRef<{
    active: boolean;
    anchorX: number;
    anchorY: number;
    lastClientY: number;
    accumY: number;
  } | null>(null);
  const longPressTimerRef = useRef<number | null>(null);
  const lastTapRef = useRef<{
    at: number;
    x: number;
    y: number;
    clientX: number;
    clientY: number;
  } | null>(null);
  const sessionRef = useRef<HTMLDivElement | null>(null);
  const [isFullscreen, setIsFullscreen] = useState(false);
  const [isControlsOpen, setIsControlsOpen] = useState(false);
  const [qualityPreset, setQualityPreset] = useState<QualityPreset>("HIGH");
  const [isMobile, setIsMobile] = useState(() => {
    if (typeof window === "undefined" || !window.matchMedia) return false;
    return window.matchMedia("(pointer: coarse)").matches;
  });
  const [showVirtualKeyboard, setShowVirtualKeyboard] = useState(false);
  const [virtualText, setVirtualText] = useState("");
  const [touchRipple, setTouchRipple] = useState<{ x: number; y: number; id: number } | null>(null);
  const virtualInputRef = useRef<HTMLInputElement | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const lastSentZoomRef = useRef(1);
  const initialQualitySentSessionRef = useRef<string | null>(null);

  const zoom = useZoomPan(sessionRef, remoteScreenWidth, remoteScreenHeight);

  const canControl =
    status === "connected" &&
    !!remoteSessionId &&
    !!remoteScreenWidth &&
    !!remoteScreenHeight;

  // Arquivos NÃO desligam durante a reconexão da sessão
  // (status "connecting" dentro da graça): desligar fechava o
  // canal, cancelava o envio em andamento e, ao religar, o
  // pedido era reenviado — consentimento/download duplicados no
  // PC após o seletor de arquivos. Com sessão e dimensões já
  // conhecidos, o canal de arquivos atravessa a reconexão.
  const fileTransferEnabled =
    !!remoteSessionId &&
    !!remoteScreenWidth &&
    !!remoteScreenHeight &&
    status !== "disconnected" &&
    status !== "error";
  const fileTransfer = useFileTransfer(remoteSessionId, fileTransferEnabled, computerId, filesChannel, filesFragmentation);

  useEffect(() => {
    if (!window.matchMedia) return;
    const mq = window.matchMedia("(pointer: coarse)");
    const onChange = (event: MediaQueryListEvent) => setIsMobile(event.matches);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);

  useEffect(() => {
    if (!isMobile) {
      setShowVirtualKeyboard(false);
    }
  }, [isMobile]);

  // Voltou do seletor de arquivos sem selecionar nada (cancelou):
  // limpa a marca para um reload futuro não avisar à toa. Se a
  // página recarregar com o seletor aberto, este efeito nem roda
  // na página antiga e a marca sobrevive para o aviso na retomada.
  useEffect(() => {
    const onVisible = () => {
      if (document.visibilityState === "visible") {
        window.setTimeout(() => fileTransfer.clearPickerMark(), 1500);
      }
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => document.removeEventListener("visibilitychange", onVisible);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Garante que cada nova sessão comece com qualidade ALTA por padrão.
  useEffect(() => {
    if (!canControl || !remoteSessionId) return;
    if (initialQualitySentSessionRef.current === remoteSessionId) return;

    const socket = socketRef.current;
    if (!socket || socket.readyState !== WebSocket.OPEN) return;

    initialQualitySentSessionRef.current = remoteSessionId;
    setQualityPreset("HIGH");
    socket.send(
      JSON.stringify({
        type: "SET_QUALITY",
        remoteSessionId,
        preset: "HIGH",
      })
    );
  }, [canControl, remoteSessionId, socketRef]);

  // Informa o Agent quando o usuário dá zoom para que ele envie resolução maior.
  useEffect(() => {
    if (!canControl || !remoteSessionId) return;

    const targetZoom = zoom.view.scale > 1.25 ? Number(zoom.view.scale.toFixed(2)) : 1;
    if (Math.abs(targetZoom - lastSentZoomRef.current) < 0.15 && targetZoom !== 1) {
      return;
    }
    if (targetZoom === lastSentZoomRef.current) {
      return;
    }

    const timer = window.setTimeout(() => {
      const socket = socketRef.current;
      if (!socket || socket.readyState !== WebSocket.OPEN) return;
      lastSentZoomRef.current = targetZoom;
      socket.send(
        JSON.stringify({
          type: "SET_ZOOM",
          remoteSessionId,
          zoomScale: targetZoom,
        })
      );
    }, 150);

    return () => window.clearTimeout(timer);
  }, [zoom.view.scale, canControl, remoteSessionId, socketRef]);

  function handleQualityChange(nextPreset: QualityPreset) {
    setQualityPreset(nextPreset);
    send({ type: "SET_QUALITY", preset: nextPreset });
  }

  useEffect(() => {
    function handleFullscreenChange() {
      setIsFullscreen(document.fullscreenElement === sessionRef.current);
    }

    document.addEventListener("fullscreenchange", handleFullscreenChange);

    return () => {
      document.removeEventListener("fullscreenchange", handleFullscreenChange);
    };
  }, []);

  async function toggleFullscreen() {
    const element = sessionRef.current;
    if (!element) return;

    try {
      if (document.fullscreenElement === element) {
        await document.exitFullscreen();
      } else {
        await element.requestFullscreen();
      }
    } catch (error) {
      console.error("Erro ao alternar tela cheia:", error);
    }
  }

  // Envia controle/input ao Agent: data channel WebRTC (#23)
  // quando aberto, senão WebSocket via servidor.
  function send(message: Record<string, unknown>) {
    if (!remoteSessionId) return;
    sendControl(message);
  }

  function handleSendVirtualText(e?: React.FormEvent) {
    if (e) e.preventDefault();
    if (!virtualText) return;
    send({ type: "TYPE_TEXT", text: virtualText });
    setVirtualText("");
  }

  // Captura eventos de teclado enquanto a sessão está ativa e bloqueia atalhos indesejados do browser.
  useEffect(() => {
    if (!canControl || !remoteSessionId) return;

    function shouldBlockBrowserShortcut(e: KeyboardEvent): boolean {
      if (e.key === "Tab") return true;
      if (/^F[1-9]|F1[0-2]$/.test(e.code)) return true;
      if (e.ctrlKey || e.metaKey) {
        const k = e.key.toLowerCase();
        if (["s", "p", "r", "o", "f", "h", "j", "w", "d"].includes(k)) return true;
      }
      return false;
    }

    function handleKeyDown(event: KeyboardEvent) {
      // Ignora se estiver digitando no campo do teclado virtual local
      if (document.activeElement === virtualInputRef.current) {
        return;
      }

      if (shouldBlockBrowserShortcut(event)) {
        event.preventDefault();
      }

      send({
        type: "KEY_DOWN",
        code: event.code,
        key: event.key,
        altKey: event.altKey,
        ctrlKey: event.ctrlKey,
        shiftKey: event.shiftKey,
        metaKey: event.metaKey,
      });
    }

    function handleKeyUp(event: KeyboardEvent) {
      if (document.activeElement === virtualInputRef.current) {
        return;
      }

      if (shouldBlockBrowserShortcut(event)) {
        event.preventDefault();
      }

      send({
        type: "KEY_UP",
        code: event.code,
        key: event.key,
        altKey: event.altKey,
        ctrlKey: event.ctrlKey,
        shiftKey: event.shiftKey,
        metaKey: event.metaKey,
      });
    }

    function handleBlur() {
      // Ao perder o foco da janela ou aba, solta todas as teclas para evitar teclas presas no Agent
      send({ type: "RELEASE_ALL_KEYS" });
    }

    window.addEventListener("keydown", handleKeyDown);
    window.addEventListener("keyup", handleKeyUp);
    window.addEventListener("blur", handleBlur);

    return () => {
      window.removeEventListener("keydown", handleKeyDown);
      window.removeEventListener("keyup", handleKeyUp);
      window.removeEventListener("blur", handleBlur);
      send({ type: "RELEASE_ALL_KEYS" });
    };
  }, [canControl, remoteSessionId]);

  // Libera o botão no PC remoto se ele estiver pressionado.
  function handleLostPointerCapture() {
    const button = pressedMouseButtonRef.current;
    if (!button) return;

    pressedMouseButtonRef.current = null;
    send({ type: "MOUSE_BUTTON_UP", button });
  }

  function clearLongPressTimer() {
    if (longPressTimerRef.current !== null) {
      window.clearTimeout(longPressTimerRef.current);
      longPressTimerRef.current = null;
    }
  }

  useEffect(() => {
    return () => clearLongPressTimer();
  }, []);

  // Impede que o navegador móvel dispare pointercancel/contextmenu nativo ao segurar o dedo na tela.
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || !canControl) return;

    function preventNativeTouch(event: TouchEvent) {
      event.preventDefault();
    }

    canvas.addEventListener("touchstart", preventNativeTouch, { passive: false });
    return () => {
      canvas.removeEventListener("touchstart", preventNativeTouch);
    };
  }, [canvasRef, canControl]);

  // Chamado quando uma pinça começa: o que o primeiro dedo estava fazendo
  // (clique pendente, scroll ou toque longo) é descartado, sem gerar clique indevido.
  function cancelMouseGesture() {
    clearLongPressTimer();
    touchPendingRef.current = null;
    touchScrollRef.current = null;
    handleLostPointerCapture();
  }

  function handlePointerDown(event: ReactPointerEvent<HTMLCanvasElement>) {
    if (zoom.handlePointerDown(event, cancelMouseGesture)) return;
    if (!canControl) return;

    const button = getMouseButton(event.button);
    if (!button) return;

    const coords = toRemoteCoords(
      event,
      remoteScreenWidth,
      remoteScreenHeight
    );
    if (!coords) return;

    event.preventDefault();

    // Captura o ponteiro para permitir arrastar e soltar.
    event.currentTarget.setPointerCapture(event.pointerId);

    // No toque, espera para saber se é clique, toque longo (botão direito), scroll ou pinça.
    if (event.pointerType === "touch") {
      clearLongPressTimer();
      touchScrollRef.current = null;
      touchPendingRef.current = {
        button,
        x: coords.x,
        y: coords.y,
        clientX: event.clientX,
        clientY: event.clientY,
      };

      longPressTimerRef.current = window.setTimeout(() => {
        longPressTimerRef.current = null;
        const pending = touchPendingRef.current;
        if (!pending) return;

        touchPendingRef.current = null;
        lastTapRef.current = null;

        navigator.vibrate?.(25);
        const rippleId = Date.now();
        setTouchRipple({ x: pending.clientX, y: pending.clientY, id: rippleId });
        window.setTimeout(() => {
          setTouchRipple((current) => (current?.id === rippleId ? null : current));
        }, 400);

        send({ type: "MOUSE_BUTTON_DOWN", button: "RIGHT", x: pending.x, y: pending.y });
        send({ type: "MOUSE_BUTTON_UP", button: "RIGHT", x: pending.x, y: pending.y });
      }, LONG_PRESS_DELAY_MS);
      return;
    }

    pressedMouseButtonRef.current = button;

    send({ type: "MOUSE_BUTTON_DOWN", button, x: coords.x, y: coords.y });
  }

  function handlePointerMove(event: ReactPointerEvent<HTMLCanvasElement>) {
    if (zoom.handlePointerMove(event)) return;
    if (!canControl) return;

    // Scroll contínuo com 1 dedo no celular (sem pressionar botão do mouse e sem selecionar texto).
    const activeScroll = touchScrollRef.current;
    if (event.pointerType === "touch" && activeScroll?.active) {
      const dy = event.clientY - activeScroll.lastClientY;
      activeScroll.lastClientY = event.clientY;
      activeScroll.accumY += dy;

      const notches = Math.trunc(-activeScroll.accumY / TOUCH_SCROLL_PX_PER_NOTCH);
      if (notches !== 0) {
        activeScroll.accumY += notches * TOUCH_SCROLL_PX_PER_NOTCH;
        send({
          type: "MOUSE_WHEEL",
          x: activeScroll.anchorX,
          y: activeScroll.anchorY,
          deltaY: notches,
        });
      }
      return;
    }

    const pending = touchPendingRef.current;

    if (pending) {
      const moved = Math.hypot(
        event.clientX - pending.clientX,
        event.clientY - pending.clientY
      );

      // Ainda dentro da folga: pode ser um toque simples, toque longo ou uma pinça.
      if (moved < TAP_SLOP) return;

      clearLongPressTimer();
      touchPendingRef.current = null;

      const initialDy = event.clientY - pending.clientY;
      const initialNotches = Math.trunc(-initialDy / TOUCH_SCROLL_PX_PER_NOTCH);
      touchScrollRef.current = {
        active: true,
        anchorX: pending.x,
        anchorY: pending.y,
        lastClientY: event.clientY,
        accumY: initialDy + initialNotches * TOUCH_SCROLL_PX_PER_NOTCH,
      };

      send({ type: "MOUSE_MOVE", x: pending.x, y: pending.y });
      if (initialNotches !== 0) {
        send({
          type: "MOUSE_WHEEL",
          x: pending.x,
          y: pending.y,
          deltaY: initialNotches,
        });
      }
      return;
    }

    // Limita o envio a aproximadamente 30 mensagens por segundo.
    const now = performance.now();
    if (now - lastMouseMoveAtRef.current < 33) return;
    lastMouseMoveAtRef.current = now;

    const coords = toRemoteCoords(
      event,
      remoteScreenWidth,
      remoteScreenHeight
    );
    if (!coords) return;

    send({ type: "MOUSE_MOVE", x: coords.x, y: coords.y });
  }

  function handlePointerUp(event: ReactPointerEvent<HTMLCanvasElement>) {
    clearLongPressTimer();
    if (zoom.handlePointerUp(event)) return;

    if (touchScrollRef.current?.active) {
      touchScrollRef.current = null;
      return;
    }

    // Toque simples (sem arrasto/scroll): vira um clique (ou duplo clique se próximo do anterior).
    const pending = touchPendingRef.current;

    if (pending) {
      touchPendingRef.current = null;

      const now = Date.now();
      const prevTap = lastTapRef.current;
      const isDoubleTap =
        prevTap !== null &&
        now - prevTap.at <= DOUBLE_TAP_DELAY_MS &&
        Math.hypot(pending.clientX - prevTap.clientX, pending.clientY - prevTap.clientY) <=
          DOUBLE_TAP_MAX_DIST;

      const clickX = isDoubleTap ? prevTap.x : pending.x;
      const clickY = isDoubleTap ? prevTap.y : pending.y;

      lastTapRef.current = isDoubleTap
        ? null
        : {
            at: now,
            x: pending.x,
            y: pending.y,
            clientX: pending.clientX,
            clientY: pending.clientY,
          };

      send({
        type: "MOUSE_BUTTON_DOWN",
        button: pending.button,
        x: clickX,
        y: clickY,
      });
      send({
        type: "MOUSE_BUTTON_UP",
        button: pending.button,
        x: clickX,
        y: clickY,
      });
      return;
    }

    const button = pressedMouseButtonRef.current;
    if (!button) return;

    // Limpa o estado local mesmo se a conexão tiver sido perdida.
    pressedMouseButtonRef.current = null;

    const coords =
      remoteScreenWidth && remoteScreenHeight
        ? toRemoteCoords(event, remoteScreenWidth, remoteScreenHeight)
        : null;

    send({
      type: "MOUSE_BUTTON_UP",
      button,
      x: coords?.x ?? 0,
      y: coords?.y ?? 0,
    });
  }

  function handlePointerCancel(event: ReactPointerEvent<HTMLCanvasElement>) {
    clearLongPressTimer();
    zoom.handlePointerUp(event);
    touchPendingRef.current = null;
    touchScrollRef.current = null;
    handleLostPointerCapture();
  }

  function handleWheel(event: ReactWheelEvent<HTMLCanvasElement>) {
    // Ctrl + wheel é reservado para zoom no useZoomPan.
    if (event.ctrlKey || !canControl) return;
    if (event.deltaY === 0) return;

    const coords = toRemoteCoords(event, remoteScreenWidth, remoteScreenHeight);
    if (!coords) return;

    const notches = Math.sign(event.deltaY) * Math.max(1, Math.round(Math.abs(event.deltaY) / 100));
    send({
      type: "MOUSE_WHEEL",
      x: coords.x,
      y: coords.y,
      deltaY: notches,
    });
  }

  return (
    <div
      ref={sessionRef}
      className={`session ${hasFrame ? "session-live" : ""}`}
      role="dialog"
      aria-modal="true"
      aria-label={`Sessão remota com ${computerName}`}
      onContextMenu={(event) => event.preventDefault()}
    >
      {/* Track de vídeo H.264 (#34) sob o canvas: mesma geometria
          (object-fit contain + zoom), sem capturar input. */}
      <video
        ref={videoRef}
        className="session-image session-video"
        style={{
          // opacity, não display:none: elemento escondido pode não
          // apresentar frames (requestVideoFrameCallback nunca
          // dispara e o vídeo nunca ativa). O canvas opaco por
          // cima cobre até a ativação.
          display: hasFrame ? "block" : "none",
          opacity: videoActive ? 1 : 0,
          transform: `translate(${zoom.view.x}px, ${zoom.view.y}px) scale(${zoom.view.scale})`,
        }}
        autoPlay
        muted
        playsInline
        aria-label={`Tela de ${computerName} (vídeo)`}
      />
      {/* Mantém o canvas montado desde o início da sessão para que o primeiro
          keyframe já possa ser pintado assim que chegar pelo WebSocket.
          Com o vídeo ativo ele fica transparente por cima, só como
          superfície de input/zoom. */}
      <canvas
        ref={canvasRef}
        className={`session-image ${zoom.panActive ? "session-image-pan" : ""}`}
        style={{
          display: hasFrame ? "block" : "none",
          opacity: videoActive ? 0 : 1,
          transform: `translate(${zoom.view.x}px, ${zoom.view.y}px) scale(${zoom.view.scale})`,
        }}
        aria-label={`Tela de ${computerName}`}
        onPointerMove={handlePointerMove}
        onPointerDown={handlePointerDown}
        onPointerUp={handlePointerUp}
        onLostPointerCapture={handleLostPointerCapture}
        onPointerCancel={handlePointerCancel}
        onWheel={handleWheel}
        onContextMenu={(event) => event.preventDefault()}
      />

      {/* Input de arquivo sempre montado, fora do bloco hasFrame/menu:
          se a conexão cair com o seletor aberto no celular, o input
          não pode sair do DOM — senão o arquivo escolhido se perde
          e nada é enviado quando a conexão volta. O envio em si
          aguarda o canal reconectar (useFileTransfer). */}
      <input
        ref={fileInputRef}
        type="file"
        hidden
        onChange={(event) => {
          const file = event.target.files?.[0];
          event.target.value = "";
          if (file) {
            setIsControlsOpen(false);
            void fileTransfer.sendFile(file);
          }
        }}
      />

      {touchRipple && (
        <span
          key={touchRipple.id}
          className="touch-ripple"
          style={{ left: touchRipple.x, top: touchRipple.y }}
          aria-hidden="true"
        />
      )}

      {hasFrame ? (
        <>
          {!isControlsOpen ? (
            <button
              type="button"
              className={`session-menu-trigger ${isMobile ? "session-menu-trigger-icon-only" : ""}`}
              onClick={() => setIsControlsOpen(true)}
              aria-label="Abrir menu de controles"
              title="Abrir controles da sessão"
            >
              <OrbitaSymbol size={28} />
              {/* No celular, só o ícone: o nome do PC ocupava a tela
                  da sessão (pedido do Natan). Desktop mantém nome. */}
              {!isMobile && (
                <>
                  <span className="session-menu-name">{computerName}</span>
                  <span className="session-menu-chevron" aria-hidden="true">
                    ⌄
                  </span>
                </>
              )}
              <span className="session-menu-dot" />
            </button>
          ) : (
            <aside className="session-sidebar" aria-label="Controles da sessão">
              <div className="sidebar-header">
                <OrbitaSymbol size={28} />
                <div className="sidebar-title-group">
                  <span className="toolbar-name">{computerName}</span>
                  <span className="toolbar-status">Conectado</span>
                </div>
                <button
                  type="button"
                  className="btn-icon"
                  onClick={() => setIsControlsOpen(false)}
                  aria-label="Ocultar controles"
                  title="Ocultar controles"
                >
                  <CloseIcon size={18} />
                </button>
              </div>

              <div
                className="sidebar-meta"
                title={
                  screenStatic && videoActive
                    ? "Tela parada: o agent economiza e só manda frame de manutenção; o FPS sobe na hora que algo se move"
                    : "Quadros por segundo e latência de ponta a ponta"
                }
              >
                <span>Desempenho</span>
                <span className="sidebar-perf">
                  {screenStatic && videoActive ? (
                    <>tela parada · WebRTC · H.264</>
                  ) : (
                    <>
                      {fps} FPS · {latencyMs ?? "–"} ms ·{" "}
                      {videoActive
                        ? "WebRTC · H.264"
                        : transport === "webrtc"
                          ? "WebRTC"
                          : "WS"}
                    </>
                  )}
                </span>
              </div>

              <div className="sidebar-section">
                <label className="sidebar-label" htmlFor="quality-select">
                  Qualidade da imagem
                </label>
                <select
                  id="quality-select"
                  className="toolbar-select"
                  value={qualityPreset}
                  onChange={(event) => handleQualityChange(event.target.value as QualityPreset)}
                  title="Qualidade da imagem (Baixa, Média, Alta)"
                >
                  <option value="LOW">Baixa</option>
                  <option value="MEDIUM">Média</option>
                  <option value="HIGH">Alta</option>
                </select>
              </div>

              <div className="sidebar-section">
                <span className="sidebar-label">Zoom e navegação</span>
                <div className="zoom-group" role="group" aria-label="Zoom">
                  <button
                    type="button"
                    className="btn-icon"
                    onClick={zoom.zoomOut}
                    disabled={zoom.view.scale <= 1}
                    aria-label="Diminuir zoom"
                  >
                    <MinusIcon size={18} />
                  </button>

                  <button
                    type="button"
                    className="zoom-level"
                    onClick={zoom.resetZoom}
                    disabled={zoom.view.scale <= 1}
                    aria-label="Restaurar zoom para 100%"
                    title="Restaurar zoom"
                  >
                    {Math.round(zoom.view.scale * 100)}%
                  </button>

                  <button
                    type="button"
                    className="btn-icon"
                    onClick={zoom.zoomIn}
                    aria-label="Aumentar zoom"
                  >
                    <PlusIcon size={18} />
                  </button>

                  <button
                    type="button"
                    className="btn-icon"
                    onClick={zoom.togglePanMode}
                    disabled={zoom.view.scale <= 1}
                    aria-pressed={zoom.panActive}
                    aria-label="Mover a tela"
                    title="Mover a tela (arrastar)"
                  >
                    <MoveIcon size={18} />
                  </button>
                </div>
              </div>

              <div className="sidebar-actions">
                <button
                  type="button"
                  className="sidebar-btn"
                  disabled={!fileTransfer.channelReady || !!fileTransfer.activeTransfer}
                  onClick={() => {
                    fileTransfer.markPickerOpened();
                    fileInputRef.current?.click();
                  }}
                  aria-label="Enviar arquivo"
                >
                  <UploadIcon size={18} />
                  <span>Enviar arquivo</span>
                </button>

                {isMobile && (
                  <button
                    type="button"
                    className={`sidebar-btn ${showVirtualKeyboard ? "active" : ""}`}
                    onClick={() => {
                      setShowVirtualKeyboard((prev) => {
                        const next = !prev;
                        if (next) {
                          setIsControlsOpen(false);
                          setTimeout(() => virtualInputRef.current?.focus(), 50);
                        }
                        return next;
                      });
                    }}
                    aria-label="Abrir teclado virtual"
                  >
                    <KeyboardIcon size={18} />
                    <span>{showVirtualKeyboard ? "Fechar teclado" : "Teclado virtual"}</span>
                  </button>
                )}

                <button
                  type="button"
                  className="sidebar-btn"
                  onClick={toggleFullscreen}
                  aria-label={isFullscreen ? "Sair da tela cheia" : "Tela cheia"}
                >
                  {isFullscreen ? <ShrinkIcon size={18} /> : <ExpandIcon size={18} />}
                  <span>{isFullscreen ? "Sair da tela cheia" : "Tela cheia"}</span>
                </button>

                <button type="button" className="btn btn-danger" onClick={onDisconnect}>
                  Encerrar sessão
                </button>
              </div>
            </aside>
          )}

          {isMobile && showVirtualKeyboard && (
            <form className="keyboard-panel" onSubmit={handleSendVirtualText}>
              <input
                ref={virtualInputRef}
                type="text"
                className="keyboard-input"
                value={virtualText}
                onChange={(e) => setVirtualText(e.target.value)}
                placeholder="Digite texto (acentos, ç, etc)..."
                autoFocus
              />
              <button
                type="submit"
                className="btn btn-primary"
                style={{ padding: "6px 12px", minHeight: "auto", fontSize: "13px" }}
              >
                Enviar
              </button>
              <button
                type="button"
                className="btn-icon"
                onClick={() => setShowVirtualKeyboard(false)}
                title="Fechar teclado"
                aria-label="Fechar teclado"
              >
                ✕
              </button>
            </form>
          )}

          {/* O banner de transferência e o modal de recebimento ficam FORA do
              bloco hasFrame: uma transferência pode estar ativa antes do
              primeiro frame da tela (ex.: envio logo após conectar), e antes
              o banner sumia nesse estado. */}
        </>
      ) : (
        <div className="session-loading">
          <OrbitaSymbol size={64} />
          <div className="spinner" role="status" aria-label="Carregando" />

          <div className="session-loading-text">
            <h2>Conectando a {computerName}</h2>
            <p>
              {status === "connected"
                ? "Conexão estabelecida. Aguardando a imagem da tela…"
                : statusMessage}
            </p>
          </div>

          <button type="button" className="btn btn-outline" onClick={onDisconnect}>
            Cancelar
          </button>
        </div>
      )}

      {(fileTransfer.activeTransfer || fileTransfer.transferNotice) && (
        <div className="transfer-banner" role="status" aria-live="polite">
          {fileTransfer.activeTransfer ? (
            <>
              <div className="transfer-info">
                <span className="transfer-name">
                  {fileTransfer.activeTransfer.direction === "upload"
                    ? "Enviando para o computador remoto"
                    : "Recebendo do computador remoto"}
                  : {fileTransfer.activeTransfer.fileName}
                </span>
                <span className="transfer-pct">
                  {fileTransfer.activeTransfer.progressPercent}%
                </span>
              </div>
              <div className="transfer-bytes">
                {formatBytes(fileTransfer.activeTransfer.bytesTransferred)} de{" "}
                {formatBytes(fileTransfer.activeTransfer.totalBytes)} ·{" "}
                {fileTransfer.activeTransfer.statusLabel}
              </div>
              <div className="transfer-bar">
                <div
                  className="transfer-bar-fill"
                  style={{ width: `${fileTransfer.activeTransfer.progressPercent}%` }}
                />
              </div>
              <button
                type="button"
                className="btn btn-outline btn-sm"
                onClick={fileTransfer.cancelActiveTransfer}
              >
                Cancelar
              </button>
            </>
          ) : (
            <span className="transfer-notice">{fileTransfer.transferNotice}</span>
          )}
        </div>
      )}

      {fileTransfer.incomingRequest && (
        <div
          className="modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-labelledby="incoming-file-title"
        >
          <div className="modal-card">
            <h2 id="incoming-file-title">Receber arquivo</h2>
            <p className="modal-description">
              O computador remoto deseja enviar <strong>{fileTransfer.incomingRequest.fileName}</strong>{" "}
              ({formatBytes(fileTransfer.incomingRequest.fileSize)}).
            </p>
            <div className="modal-actions">
              <button
                type="button"
                className="btn btn-primary"
                onClick={fileTransfer.acceptIncoming}
              >
                Aceitar e baixar
              </button>
              <button
                type="button"
                className="btn btn-outline"
                onClick={fileTransfer.rejectIncoming}
              >
                Recusar
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
