import { useEffect, useRef, useState } from "react";
import { API_BASE } from "../api/http";
import { requestWsTicket } from "../api/wsTicket";
import { Sha256 } from "../utils/sha256";
import { DcReassembler, FRAG_MAX_MESSAGE, sendFragmented } from "../utils/dcFragment";

const CHUNK_SIZE_BYTES = 256 * 1024; // 256 KB (limite do relay)
// No data channel WebRTC o teto negociado do SCTP pode ser 64 KB
// ou menos: o chunk vai em sub-frames de 64 KB com o mesmo header
// de 16 bytes e cada sub-frame é fragmentado em ≤16 KB
// (dcFragment) quando o agent anunciou remontagem; o outro lado
// só concatena os dados (hash inalterado).
const DC_SUBCHUNK_BYTES = 64 * 1024;
const MAX_BUFFERED_BYTES = 1024 * 1024; // backpressure: fila curta no celular (memória)
const KEEPALIVE_MS = 20_000;
// Envio escolhido com o canal caído (ex.: página suspensa no seletor
// de arquivos do celular) fica pendente e é (re)enviado sozinho quando
// o canal volta — sem desistir aos 30s e sem pedir para escolher de
// novo. O teto abaixo só encerra se a reconexão nunca acontecer.
const PENDING_SEND_MAX_MS = 120_000;
const PENDING_RETRY_MS = 3_000;
// Sem nenhuma mensagem por esse tempo, o socket é considerado morto
// (meio-aberto após suspensão) e é forçado a reconectar.
const STALE_MS = 25_000;

