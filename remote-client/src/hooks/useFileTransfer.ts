import { useEffect, useRef, useState } from "react";
import { API_BASE } from "../api/http";
import { requestWsTicket } from "../api/wsTicket";
import { Sha256 } from "../utils/sha256";

const CHUNK_SIZE_BYTES = 256 * 1024; // 256 KB (limite do relay)
const MAX_BUFFERED_BYTES = 1024 * 1024; // backpressure: fila curta no celular (memória)
const KEEPALIVE_MS = 20_000;
// Tempo máximo aguardando o canal reabrir/re-registrar ao enviar
// (ex.: página suspensa no seletor de arquivos do celular).
const CHANNEL_WAIT_MS = 30_000;
// Sem nenhuma mensagem por esse tempo, o socket é considerado morto
// (meio-aberto após suspensão) e é forçado a reconectar.
const STALE_MS = 25_000;

export interface IncomingFileRequest {
  transferId: string;
  fileName: string;
  fileSize: number;
  sha256: string;
}

export interface ActiveTransferUi {
  transferId: string;
  fileName: string;
  direction: "upload" | "download";
  statusLabel: string;
  progressPercent: number;
  bytesTransferred: number;
  totalBytes: number;
}

function uuidToBytes(uuid: string): Uint8Array {
  const hex = uuid.replace(/-/g, "");
  const bytes = new Uint8Array(16);
  for (let i = 0; i < 16; i++) {
    bytes[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return bytes;
}

function bytesToUuid(bytes: Uint8Array): string {
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

// Marcador do envio em andamento: se a página recarregar no meio
// (navegador móvel descartando a aba), ao retomar a sessão avisamos
// para selecionar o arquivo de novo em vez de falhar em silêncio.
// O File em si não sobrevive ao reload, então retomar o envio
// automaticamente não é possível com segurança.
const PENDING_UPLOAD_KEY = "pendingUpload";
// Identidade desta carga de página: gerada uma vez por load do módulo.
// Um marcador gravado por outra carga (pageId diferente) significa que
// a página realmente recarregou; marcador da mesma página é só
// reconexão/remontagem do hook ao voltar do seletor — sem reload,
// sem aviso, e o envio normal não pode ser bloqueado por ele.
const PAGE_INSTANCE_ID =
  typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
    ? crypto.randomUUID()
    : `${Date.now()}-${Math.random()}`;
interface PendingUploadMark {
  remoteSessionId: string;
  fileName: string;
  stage: "picker" | "sending";
  at: number;
  pageId?: string;
}
function savePendingUpload(mark: Omit<PendingUploadMark, "pageId">) {
  try {
    sessionStorage.setItem(
      PENDING_UPLOAD_KEY,
      JSON.stringify({ ...mark, pageId: PAGE_INSTANCE_ID })
    );
    console.info("[arquivos] marcador de envio gravado:", mark.stage);
  } catch { /* sem storage */ }
}
function loadPendingUpload(): PendingUploadMark | null {
  try {
    const raw = sessionStorage.getItem(PENDING_UPLOAD_KEY);
    return raw ? (JSON.parse(raw) as PendingUploadMark) : null;
  } catch { return null; }
}
function clearPendingUpload(motivo: string) {
  try { sessionStorage.removeItem(PENDING_UPLOAD_KEY); } catch { /* sem storage */ }
  console.info("[arquivos] marcador de envio limpo:", motivo);
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => window.setTimeout(resolve, ms));
}

function generateUuid(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  // Fallback para HTTP na rede local (crypto.getRandomValues funciona sem HTTPS)
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);
  bytes[6] = (bytes[6] & 0x0f) | 0x40;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  return bytesToUuid(bytes);
}

export function useFileTransfer(remoteSessionId: string | null, enabled: boolean) {
  const [channelReady, setChannelReady] = useState(false);
  const [incomingRequest, setIncomingRequest] = useState<IncomingFileRequest | null>(null);
  const [activeTransfer, setActiveTransfer] = useState<ActiveTransferUi | null>(null);
  const [transferNotice, setTransferNotice] = useState<string | null>(null);

  const socketRef = useRef<WebSocket | null>(null);
  const outgoingRef = useRef<{
    transferId: string;
    file: File;
    cancelled: boolean;
  } | null>(null);
  const incomingDataRef = useRef<{
    transferId: string;
    fileName: string;
    fileSize: number;
    expectedSha256: string;
    chunks: BlobPart[];
    bytesReceived: number;
    hasher: Sha256;
  } | null>(null);
  // Aguarda a confirmação do agent após o último chunk (FILE_TRANSFER_RECEIVED).
  // Sem ela, o banner ficaria preso em "Aguardando confirmação..." se o agent
  // for uma versão antiga que não envia a confirmação: após 30s, considera
  // enviado (comportamento anterior) em vez de travar a UI.
  const confirmTimeoutRef = useRef<number | null>(null);
  // Espelho síncrono de channelReady + fila de quem aguarda o canal.
  const channelReadyRef = useRef(false);
  const readyWaitersRef = useRef<Array<() => void>>([]);
  const lastMessageAtRef = useRef(0);
  // Reconexão imediata (sem esperar o backoff), definida no efeito.
  const reconnectNowRef = useRef<(() => void) | null>(null);

  function setReady(ready: boolean) {
    channelReadyRef.current = ready;
    setChannelReady(ready);
    if (ready) {
      const waiters = readyWaitersRef.current;
      readyWaitersRef.current = [];
      waiters.forEach((resolve) => resolve());
    }
  }

  function waitForChannel(timeoutMs: number): Promise<boolean> {
    if (channelReadyRef.current) return Promise.resolve(true);
    reconnectNowRef.current?.();
    return new Promise((resolve) => {
      const timer = window.setTimeout(() => resolve(channelReadyRef.current), timeoutMs);
      readyWaitersRef.current.push(() => {
        window.clearTimeout(timer);
        resolve(true);
      });
    });
  }

  function clearConfirmTimeout() {
    if (confirmTimeoutRef.current !== null) {
      window.clearTimeout(confirmTimeoutRef.current);
      confirmTimeoutRef.current = null;
    }
  }

  useEffect(() => {
    if (!enabled || !remoteSessionId) {
      setReady(false);
      setIncomingRequest(null);
      setActiveTransfer(null);
      return;
    }

    let cancelled = false;
    let reconnectTimer: number | null = null;
    // Pedido de ticket em andamento: evita abrir dois canais quando o
    // retorno do seletor e o timer de reconexão chamam juntos.
    let opening = false;

    function scheduleChannelRetry(retry: number) {
      if (cancelled || reconnectTimer !== null) return;
      const delay = Math.min(1000 * 2 ** retry, 10_000);
      console.info("[arquivos] canal caiu, reconectando em", delay, "ms");
      reconnectTimer = window.setTimeout(() => {
        reconnectTimer = null;
        if (!cancelled) void openChannel(retry + 1);
      }, delay);
    }

    // Reload no meio do envio/seletor: avisa claramente em vez de o
    // arquivo simplesmente não ir. Só é reload de verdade se o
    // marcador foi gravado por outra carga de página (pageId
    // diferente): reconexão da sessão ou remontagem do hook ao
    // voltar do seletor, na mesma página, NÃO é reload — nesse caso
    // o marcador continua valendo (o usuário ainda pode estar
    // selecionando/enviando) e nenhum aviso aparece.
    const mark = loadPendingUpload();
    if (mark) {
      const mesmaPagina = mark.pageId === PAGE_INSTANCE_ID;
      console.info(
        "[arquivos] marcador lido na ativação do canal:",
        mark.stage,
        mesmaPagina ? "(mesma página, sem aviso)" : "(outra página: reload)"
      );
      if (!mesmaPagina && !outgoingRef.current) {
        clearPendingUpload("reload detectado na retomada");
        if (mark.remoteSessionId === remoteSessionId) {
          setTransferNotice(
            mark.stage === "sending"
              ? `O envio de ${mark.fileName} foi interrompido porque a página recarregou. Selecione o arquivo de novo para enviar.`
              : "A página recarregou durante a seleção do arquivo. Selecione o arquivo de novo para enviar."
          );
          window.setTimeout(() => setTransferNotice(null), 15_000);
        }
      }
    }

    reconnectNowRef.current = () => {
      if (cancelled || channelReadyRef.current) return;
      const socket = socketRef.current;
      if (socket && socket.readyState === WebSocket.OPEN) {
        // Aberto mas sem registro confirmado: pode estar meio-aberto
        // (página suspensa). Se está mudo há muito tempo, derruba
        // para o onclose reconectar; senão, aguarda o READY.
        if (Date.now() - lastMessageAtRef.current > STALE_MS) socket.close();
        return;
      }
      if (socket && socket.readyState === WebSocket.CONNECTING) return;
      if (reconnectTimer !== null) {
        window.clearTimeout(reconnectTimer);
        reconnectTimer = null;
        void openChannel(0);
        return;
      }
      // Sem socket e sem timer (ex.: o pedido de ticket falhou ao
      // voltar da suspensão): abre agora em vez de não fazer nada e
      // deixar o envio esperando o canal até o timeout.
      if (!socket && !opening) void openChannel(0);
    };

    // Ao voltar do seletor de arquivos / desbloquear a tela, confere
    // se o canal sobreviveu à suspensão; se estiver morto, reconecta
    // já em vez de esperar o próximo envio falhar.
    const onResume = () => {
      if (document.visibilityState === "visible") reconnectNowRef.current?.();
    };
    document.addEventListener("visibilitychange", onResume);
    window.addEventListener("online", onResume);

    // Abre o canal de arquivos com um ticket de uso único (POST /ws/ticket).
    // Se o handshake falhar antes de abrir (o ticket pode expirar nos
    // segundos entre pedir e conectar), tenta uma única vez com um ticket
    // novo. Cada conexão precisa do seu próprio ticket.
    async function openChannel(retry: number) {
      if (opening) return;
      opening = true;
      const ticket = await requestWsTicket().catch(() => null);
      opening = false;
      if (cancelled) return;
      if (!ticket) {
        // Falha transitória ao pedir o ticket (rede ainda voltando
        // da suspensão do celular) não pode matar o canal: sem
        // reagendar, nenhum socket existe, nenhum timer roda e o
        // envio só falha depois dos 30s de espera. Tenta de novo
        // com backoff, igual à queda do socket.
        console.warn("[arquivos] ticket do canal falhou, tentando de novo");
        scheduleChannelRetry(retry);
        return;
      }

      const protocol = window.location.protocol === "https:" ? "wss:" : "ws:";
      const url = new URL(`${protocol}//${window.location.host}${API_BASE}/ws/files/client`);
      url.searchParams.set("ticket", ticket);

      const socket = new WebSocket(url);
      socket.binaryType = "arraybuffer";
      socketRef.current = socket;

      // Verdadeiro depois do primeiro onopen: distingue falha de handshake
      // de uma queda no meio da sessão.
      let opened = false;
      // Keepalive: no celular, abrir o seletor de arquivos suspende a
      // página e conexões ociosas caem em segundos sem tráfego.
      const keepalive = window.setInterval(() => {
        if (socket.readyState === WebSocket.OPEN) {
          socket.send(JSON.stringify({ type: "PING" }));
        }
      }, KEEPALIVE_MS);

      socket.onopen = () => {
        if (socketRef.current !== socket) return;
        opened = true;
        socket.send(
          JSON.stringify({
            type: "FILE_CHANNEL_REGISTER",
            remoteSessionId,
          })
        );
      };

      socket.onmessage = (event: MessageEvent) => {
        if (socketRef.current !== socket) return;
        lastMessageAtRef.current = Date.now();

        if (typeof event.data !== "string") {
          const buf = event.data instanceof ArrayBuffer ? new Uint8Array(event.data) : null;
          if (!buf || buf.length <= 16) return;

          const transferId = bytesToUuid(buf.subarray(0, 16));
          const chunk = buf.slice(16);
          const current = incomingDataRef.current;
          if (!current || current.transferId !== transferId) return;

          current.chunks.push(chunk);
          current.hasher.update(chunk);
          current.bytesReceived += chunk.length;

          const pct = Math.min(100, Math.round((current.bytesReceived / current.fileSize) * 100));
          setActiveTransfer({
            transferId,
            fileName: current.fileName,
            direction: "download",
            statusLabel: "Recebendo...",
            progressPercent: pct,
            bytesTransferred: current.bytesReceived,
            totalBytes: current.fileSize,
          });
          return;
        }

        let msg: Record<string, unknown>;
        try {
          msg = JSON.parse(event.data) as Record<string, unknown>;
        } catch {
          return;
        }

        switch (msg.type) {
          case "FILE_CHANNEL_READY":
            console.info("[arquivos] canal pronto");
            setReady(true);
            break;

          case "PONG":
            break;

          case "FILE_TRANSFER_REQUEST":
            setIncomingRequest({
              transferId: String(msg.transferId ?? ""),
              fileName: String(msg.fileName ?? ""),
              fileSize: Number(msg.fileSize ?? 0),
              sha256: String(msg.sha256 ?? ""),
            });
            break;

          case "FILE_TRANSFER_ACCEPT": {
            const out = outgoingRef.current;
            if (out && out.transferId === msg.transferId) {
              void streamOutgoingFile(out.transferId, out.file);
            }
            break;
          }

          case "FILE_TRANSFER_REJECT": {
            const out = outgoingRef.current;
            if (out && out.transferId === msg.transferId) {
              outgoingRef.current = null;
              clearConfirmTimeout();
              clearPendingUpload("envio recusado");
              setActiveTransfer(null);
              showNotice("Envio recusado pelo computador remoto.");
            }
            break;
          }

          case "FILE_TRANSFER_CANCEL": {
            const currentOut = outgoingRef.current;
            if (currentOut && currentOut.transferId === msg.transferId) {
              currentOut.cancelled = true;
              outgoingRef.current = null;
            }
            clearConfirmTimeout();
            clearPendingUpload("transferência cancelada");
            if (incomingDataRef.current?.transferId === msg.transferId) {
              incomingDataRef.current = null;
            }
            setIncomingRequest((curr) => (curr?.transferId === msg.transferId ? null : curr));
            setActiveTransfer(null);
            showNotice("Transferência cancelada.");
            break;
          }

          case "FILE_TRANSFER_COMPLETE": {
            const current = incomingDataRef.current;
            if (!current || current.transferId !== msg.transferId) break;
            incomingDataRef.current = null;
            setActiveTransfer(null);

            const actualSha = current.hasher.digestHex();
            const expectedSha = String(msg.sha256 ?? "") || current.expectedSha256;
            if (!expectedSha || expectedSha.toLowerCase() !== actualSha) {
              showNotice("Falha de integridade (SHA-256 inválido). Download descartado.");
              break;
            }

            const blob = new Blob(current.chunks);
            const downloadUrl = URL.createObjectURL(blob);
            const anchor = document.createElement("a");
            anchor.href = downloadUrl;
            anchor.download = current.fileName;
            anchor.click();
            URL.revokeObjectURL(downloadUrl);
            showNotice(`Arquivo recebido: ${current.fileName}`);
            break;
          }

          case "FILE_TRANSFER_RECEIVED": {
            // Confirmação do agent: o arquivo foi gravado e verificado no PC remoto.
            const out = outgoingRef.current;
            if (out && out.transferId === msg.transferId) {
              outgoingRef.current = null;
              clearConfirmTimeout();
              clearPendingUpload("arquivo salvo");
              setActiveTransfer(null);
              showNotice(`Arquivo salvo no computador remoto: ${out.file.name}`);
            }
            break;
          }

          case "FILE_TRANSFER_FAILED": {
            const out = outgoingRef.current;
            if (out && out.transferId === msg.transferId) {
              outgoingRef.current = null;
              clearConfirmTimeout();
              clearPendingUpload("falha ao salvar");
              setActiveTransfer(null);
              showNotice(
                `O computador remoto não conseguiu salvar o arquivo: ${String(msg.reason ?? "erro desconhecido")}`
              );
            }
            break;
          }

          case "ERROR": {
            // Erro do canal de arquivos nunca derruba a sessão de tela.
            console.warn("[arquivos] erro do canal:", msg.message);
            const out = outgoingRef.current;
            if (out) {
              outgoingRef.current = null;
              clearConfirmTimeout();
              clearPendingUpload("erro do canal");
            }
            setActiveTransfer(null);
            showNotice(
              msg.message === "Target file channel is offline"
                ? "O canal de arquivos do computador remoto não está pronto. Tente de novo em alguns segundos."
                : String(msg.message ?? "Erro na transferência.")
            );
            break;
          }
        }
      };

      socket.onclose = () => {
        window.clearInterval(keepalive);
        if (socketRef.current === socket) {
          socketRef.current = null;
          setReady(false);
        }
        if (cancelled) return;
        // Falha de handshake (ticket expirado) ou queda no meio da
        // sessão (ex.: navegador do celular suspenso no seletor de
        // arquivos): reconecta e registra de novo na mesma sessão
        // remota, com backoff, sem derrubar a sessão de tela.
        const delay = opened ? Math.min(1000 * 2 ** retry, 10_000) : 500;
        console.info("[arquivos] canal caiu, reconectando em", delay, "ms");
        reconnectTimer = window.setTimeout(() => {
          reconnectTimer = null;
          if (!cancelled) void openChannel(retry + 1);
        }, delay);
      };
    }

    void openChannel(0);

    return () => {
      cancelled = true;
      document.removeEventListener("visibilitychange", onResume);
      window.removeEventListener("online", onResume);
      reconnectNowRef.current = null;
      if (reconnectTimer !== null) window.clearTimeout(reconnectTimer);
      clearConfirmTimeout();
      if (outgoingRef.current) {
        outgoingRef.current.cancelled = true;
        outgoingRef.current = null;
      }
      incomingDataRef.current = null;
      const socket = socketRef.current;
      socketRef.current = null;
      if (socket && socket.readyState < WebSocket.CLOSING) {
        socket.close(1000, "Session closed");
      }
    };
  }, [enabled, remoteSessionId]);

  function showNotice(text: string) {
    setTransferNotice(text);
    window.setTimeout(() => {
      setTransferNotice((curr) => (curr === text ? null : curr));
    }, 4500);
  }

  async function sendFile(file: File) {
    if (file.size <= 0) {
      clearPendingUpload("arquivo vazio");
      showNotice("Não é possível enviar arquivo vazio.");
      return;
    }
    if (!remoteSessionId) {
      clearPendingUpload("sem sessão");
      showNotice("Canal de arquivos não está conectado.");
      return;
    }
    // Arquivo selecionado: o marcador do seletor é substituído já
    // pelo de envio (mesma página). Se a página recarregar daqui em
    // diante, o aviso é o de envio interrompido; sem reload, nenhum
    // marcador bloqueia ou gera aviso — o envio segue normal.
    savePendingUpload({
      remoteSessionId,
      fileName: file.name,
      stage: "sending",
      at: Date.now(),
    });
    // O canal pode ter caído enquanto o seletor de arquivos estava
    // aberto (página suspensa no celular): aguarda reabrir e
    // re-registrar em vez de falhar na hora.
    if (!channelReadyRef.current) {
      setActiveTransfer({
        transferId: "aguardando-canal",
        fileName: file.name,
        direction: "upload",
        statusLabel: "Reconectando canal de arquivos...",
        progressPercent: 0,
        bytesTransferred: 0,
        totalBytes: file.size,
      });
      const ready = await waitForChannel(CHANNEL_WAIT_MS);
      if (!ready) {
        clearPendingUpload("canal não reconectou");
        setActiveTransfer(null);
        showNotice("Canal de arquivos não reconectou. Confira a conexão e tente de novo.");
        return;
      }
    }
    const socket = socketRef.current;
    if (!socket || socket.readyState !== WebSocket.OPEN) {
      clearPendingUpload("canal fechado ao enviar");
      setActiveTransfer(null);
      showNotice("Canal de arquivos não está conectado.");
      return;
    }

    const transferId = generateUuid();
    // O pedido vai imediatamente: o SHA-256 é calculado durante o envio
    // e segue no FILE_TRANSFER_COMPLETE. Antes o arquivo inteiro era
    // lido/hashado (JS puro) antes do pedido, e o aceite demorava
    // proporcionalmente ao tamanho.
    outgoingRef.current = { transferId, file, cancelled: false };

    setActiveTransfer({
      transferId,
      fileName: file.name,
      direction: "upload",
      statusLabel: "Aguardando aprovação...",
      progressPercent: 0,
      bytesTransferred: 0,
      totalBytes: file.size,
    });

    try {
      socket.send(
        JSON.stringify({
          type: "FILE_TRANSFER_REQUEST",
          remoteSessionId,
          transferId,
          fileName: file.name,
          fileSize: file.size,
          sha256: "",
        })
      );
    } catch {
      outgoingRef.current = null;
      clearPendingUpload("falha ao iniciar envio");
      setActiveTransfer(null);
      showNotice("Não foi possível iniciar o envio. Tente de novo.");
    }
  }

  async function streamOutgoingFile(transferId: string, file: File) {
    const idBytes = uuidToBytes(transferId);
    const hasher = new Sha256();
    let lastProgressAt = 0;
    let chunkIndex = 0;
    try {

    for (let offset = 0; offset < file.size; offset += CHUNK_SIZE_BYTES) {
      const out = outgoingRef.current;
      const socket = socketRef.current;
      if (!out || out.cancelled || out.transferId !== transferId || !socket || socket.readyState !== WebSocket.OPEN) {
        return;
      }

      // Backpressure: espera a fila do socket drenar em vez de ritmo
      // fixo; em rede rápida isso libera a vazão, no celular não
      // acumula o arquivo inteiro na memória.
      while (socket.bufferedAmount > MAX_BUFFERED_BYTES) {
        await sleep(10);
        if (outgoingRef.current?.transferId !== transferId || outgoingRef.current.cancelled) return;
      }

      const slice = await file.slice(offset, offset + CHUNK_SIZE_BYTES).arrayBuffer();
      const chunkBytes = new Uint8Array(slice);
      hasher.update(chunkBytes);
      const frame = new Uint8Array(16 + chunkBytes.length);
      frame.set(idBytes, 0);
      frame.set(chunkBytes, 16);

      socket.send(frame.buffer);

      const sent = Math.min(file.size, offset + chunkBytes.length);
      // Progresso no máximo ~5x/s e respiro periódico para a pintura
      // da tela/GC: hash + envio não podem monopolizar o celular a
      // ponto de o navegador descartar a página.
      if (Date.now() - lastProgressAt >= 200 || sent === file.size) {
        lastProgressAt = Date.now();
        setActiveTransfer({
          transferId,
          fileName: file.name,
          direction: "upload",
          statusLabel: "Enviando...",
          progressPercent: Math.round((sent / file.size) * 100),
          bytesTransferred: sent,
          totalBytes: file.size,
        });
      }
      if (++chunkIndex % 4 === 0) await sleep(0);
    }
    } catch {
      if (outgoingRef.current?.transferId === transferId) {
        outgoingRef.current = null;
        clearPendingUpload("envio interrompido");
        setActiveTransfer(null);
        showNotice("O envio foi interrompido. Selecione o arquivo de novo para tentar outra vez.");
      }
      return;
    }

    const socket = socketRef.current;
    if (outgoingRef.current?.transferId === transferId && !outgoingRef.current.cancelled && socket?.readyState === WebSocket.OPEN) {
      socket.send(
        JSON.stringify({
          type: "FILE_TRANSFER_COMPLETE",
          transferId,
          sha256: hasher.digestHex(),
        })
      );
      // Não marca como "enviado" ainda: o agent confirma com
      // FILE_TRANSFER_RECEIVED após gravar e verificar o SHA-256.
      // Antes disso o arquivo podia sumir no agent e o cliente jurar que enviou.
      setActiveTransfer({
        transferId,
        fileName: file.name,
        direction: "upload",
        statusLabel: "Aguardando confirmação do computador remoto...",
        progressPercent: 100,
        bytesTransferred: file.size,
        totalBytes: file.size,
      });
      clearConfirmTimeout();
      confirmTimeoutRef.current = window.setTimeout(() => {
        confirmTimeoutRef.current = null;
        if (outgoingRef.current?.transferId === transferId) {
          outgoingRef.current = null;
          clearPendingUpload("confirmação por timeout");
          setActiveTransfer(null);
          showNotice(`Arquivo enviado: ${file.name}`);
        }
      }, 30_000);
    }
  }

  function acceptIncoming() {
    const req = incomingRequest;
    const socket = socketRef.current;
    if (!req || !socket || socket.readyState !== WebSocket.OPEN) return;

    setIncomingRequest(null);
    incomingDataRef.current = {
      transferId: req.transferId,
      fileName: req.fileName,
      fileSize: req.fileSize,
      expectedSha256: req.sha256,
      chunks: [],
      bytesReceived: 0,
      hasher: new Sha256(),
    };
    setActiveTransfer({
      transferId: req.transferId,
      fileName: req.fileName,
      direction: "download",
      statusLabel: "Recebendo...",
      progressPercent: 0,
      bytesTransferred: 0,
      totalBytes: req.fileSize,
    });
    socket.send(
      JSON.stringify({
        type: "FILE_TRANSFER_ACCEPT",
        transferId: req.transferId,
      })
    );
  }

  function rejectIncoming() {
    const req = incomingRequest;
    const socket = socketRef.current;
    setIncomingRequest(null);
    if (req && socket?.readyState === WebSocket.OPEN) {
      socket.send(
        JSON.stringify({
          type: "FILE_TRANSFER_REJECT",
          transferId: req.transferId,
          reason: "Recusado pelo usuário",
        })
      );
    }
  }

  function cancelActiveTransfer() {
    const current = activeTransfer;
    const socket = socketRef.current;
    if (!current) return;

    clearConfirmTimeout();
    clearPendingUpload("cancelado pelo usuário");
    if (outgoingRef.current?.transferId === current.transferId) {
      outgoingRef.current.cancelled = true;
      outgoingRef.current = null;
    }
    if (incomingDataRef.current?.transferId === current.transferId) {
      incomingDataRef.current = null;
    }
    setActiveTransfer(null);

    if (socket?.readyState === WebSocket.OPEN) {
      socket.send(
        JSON.stringify({
          type: "FILE_TRANSFER_CANCEL",
          transferId: current.transferId,
        })
      );
    }
  }

  // Chamado ao abrir o seletor de arquivos: se a página recarregar
  // com o seletor aberto, a retomada avisa para selecionar de novo.
  function markPickerOpened() {
    if (remoteSessionId) {
      savePendingUpload({ remoteSessionId, fileName: "", stage: "picker", at: Date.now() });
    }
  }
  function clearPickerMark() {
    const mark = loadPendingUpload();
    // Só limpa marcador desta página (voltou do seletor sem
    // selecionar). Marcador de outra página é reload real: quem
    // limpa é a leitura na ativação do canal, junto com o aviso.
    if (mark?.stage === "picker" && mark.pageId === PAGE_INSTANCE_ID) {
      clearPendingUpload("voltou do seletor sem selecionar");
    }
  }

  return {
    channelReady,
    markPickerOpened,
    clearPickerMark,
    incomingRequest,
    activeTransfer,
    transferNotice,
    sendFile,
    acceptIncoming,
    rejectIncoming,
    cancelActiveTransfer,
  };
}