export interface IncomingFileRequest {
  transferId: string;
  fileName: string;
  fileSize: number;
  sha256: string;
  chunkOffset: boolean;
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
  transferId?: string;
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

// Envio pendente FORA do ciclo de vida do componente: o
// RemoteScreen desmonta quando a sessão cai de vez (status
// disconnected/error) e a página pode recarregar com o seletor
// aberto no celular (aba descartada). Guardar o File só num ref do
// hook perdia o envio nesses dois caminhos — era a causa do
// "foi interrompido... selecione de novo" mesmo com a conexão
// voltando. Agora: memória do módulo (sobrevive a desmontar/
// remontar na mesma página) + IndexedDB (sobrevive ao reload;
// o Blob é restaurado e enviado sozinho na retomada).
// Estágio do envio pendente: sobrevive à reconexão/reload junto
// com o transferId estável. Pedido já enviado/aceito NÃO vira um
// pedido novo na retomada — o mesmo transferId é reapresentado e
// o agent responde o estado atual (consentimento aberto, aceite
// com receivedBytes ou desfecho), sem consentimento/download
// duplicados.
type PendingSendStage = "queued" | "requested" | "accepted" | "streaming" | "completing";
interface PendingSend {
  file: File;
  queuedAt: number;
  remoteSessionId: string | null;
  computerId: string | null;
  transferId: string;
  stage: PendingSendStage;
}
let modulePendingSend: PendingSend | null = null;
// Geração do pendente: um put no IndexedDB que termina depois do
// envio já ter acabado não pode ressuscitar a entrada.
let pendingGeneration = 0;

const IDB_NAME = "orbita-file-transfer";
const IDB_STORE = "pending";
const IDB_KEY = "upload";
// Pendente restaurado só vale se for recente: arquivo escolhido
// há muito tempo não é enviado de surpresa numa sessão nova.
const PENDING_RESTORE_MAX_MS = 30 * 60_000;

interface StoredPendingSend {
  remoteSessionId: string | null;
  computerId: string | null;
  fileName: string;
  fileType: string;
  blob: Blob;
  queuedAt: number;
  transferId?: string;
  stage?: PendingSendStage;
}

function idbOpen(): Promise<IDBDatabase | null> {
  return new Promise((resolve) => {
    try {
      const req = indexedDB.open(IDB_NAME, 1);
      req.onupgradeneeded = () => {
        req.result.createObjectStore(IDB_STORE);
      };
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => resolve(null);
    } catch {
      resolve(null);
    }
  });
}

async function idbPutPending(pending: PendingSend, generation: number) {
  const db = await idbOpen();
  if (!db) {
    console.warn("[arquivos] IndexedDB indisponível: envio pendente só em memória");
    return;
  }
  const value: StoredPendingSend = {
    remoteSessionId: pending.remoteSessionId,
    computerId: pending.computerId,
    fileName: pending.file.name,
    fileType: pending.file.type,
    blob: pending.file,
    queuedAt: pending.queuedAt,
    transferId: pending.transferId,
    stage: pending.stage,
  };
  await new Promise<void>((resolve) => {
    try {
      const tx = db.transaction(IDB_STORE, "readwrite");
      tx.objectStore(IDB_STORE).put(value, IDB_KEY);
      tx.oncomplete = () => resolve();
      tx.onerror = () => resolve();
    } catch {
      resolve();
    }
  });
  db.close();
  if (generation !== pendingGeneration) {
    // O envio acabou enquanto gravava: apaga para não ressuscitar.
    await idbDeletePending();
    return;
  }
  console.info("[arquivos] envio pendente gravado no IndexedDB:", pending.file.name);
}

async function idbGetPending(): Promise<StoredPendingSend | null> {
  const db = await idbOpen();
  if (!db) return null;
  const value = await new Promise<StoredPendingSend | null>((resolve) => {
    try {
      const req = db.transaction(IDB_STORE, "readonly").objectStore(IDB_STORE).get(IDB_KEY);
      req.onsuccess = () => resolve((req.result as StoredPendingSend) ?? null);
      req.onerror = () => resolve(null);
    } catch {
      resolve(null);
    }
  });
  db.close();
  return value;
}

async function idbDeletePending() {
  const db = await idbOpen();
  if (!db) return;
  await new Promise<void>((resolve) => {
    try {
      const tx = db.transaction(IDB_STORE, "readwrite");
      tx.objectStore(IDB_STORE).delete(IDB_KEY);
      tx.oncomplete = () => resolve();
      tx.onerror = () => resolve();
    } catch {
      resolve();
    }
  });
  db.close();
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

// Transporte de uma transferência: canal direto WebRTC quando
// aberto, senão o canal WebSocket dedicado via servidor. A
// resposta (aceite/recusa/chunks/confirmação) volta pelo mesmo
// transporte do pedido; se ele cair no meio, o envio pendente
// reenvia pelo que estiver vivo, sem escolher o arquivo de novo.
type FileTransport = "webrtc" | "websocket";

export function useFileTransfer(
  remoteSessionId: string | null,
  enabled: boolean,
  computerId?: string | null,
  filesChannel?: RTCDataChannel | null,
  filesFragmentation?: boolean
) {
  const [channelReady, setChannelReady] = useState(false);
  const [incomingRequest, setIncomingRequest] = useState<IncomingFileRequest | null>(null);
  const [activeTransfer, setActiveTransfer] = useState<ActiveTransferUi | null>(null);
  const [transferNotice, setTransferNotice] = useState<string | null>(null);

  const socketRef = useRef<WebSocket | null>(null);
  const outgoingRef = useRef<{
    transferId: string;
    file: File;
    cancelled: boolean;
    transport: FileTransport;
    streaming: boolean;
    bytesSent: number;
    generation: number;
    chunkOffset: boolean;
  } | null>(null);
  // Transporte do pedido de download em aberto (aceite/recusa
  // voltam por ele).
  const incomingTransportRef = useRef<FileTransport>("websocket");
  const filesChannelRef = useRef<RTCDataChannel | null>(null);
  filesChannelRef.current = filesChannel ?? null;
  const filesFragmentationRef = useRef(false);
  filesFragmentationRef.current = filesFragmentation === true;
  const incomingDataRef = useRef<{
    transferId: string;
    fileName: string;
    fileSize: number;
    expectedSha256: string;
    chunks: BlobPart[];
    bytesReceived: number;
    hasher: Sha256;
    chunkOffset: boolean;
  } | null>(null);
  const lastGapAcceptAtRef = useRef(0);
  const staleProbeRef = useRef<number | null>(null);
  // Aguarda a confirmação do agent após o último chunk (FILE_TRANSFER_RECEIVED).
  // Sem ela, o banner ficaria preso em "Aguardando confirmação..." se o agent
  // for uma versão antiga que não envia a confirmação: após 30s, considera
  // enviado (comportamento anterior) em vez de travar a UI.
  const confirmTimeoutRef = useRef<number | null>(null);
  // Espelho síncrono de channelReady.
  const channelReadyRef = useRef(false);
  // Arquivo escolhido aguardando o canal (re)abrir, ou interrompido
  // por queda no meio do pedido/envio: sobrevive à reconexão da
  // sessão/canal e é reenviado no próximo FILE_CHANNEL_READY.
  // Só sai daqui em sucesso, recusa, cancelamento ou teto de espera.
  const pendingSendRef = useRef<PendingSend | null>(null);
  const pendingRetryRef = useRef<number | null>(null);
  const lastMessageAtRef = useRef(0);
  const lastDownloadProgressAtRef = useRef(0);
  // Reconexão imediata (sem esperar o backoff), definida no efeito.
  const reconnectNowRef = useRef<(() => void) | null>(null);

  function setReady(ready: boolean) {
    channelReadyRef.current = ready;
    setChannelReady(ready);
  }

  function clearPendingRetry() {
    if (pendingRetryRef.current !== null) {
      window.clearTimeout(pendingRetryRef.current);
      pendingRetryRef.current = null;
    }
  }

  // Fim definitivo do envio pendente (sucesso/recusa/falha/cancelamento).
  function finishPendingSend(motivo: string) {
    console.info("[arquivos] envio pendente encerrado:", motivo);
    pendingSendRef.current = null;
    if (modulePendingSend) modulePendingSend = null;
    pendingGeneration++;
    void idbDeletePending();
    clearPendingRetry();
    clearPendingUpload(motivo);
  }

  // Registra o pendente no ref, na memória do módulo e no
  // IndexedDB (este último sem bloquear o envio).
  function setPendingSend(pending: PendingSend) {
    pendingSendRef.current = pending;
    modulePendingSend = pending;
    const generation = ++pendingGeneration;
    void idbPutPending(pending, generation);
  }

  // Atualiza o estágio do pendente em todos os lugares onde ele
  // sobrevive (ref, memória do módulo, IndexedDB, marcador).
  function updatePendingStage(stage: PendingSendStage) {
    const pending = pendingSendRef.current;
    if (!pending || pending.stage === stage) return;
    pending.stage = stage;
    if (modulePendingSend?.transferId === pending.transferId) {
      modulePendingSend.stage = stage;
    }
    if (stage !== "streaming") {
      const generation = ++pendingGeneration;
      void idbPutPending(pending, generation);
    }
    console.info("[arquivos] envio pendente:", stage, pending.transferId);
  }

  function showWaitingBanner(file: File, label: string) {
    setActiveTransfer({
      transferId: "aguardando-canal",
      fileName: file.name,
      direction: "upload",
      statusLabel: label,
      progressPercent: 0,
      bytesTransferred: 0,
      totalBytes: file.size,
    });
  }

  // Tenta de novo em alguns segundos (ex.: canal do computador ainda
  // offline) até o teto; depois avisa em vez de sumir em silêncio.
  function schedulePendingRetry() {
    clearPendingRetry();
    const pending = pendingSendRef.current;
    if (!pending) return;
    if (Date.now() - pending.queuedAt > PENDING_SEND_MAX_MS) {
      const name = pending.file.name;
      finishPendingSend("canal não reconectou");
      setActiveTransfer(null);
      showNotice(`Não foi possível enviar ${name}: a conexão não voltou. Selecione o arquivo de novo para tentar outra vez.`);
      return;
    }
    pendingRetryRef.current = window.setTimeout(() => {
      pendingRetryRef.current = null;
      if (!pendingSendRef.current) return;
      if (!startPendingSend()) {
        reconnectNowRef.current?.();
        schedulePendingRetry();
      }
    }, PENDING_RETRY_MS);
  }

  function dcOpen(): RTCDataChannel | null {
    const channel = filesChannelRef.current;
    return channel && channel.readyState === "open" ? channel : null;
  }

  // Texto de controle pelo transporte pedido; se ele caiu entre a
  // decisão e o envio, tenta o outro — o outro lado ouve nos dois.
  function sendTextVia(transport: FileTransport, payload: string): boolean {
    if (transport === "webrtc") {
      const channel = dcOpen();
      if (channel) {
        try {
          if (filesFragmentationRef.current) {
            sendFragmented(channel, new TextEncoder().encode(payload), true);
          } else if (payload.length <= FRAG_MAX_MESSAGE) {
            channel.send(payload);
          } else {
            throw new Error("payload grande sem fragmentação");
          }
          return true;
        } catch { /* cai pro WebSocket abaixo */ }
      }
    }
    const socket = socketRef.current;
    if (socket && socket.readyState === WebSocket.OPEN) {
      try {
        socket.send(payload);
        return true;
      } catch {
        return false;
      }
    }
    if (transport === "websocket") {
      const channel = dcOpen();
      if (channel) {
        try {
          if (filesFragmentationRef.current) {
            sendFragmented(channel, new TextEncoder().encode(payload), true);
          } else if (payload.length <= FRAG_MAX_MESSAGE) {
            channel.send(payload);
          } else {
            return false;
          }
          return true;
        } catch {
          return false;
        }
      }
    }
    return false;
  }

  // Envia (ou reapresenta) o arquivo pendente se algum canal
  // estiver pronto: canal direto primeiro, WebSocket dedicado
  // como fallback. O transferId é ESTÁVEL (gerado na seleção):
  // se o pedido já chegou ao PC e a conexão recarregou, a
  // reapresentação com o mesmo id faz o agent responder o estado
  // atual — consentimento já aberto continua um só, download em
  // andamento retoma de receivedBytes, encerrado devolve o
  // desfecho. Nunca um segundo consentimento/download.
  function startPendingSend(): boolean {
    const pending = pendingSendRef.current;
    if (!pending || outgoingRef.current) return false;
    const socket = socketRef.current;
    const wsReady =
      !!socket && socket.readyState === WebSocket.OPEN && channelReadyRef.current;
    // Sem fragmentação anunciada, sub-frame de 64 KB estoura o
    // teto do SCTP: arquivo segue pelo WebSocket dedicado.
    const transport: FileTransport | null =
      dcOpen() && filesFragmentationRef.current
        ? "webrtc"
      : wsReady
        ? "websocket"
        : null;
    if (!remoteSessionId || !transport) {
      console.info(
        "[arquivos] envio pendente aguardando:",
        !remoteSessionId ? "sem sessão" : "nenhum canal de arquivos pronto"
      );
      return false;
    }
    clearPendingRetry();
    const transferId = pending.transferId;
    const resuming = pending.stage !== "queued";
    // O pedido vai imediatamente: o SHA-256 é calculado durante o
    // envio e segue no FILE_TRANSFER_COMPLETE.
    outgoingRef.current = {
      transferId,
      file: pending.file,
      cancelled: false,
      transport,
      streaming: false,
      bytesSent: 0,
      generation: 0,
      chunkOffset: false,
    };
    setActiveTransfer({
      transferId,
      fileName: pending.file.name,
      direction: "upload",
      statusLabel: resuming ? "Retomando envio..." : "Aguardando aprovação...",
      progressPercent: 0,
      bytesTransferred: 0,
      totalBytes: pending.file.size,
    });
    const sent = sendTextVia(
      transport,
      JSON.stringify({
        type: "FILE_TRANSFER_REQUEST",
        remoteSessionId,
        transferId,
        fileName: pending.file.name,
        fileSize: pending.file.size,
        sha256: "",
        chunkOffset: true,
      })
    );
    if (!sent) {
      outgoingRef.current = null;
      showWaitingBanner(pending.file, "Reconectando canal de arquivos...");
      schedulePendingRetry();
      return false;
    }
    if (!resuming) updatePendingStage("requested");
    console.info(
      resuming
        ? "[arquivos] pedido reapresentado com o mesmo transferId via"
        : "[arquivos] pedido de envio enviado via",
      transport === "webrtc" ? "WebRTC" : "WebSocket",
      ":",
      pending.file.name,
      transferId
    );
    return true;
  }

  // Queda no meio do pedido/envio: para o stream atual, mas mantém o
  // arquivo pendente para reenviar quando o canal voltar.
  function interruptOutgoing(motivo: string, resetDeadline = true) {
    const out = outgoingRef.current;
    if (out) {
      out.cancelled = true;
      outgoingRef.current = null;
    }
    clearConfirmTimeout();
    const pending = pendingSendRef.current;
    if (pending) {
      // O teto de espera conta da interrupção, não da seleção:
      // arquivo grande que caiu no fim do envio ainda tem a
      // janela inteira para a conexão voltar.
      if (resetDeadline) pending.queuedAt = Date.now();
      console.info("[arquivos] envio interrompido, aguardando reconexão:", motivo);
      showWaitingBanner(pending.file, "Reconectando canal de arquivos...");
      schedulePendingRetry();
    }
  }

  function clearConfirmTimeout() {
    if (confirmTimeoutRef.current !== null) {
      window.clearTimeout(confirmTimeoutRef.current);
      confirmTimeoutRef.current = null;
    }
  }

  // Chunk de download, venha pelo WebSocket ou pelo canal direto:
  // mesmo frame (16 bytes de UUID + dados), mesma remontagem.
  function handleIncomingChunk(buffer: ArrayBuffer) {
    const buf = new Uint8Array(buffer);
    const current = incomingDataRef.current;
    if (!current) return;
    const headerBytes = current.chunkOffset ? 24 : 16;
    if (buf.length <= headerBytes) return;
    const transferId = bytesToUuid(buf.subarray(0, 16));
    if (current.transferId !== transferId) return;
    let chunk = buf.slice(headerBytes);
    if (current.chunkOffset) {
      const view = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
      const offset = Number(view.getBigUint64(16, false));
      const end = offset + chunk.length;
      if (end <= current.bytesReceived) {
        // Chunk repetido de retomada: já está no arquivo.
        return;
      }
      if (offset > current.bytesReceived) {
        // Lacuna: pede retomada do ponto certo (o agent reenvia
        // daí), sem descartar o que já chegou.
        const now = Date.now();
        if (now - lastGapAcceptAtRef.current >= 1000) {
          lastGapAcceptAtRef.current = now;
          console.info(
            "[arquivos] lacuna no download, pedindo retomada de",
            current.bytesReceived,
            "bytes"
          );
          sendTextVia(
            incomingTransportRef.current,
            JSON.stringify({
              type: "FILE_TRANSFER_ACCEPT",
              transferId,
              receivedBytes: current.bytesReceived,
              chunkOffset: true,
            })
          );
        }
        return;
      }
      if (offset < current.bytesReceived) {
        chunk = chunk.slice(current.bytesReceived - offset);
      }
    }
    current.chunks.push(chunk);
    current.hasher.update(chunk);
    current.bytesReceived += chunk.length;
    // Progresso ~5x/s: sub-frame de 64 KB não pode virar render
    // a cada chunk no celular.
    const now = Date.now();
    if (now - lastDownloadProgressAtRef.current < 200 && current.bytesReceived < current.fileSize) {
      return;
    }
    lastDownloadProgressAtRef.current = now;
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
  }

  // Download interrompido pela queda: ao canal voltar, pede a
  // retomada do ponto já recebido (mesmo transferId), sem novo
  // pedido de consentimento na tela.
  function resumeIncomingDownload(transport: FileTransport) {
    const current = incomingDataRef.current;
    if (!current) return;
    console.info(
      "[arquivos] retomando download de",
      current.bytesReceived,
      "bytes via",
      transport === "webrtc" ? "WebRTC" : "WebSocket"
    );
    sendTextVia(
      transport,
      JSON.stringify({
        type: "FILE_TRANSFER_ACCEPT",
        transferId: current.transferId,
        receivedBytes: current.bytesReceived,
        chunkOffset: current.chunkOffset,
      })
    );
  }

  // Controle de transferência (JSON), pelo transporte que trouxe a
  // mensagem. O protocolo é o mesmo nos dois canais.
  function handleFileControlMessage(msg: Record<string, unknown>, transport: FileTransport) {
  switch (msg.type) {
    case "FILE_CHANNEL_READY":
      console.info("[arquivos] canal pronto");
      setReady(true);
      resumeIncomingDownload("websocket");
      // Arquivo escolhido durante a queda (seletor aberto no
      // celular) é enviado agora, sem escolher de novo.
      startPendingSend();
      break;

    case "PONG":
      break;

    case "FILE_TRANSFER_REQUEST": {
      const requestId = String(msg.transferId ?? "");
      // Pedido repetido do mesmo download (agent reapresentando
      // após reconexão): se já estamos recebendo, responde o
      // aceite com o que já chegou — sem pedir de novo na tela.
      if (incomingDataRef.current?.transferId === requestId) {
        incomingTransportRef.current = transport;
        sendTextVia(
          transport,
          JSON.stringify({
            type: "FILE_TRANSFER_ACCEPT",
            transferId: requestId,
            receivedBytes: incomingDataRef.current.bytesReceived,
            chunkOffset: incomingDataRef.current.chunkOffset,
          })
        );
        break;
      }
      incomingTransportRef.current = transport;
      setIncomingRequest((curr) =>
        curr?.transferId === requestId
          ? curr
          : {
              transferId: requestId,
              fileName: String(msg.fileName ?? ""),
              fileSize: Number(msg.fileSize ?? 0),
              sha256: String(msg.sha256 ?? ""),
              chunkOffset: msg.chunkOffset === true,
            }
      );
      break;
    }

    case "FILE_TRANSFER_ACCEPT": {
      const transferId = String(msg.transferId ?? "");
      const receivedBytes = Math.max(0, Number(msg.receivedBytes ?? 0));
      const chunkOffset = msg.chunkOffset === true;
      let out = outgoingRef.current;
      if (!out && pendingSendRef.current?.transferId === transferId) {
        out = {
          transferId,
          file: pendingSendRef.current.file,
          cancelled: false,
          transport,
          streaming: false,
          bytesSent: receivedBytes,
          generation: 0,
          chunkOffset,
        };
        outgoingRef.current = out;
      }
      if (!out || out.transferId !== transferId) break;
      if (receivedBytes > out.file.size || (!chunkOffset && receivedBytes > 0)) {
        console.warn(
          "[arquivos] aceite de retomada inválido:",
          receivedBytes,
          "bytes, chunkOffset",
          chunkOffset
        );
        break;
      }
      if (out.streaming) {
        if (receivedBytes < out.bytesSent) {
          // O agent detectou lacuna: reinicia o stream do ponto
          // que ele realmente tem, sem novo pedido/consentimento.
          console.info(
            "[arquivos] retomando envio de",
            receivedBytes,
            "bytes (lacuna detectada pelo computador)"
          );
          out.cancelled = true;
          const next = {
            transferId,
            file: out.file,
            cancelled: false,
            transport,
            streaming: false,
            bytesSent: receivedBytes,
            generation: out.generation + 1,
            chunkOffset,
          };
          outgoingRef.current = next;
          updatePendingStage("accepted");
          void streamOutgoingFile(next, receivedBytes);
        } else {
          console.info("[arquivos] aceite repetido ignorado: envio já em andamento");
        }
        break;
      }
      out.transport = transport;
      out.chunkOffset = chunkOffset;
      out.bytesSent = receivedBytes;
      updatePendingStage(receivedBytes > 0 ? "streaming" : "accepted");
      void streamOutgoingFile(out, receivedBytes);
      break;
    }

    case "FILE_TRANSFER_REJECT": {
      const busyPending = pendingSendRef.current;
      if (
        String(msg.reason ?? "").includes("Outra transferência") &&
        busyPending &&
        busyPending.transferId === msg.transferId
      ) {
        // Agent ainda segurando transferência anterior retida:
        // espera e reapresenta o mesmo transferId, sem desistir.
        interruptOutgoing("computador ocupado com outra transferência", false);
        showWaitingBanner(
          busyPending.file,
          "Aguardando o computador liberar a transferência anterior..."
        );
        break;
      }
      const out = outgoingRef.current;
      if (
        (out && out.transferId === msg.transferId) ||
        pendingSendRef.current?.transferId === msg.transferId
      ) {
        outgoingRef.current = null;
        clearConfirmTimeout();
        finishPendingSend("envio recusado");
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
      // Cancelamento de um download não pode matar um envio
      // pendente aguardando reconexão; mas cancelamento do
      // próprio envio (mesmo transferId) encerra o pendente.
      if (
        (currentOut && currentOut.transferId === msg.transferId) ||
        pendingSendRef.current?.transferId === msg.transferId
      ) {
        finishPendingSend("transferência cancelada");
      }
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
      const pending = pendingSendRef.current;
      if (
        (out && out.transferId === msg.transferId) ||
        pending?.transferId === msg.transferId
      ) {
        const name = out?.file.name ?? pending?.file.name ?? "";
        outgoingRef.current = null;
        clearConfirmTimeout();
        finishPendingSend("arquivo salvo");
        setActiveTransfer(null);
        showNotice(`Arquivo salvo no computador remoto: ${name}`);
      }
      break;
    }

    case "FILE_TRANSFER_FAILED": {
      const out = outgoingRef.current;
      if (
        (out && out.transferId === msg.transferId) ||
        pendingSendRef.current?.transferId === msg.transferId
      ) {
        outgoingRef.current = null;
        clearConfirmTimeout();
        finishPendingSend("falha ao salvar");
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
      if (msg.message === "Target file channel is offline" && pendingSendRef.current) {
        // O canal do computador ainda está voltando (queda com
        // o seletor aberto): mantém o arquivo pendente e
        // reenvia sozinho em alguns segundos, em vez de
        // desistir e exigir escolher o arquivo de novo.
        interruptOutgoing("canal do computador offline");
        showWaitingBanner(
          pendingSendRef.current.file,
          "Aguardando o canal de arquivos do computador..."
        );
        break;
      }
      const out = outgoingRef.current;
      if (out && out.transport === "websocket") {
        outgoingRef.current = null;
        clearConfirmTimeout();
        finishPendingSend("erro do canal");
      }
      setActiveTransfer(null);
      showNotice(String(msg.message ?? "Erro na transferência."));
      break;
    }
  }
  }

  useEffect(() => {
    if (!enabled || !remoteSessionId) {
      setReady(false);
      setIncomingRequest(null);
      // Envio pendente aguardando reconexão mantém o banner; só
      // limpa transferência que não tem retomada.
      if (!pendingSendRef.current) setActiveTransfer(null);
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

    // Restaura envio pendente que sobreviveu à queda: primeiro a
    // memória do módulo (desmontagem/remontagem na mesma página),
    // depois o IndexedDB (reload com o seletor aberto). Só adota
    // se for do mesmo computador/sessão e recente. O aviso
    // "selecione de novo" só aparece se nada puder ser restaurado
    // E a página tiver recarregado de verdade (marcador de outra
    // carga) — antes ele disparava também na remontagem, mesmo
    // com a conexão voltando, porque o File morava num ref.
    const mark = loadPendingUpload();
    void (async () => {
      const matches = (pending: { remoteSessionId: string | null; computerId: string | null }) =>
        (computerId && pending.computerId === computerId) ||
        (remoteSessionId && pending.remoteSessionId === remoteSessionId);
      let restored: PendingSend | null = null;
      if (modulePendingSend && matches(modulePendingSend)) {
        restored = modulePendingSend;
        console.info("[arquivos] envio pendente restaurado da memória:", restored.file.name);
      } else {
        const stored = await idbGetPending();
        if (cancelled) return;
        if (stored && Date.now() - stored.queuedAt > PENDING_RESTORE_MAX_MS) {
          console.info("[arquivos] envio pendente antigo descartado:", stored.fileName);
          await idbDeletePending();
        } else if (stored && matches(stored)) {
          restored = {
            file: new File([stored.blob], stored.fileName, { type: stored.fileType }),
            queuedAt: Date.now(),
            remoteSessionId,
            computerId: computerId ?? stored.computerId,
            // Mesmo transferId de antes do reload: o agent
            // deduplica e responde o estado atual, sem segundo
            // consentimento/download. Pendente antigo (sem id)
            // ganha um novo — não há como recuperar o anterior.
            transferId: stored.transferId ?? generateUuid(),
            stage: stored.stage ?? "queued",
          };
          console.info("[arquivos] envio pendente restaurado do IndexedDB:", restored.file.name);
        } else if (stored) {
          console.info("[arquivos] envio pendente de outro computador mantido:", stored.fileName);
        }
      }
      if (cancelled) return;
      if (restored && !outgoingRef.current) {
        restored.queuedAt = Date.now();
        pendingSendRef.current = restored;
        modulePendingSend = restored;
        showWaitingBanner(restored.file, "Reconectando canal de arquivos...");
        if (!startPendingSend()) schedulePendingRetry();
        return;
      }
      if (mark && mark.pageId !== PAGE_INSTANCE_ID && !outgoingRef.current && !pendingSendRef.current) {
        // Reload de verdade e nada restaurável (ex.: IndexedDB
        // indisponível/sem cota): aí sim pede para selecionar.
        console.warn("[arquivos] reload sem envio restaurável, avisando para selecionar de novo");
        clearPendingUpload("reload sem envio restaurável");
        if (mark.remoteSessionId === remoteSessionId || mark.stage === "sending") {
          setTransferNotice(
            mark.stage === "sending"
              ? `O envio de ${mark.fileName} foi interrompido porque a página recarregou. Selecione o arquivo de novo para enviar.`
              : "A página recarregou durante a seleção do arquivo. Selecione o arquivo de novo para enviar."
          );
          window.setTimeout(() => setTransferNotice(null), 15_000);
        }
      }
    })();

    reconnectNowRef.current = () => {
      if (cancelled || channelReadyRef.current) return;
      const socket = socketRef.current;
      if (socket && socket.readyState === WebSocket.OPEN) {
        // Aberto mas mudo há muito tempo (página suspensa no
        // seletor): NÃO derruba de cara — derrubar recarrega a
        // conexão e era o gatilho do pedido duplicado. Primeiro
        // prova com PING: se responder, a conexão estava viva e
        // nada recarrega; só fecha se continuar mudo.
        if (
          Date.now() - lastMessageAtRef.current > STALE_MS &&
          staleProbeRef.current === null
        ) {
          const lastSeen = lastMessageAtRef.current;
          console.info("[arquivos] canal mudo após suspensão, provando com PING antes de reconectar");
          try {
            socket.send(JSON.stringify({ type: "PING" }));
          } catch { /* o timeout abaixo decide */ }
          staleProbeRef.current = window.setTimeout(() => {
            staleProbeRef.current = null;
            if (
              socketRef.current === socket &&
              socket.readyState === WebSocket.OPEN &&
              lastMessageAtRef.current <= lastSeen
            ) {
              console.warn("[arquivos] canal não respondeu ao PING, reconectando");
              socket.close();
            }
          }, 5_000);
        }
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
          if (event.data instanceof ArrayBuffer) handleIncomingChunk(event.data);
          return;
        }

        let msg: Record<string, unknown>;
        try {
          msg = JSON.parse(event.data) as Record<string, unknown>;
        } catch {
          return;
        }

        handleFileControlMessage(msg, "websocket");
      };

      socket.onclose = () => {
        window.clearInterval(keepalive);
        if (socketRef.current === socket) {
          socketRef.current = null;
          setReady(false);
          // Pedido/envio em andamento não morre com o socket: o
          // arquivo fica pendente e reenvia no canal reconectado.
          // Envio pelo canal direto não é afetado pela queda do WS.
          if (outgoingRef.current?.transport === "websocket") {
            interruptOutgoing("canal caiu");
          }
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
      clearPendingRetry();
      clearConfirmTimeout();
      if (outgoingRef.current) {
        // Não cancela o envio de vez: a sessão pode estar só
        // reconectando (canal desabilitado até voltar). O arquivo
        // pendente reenvia quando o canal reabrir.
        outgoingRef.current.cancelled = true;
        outgoingRef.current = null;
      }
      if (pendingSendRef.current) {
        console.info("[arquivos] canal desabilitado com envio pendente; ele sobrevive à reconexão");
        showWaitingBanner(pendingSendRef.current.file, "Reconectando canal de arquivos...");
      }
      incomingDataRef.current = null;
      const socket = socketRef.current;
      socketRef.current = null;
      if (socket && socket.readyState < WebSocket.CLOSING) {
        socket.close(1000, "Session closed");
      }
    };
    // Handlers usam refs/setState; o gatilho é sessão/habilitado.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [enabled, remoteSessionId, computerId]);

  // Canal direto WebRTC: mesmas mensagens do canal WebSocket.
  // Ao abrir, o envio pendente (seletor aberto no celular) sai por
  // ele; ao cair, envio que estava nele volta a pendente e reenvia
  // pelo WebSocket, sem escolher o arquivo de novo.
  useEffect(() => {
    const channel = filesChannel;
    if (!channel) return;
    channel.binaryType = "arraybuffer";
    const reassembler = new DcReassembler();
    const onMessage = (event: MessageEvent) => {
      lastMessageAtRef.current = Date.now();
      if (typeof event.data === "string") {
        try {
          handleFileControlMessage(
            JSON.parse(event.data) as Record<string, unknown>,
            "webrtc"
          );
        } catch { /* mensagem inválida */ }
      } else if (event.data instanceof ArrayBuffer) {
        const complete = reassembler.push(new Uint8Array(event.data), false);
        if (!complete) return;
        if (complete.isText) {
          try {
            handleFileControlMessage(
              JSON.parse(new TextDecoder().decode(complete.data)) as Record<
                string,
                unknown
              >,
              "webrtc"
            );
          } catch { /* mensagem inválida */ }
        } else {
          handleIncomingChunk(complete.data.buffer as ArrayBuffer);
        }
      }
    };
    const onClose = () => {
      console.info("[arquivos] canal direto caiu");
      if (outgoingRef.current?.transport === "webrtc") {
        interruptOutgoing("canal direto caiu");
      }
      // Download em andamento e pedido aguardando aceite ficam
      // retidos: quando um canal voltar, a retomada pede só o
      // que falta (mesmo transferId), sem duplicar consentimento.
      if (incomingDataRef.current && incomingTransportRef.current === "webrtc") {
        setActiveTransfer({
          transferId: incomingDataRef.current.transferId,
          fileName: incomingDataRef.current.fileName,
          direction: "download",
          statusLabel: "Reconectando canal de arquivos...",
          progressPercent: Math.round(
            (incomingDataRef.current.bytesReceived /
              Math.max(1, incomingDataRef.current.fileSize)) *
              100
          ),
          bytesTransferred: incomingDataRef.current.bytesReceived,
          totalBytes: incomingDataRef.current.fileSize,
        });
        resumeIncomingDownload("websocket");
      }
    };
    channel.addEventListener("message", onMessage);
    channel.addEventListener("close", onClose);
    if (channel.readyState === "open") {
      resumeIncomingDownload("webrtc");
      if (pendingSendRef.current) {
        console.info("[arquivos] canal direto pronto, tentando envio pendente");
        if (!startPendingSend()) schedulePendingRetry();
      }
    }
    return () => {
      channel.removeEventListener("message", onMessage);
      channel.removeEventListener("close", onClose);
    };
    // Handlers usam refs/setState; o gatilho é o canal trocar.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [filesChannel]);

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
    if (!remoteSessionId && !computerId) {
      clearPendingUpload("sem sessão");
      showNotice("Canal de arquivos não está conectado.");
      return;
    }
    // Arquivo selecionado: o marcador do seletor é substituído já
    // pelo de envio (mesma página). Se a página recarregar daqui em
    // diante, o aviso é o de envio interrompido; sem reload, nenhum
    // marcador bloqueia ou gera aviso — o envio segue normal.
    const transferId = generateUuid();
    savePendingUpload({
      remoteSessionId: remoteSessionId ?? "",
      fileName: file.name,
      stage: "sending",
      at: Date.now(),
      transferId,
    });
    // O canal pode ter caído enquanto o seletor de arquivos estava
    // aberto (página suspensa no celular): o arquivo fica pendente
    // e é enviado sozinho quando a conexão voltar, sem prazo curto
    // de desistência e sem precisar selecionar de novo.
    console.info("[arquivos] arquivo selecionado, enfileirando envio:", file.name, file.size, "bytes");
    setPendingSend({
      file,
      queuedAt: Date.now(),
      remoteSessionId,
      computerId: computerId ?? null,
      transferId,
      stage: "queued",
    });
    if (!startPendingSend()) {
      showWaitingBanner(file, "Reconectando canal de arquivos...");
      reconnectNowRef.current?.();
      schedulePendingRetry();
    }
  }

  async function streamOutgoingFile(
    out: NonNullable<typeof outgoingRef.current>,
    resumeOffset: number
  ) {
    const { transferId, file, transport, generation } = out;
    const idBytes = uuidToBytes(transferId);
    const hasher = new Sha256();
    let lastProgressAt = 0;
    let chunkIndex = 0;
    const isCurrent = () =>
      outgoingRef.current?.transferId === transferId &&
      outgoingRef.current.generation === generation &&
      !outgoingRef.current.cancelled;
    out.streaming = true;
    out.bytesSent = resumeOffset;
    updatePendingStage("streaming");
    if (resumeOffset > 0) {
      console.info(
        "[arquivos] enviando a partir de",
        resumeOffset,
        "de",
        file.size,
        "bytes (retomada, mesmo transferId)"
      );
    }
    try {
      for (let offset = 0; offset < file.size; offset += CHUNK_SIZE_BYTES) {
        if (!isCurrent()) return;
        const socket = socketRef.current;
        const channel = dcOpen();
        if (transport === "webrtc" ? !channel : !socket || socket.readyState !== WebSocket.OPEN) {
          interruptOutgoing("canal caiu durante o envio");
          return;
        }

        // Backpressure: espera a fila do transporte drenar em vez de
        // ritmo fixo; em rede rápida isso libera a vazão, no celular
        // não acumula o arquivo inteiro na memória.
        const buffered = () =>
          transport === "webrtc"
            ? (dcOpen()?.bufferedAmount ?? Number.MAX_SAFE_INTEGER)
            : (socketRef.current?.bufferedAmount ?? Number.MAX_SAFE_INTEGER);
        while (buffered() > MAX_BUFFERED_BYTES) {
          await sleep(10);
          if (!isCurrent()) return;
        }

        const slice = await file.slice(offset, offset + CHUNK_SIZE_BYTES).arrayBuffer();
        const chunkBytes = new Uint8Array(slice);
        // Hash cobre o arquivo inteiro mesmo na retomada; só o
        // que falta (a partir de resumeOffset) é enviado.
        hasher.update(chunkBytes);
        const chunkEnd = offset + chunkBytes.length;
        if (chunkEnd > resumeOffset) {
          const skip = Math.max(0, resumeOffset - offset);
          const data = chunkBytes.subarray(skip);
          const dataOffset = offset + skip;
          const headerBytes = out.chunkOffset ? 24 : 16;
          const makeFrame = (part: Uint8Array, partOffset: number) => {
            const frame = new Uint8Array(headerBytes + part.length);
            frame.set(idBytes, 0);
            if (out.chunkOffset) {
              new DataView(frame.buffer).setBigUint64(16, BigInt(partOffset), false);
            }
            frame.set(part, headerBytes);
            return frame;
          };
          if (transport === "webrtc") {
            // Sub-frames de 64 KB com o mesmo header, fragmentados em
            // ≤16 KB (teto do SCTP); hash sobre os dados.
            for (let sub = 0; sub < data.length; sub += DC_SUBCHUNK_BYTES) {
              const part = data.subarray(sub, sub + DC_SUBCHUNK_BYTES);
              const current = dcOpen();
              if (!current) {
                interruptOutgoing("canal direto caiu durante o envio");
                return;
              }
              if (filesFragmentationRef.current) {
                sendFragmented(current, makeFrame(part, dataOffset + sub), false);
              } else {
                // Sem fragmentação anunciada o envio nem deveria ter
                // escolhido o canal direto; se chegou aqui, interrompe
                // e o pendente reenvia pelo WebSocket.
                interruptOutgoing("canal direto sem fragmentação anunciada");
                return;
              }
            }
          } else {
            socketRef.current?.send(makeFrame(data, dataOffset).buffer);
          }
        }
        out.bytesSent = chunkEnd;

        // Progresso no máximo ~5x/s e respiro periódico para a pintura
        // da tela/GC: hash + envio não podem monopolizar o celular a
        // ponto de o navegador descartar a página.
        if (Date.now() - lastProgressAt >= 200 || chunkEnd === file.size) {
          lastProgressAt = Date.now();
          setActiveTransfer({
            transferId,
            fileName: file.name,
            direction: "upload",
            statusLabel: "Enviando...",
            progressPercent: Math.round((chunkEnd / file.size) * 100),
            bytesTransferred: chunkEnd,
            totalBytes: file.size,
          });
        }
        if (++chunkIndex % 4 === 0) await sleep(0);
      }
    } catch {
      if (isCurrent()) {
        // Falha lendo/enviando um chunk (ex.: socket morreu no meio):
        // mantém pendente para reenviar na reconexão.
        interruptOutgoing("falha durante o envio");
      }
      return;
    } finally {
      if (
        outgoingRef.current?.transferId === transferId &&
        outgoingRef.current.generation === generation
      ) {
        outgoingRef.current.streaming = false;
      }
    }

    const transportAlive =
      transport === "webrtc"
        ? !!dcOpen()
        : socketRef.current?.readyState === WebSocket.OPEN;
    if (isCurrent() && !transportAlive) {
      interruptOutgoing("canal caiu antes da conclusão");
      return;
    }
    if (isCurrent() && transportAlive) {
      updatePendingStage("completing");
      sendTextVia(
        transport,
        JSON.stringify({
          type: "FILE_TRANSFER_COMPLETE",
          transferId,
          sha256: hasher.digestHex(),
        })
      );
      // Não marca como "enviado" ainda: o agent confirma com
      // FILE_TRANSFER_RECEIVED após gravar e verificar o SHA-256.
      // Se a confirmação se perder na reconexão, reapresenta o
      // mesmo transferId: o agent devolve o desfecho registrado
      // (ou o aceite com receivedBytes), sem baixar de novo.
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
        if (outgoingRef.current?.transferId === transferId && pendingSendRef.current) {
          console.info(
            "[arquivos] confirmação não chegou; reapresentando o mesmo transferId"
          );
          interruptOutgoing("confirmação não chegou");
          if (!startPendingSend()) schedulePendingRetry();
        }
      }, 30_000);
    }
  }

  function acceptIncoming() {
    const req = incomingRequest;
    if (!req) return;

    setIncomingRequest(null);
    incomingDataRef.current = {
      transferId: req.transferId,
      fileName: req.fileName,
      fileSize: req.fileSize,
      expectedSha256: req.sha256,
      chunks: [],
      bytesReceived: 0,
      hasher: new Sha256(),
      chunkOffset: req.chunkOffset,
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
    sendTextVia(
      incomingTransportRef.current,
      JSON.stringify({
        type: "FILE_TRANSFER_ACCEPT",
        transferId: req.transferId,
        receivedBytes: 0,
        chunkOffset: req.chunkOffset,
      })
    );
  }

  function rejectIncoming() {
    const req = incomingRequest;
    setIncomingRequest(null);
    if (req) {
      sendTextVia(
        incomingTransportRef.current,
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

    const pendingTransferId = pendingSendRef.current?.transferId;
    clearConfirmTimeout();
    finishPendingSend("cancelado pelo usuário");
    if (outgoingRef.current?.transferId === current.transferId) {
      outgoingRef.current.cancelled = true;
      outgoingRef.current = null;
    }
    if (incomingDataRef.current?.transferId === current.transferId) {
      incomingDataRef.current = null;
    }
    setActiveTransfer(null);

    // Cancela nos dois transportes: se o direto morreu, o
    // WebSocket ainda avisa o agent para limpar a transferência
    // (inclusive o consentimento aberto, pelo transferId estável).
    const cancelPayload = JSON.stringify({
      type: "FILE_TRANSFER_CANCEL",
      transferId:
        current.transferId === "aguardando-canal"
          ? (pendingTransferId ?? current.transferId)
          : current.transferId,
    });
    sendTextVia("webrtc", cancelPayload);
    if (socket?.readyState === WebSocket.OPEN) {
      socket.send(cancelPayload);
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
    channelReady: channelReady || filesChannel?.readyState === "open",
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
