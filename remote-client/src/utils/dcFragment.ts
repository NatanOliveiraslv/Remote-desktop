/**
 * Fragmentação de mensagens dos data channels WebRTC.
 *
 * O teto negociado do SCTP (`a=max-message-size`) pode ser bem
 * menor que o esperado: keyframes de tiles a 1920 e sub-frames de
 * arquivo de 64 KB estouravam com "outbound packet larger than
 * maximum message size" e cada falha derrubava o canal pro
 * fallback em loop. Fragmentamos sempre em pedaços de até 16 KB
 * no total, seguros em qualquer navegador, com remontagem no
 * receptor. O protocolo interno (tiles 16B, arquivos header 16B +
 * hash) não muda: é uma camada por baixo dele, só nos data
 * channels; o fallback WebSocket continua sem fragmentação.
 *
 * Formato do fragmento (10 bytes de cabeçalho + dados):
 *   [0..4]  magic "ORBF"
 *   [4]     versão = 1
 *   [5]     flags: bit0 = último fragmento, bit1 = texto
 *   [6..10] id da mensagem (u32 BE, sequencial)
 *
 * O envio fragmentado só acontece se o outro lado anunciou
 * suporte na sinalização (`"frag": true` na offer/answer);
 * mensagem sem o magic é entregue crua (peer antigo).
 */

const MAGIC = [0x4f, 0x52, 0x42, 0x46]; // "ORBF"
const HEADER = 10;
export const FRAG_MAX_MESSAGE = 16 * 1024;
const FLAG_LAST = 0b01;
const FLAG_TEXT = 0b10;
// Keyframe 1920 e chunk de arquivo de 256 KB cabem com folga.
const MAX_REASSEMBLED = 8 * 1024 * 1024;

let nextId = 1;

/** Fragmentos prontos para `channel.send`, cada um ≤16 KB. */
export function fragmentMessage(data: Uint8Array, isText: boolean): Uint8Array[] {
  const id = nextId++ >>> 0;
  const chunk = FRAG_MAX_MESSAGE - HEADER;
  const count = Math.max(1, Math.ceil(data.length / chunk));
  const out: Uint8Array[] = [];
  for (let i = 0; i < count; i++) {
    const part = data.subarray(i * chunk, (i + 1) * chunk);
    const fragment = new Uint8Array(HEADER + part.length);
    fragment.set(MAGIC, 0);
    fragment[4] = 1;
    fragment[5] = (isText ? FLAG_TEXT : 0) | (i === count - 1 ? FLAG_LAST : 0);
    new DataView(fragment.buffer).setUint32(6, id);
    fragment.set(part, HEADER);
    out.push(fragment);
  }
  return out;
}

export function sendFragmented(
  channel: RTCDataChannel,
  data: Uint8Array,
  isText: boolean
): void {
  for (const fragment of fragmentMessage(data, isText)) {
    channel.send(fragment.buffer as ArrayBuffer);
  }
}

export interface Reassembled {
  data: Uint8Array;
  isText: boolean;
}

/**
 * Remontagem no receptor. Canais são ordenados e cada um tem um
 * único remetente serializado, então os fragmentos de uma
 * mensagem chegam em sequência; o id protege contra resto de uma
 * mensagem abandonada (ex.: canal caiu no meio).
 */
export class DcReassembler {
  private id: number | null = null;
  private parts: Uint8Array[] = [];
  private bytes = 0;
  private isText = false;

  /** Mensagem completa, ou `null` aguardando fragmentos. */
  push(data: Uint8Array, isString: boolean): Reassembled | null {
    const isFragment =
      data.length >= HEADER &&
      data[0] === MAGIC[0] &&
      data[1] === MAGIC[1] &&
      data[2] === MAGIC[2] &&
      data[3] === MAGIC[3] &&
      data[4] === 1;
    if (!isFragment) {
      this.id = null;
      this.parts = [];
      this.bytes = 0;
      return { data, isText: isString };
    }
    const flags = data[5];
    const id = new DataView(data.buffer, data.byteOffset).getUint32(6);
    if (this.id !== id) {
      this.id = id;
      this.parts = [];
      this.bytes = 0;
      this.isText = (flags & FLAG_TEXT) !== 0;
    }
    const part = data.slice(HEADER);
    this.parts.push(part);
    this.bytes += part.length;
    if (this.bytes > MAX_REASSEMBLED) {
      console.warn("[webrtc] remontagem estourou o teto; descartando mensagem", id);
      this.id = null;
      this.parts = [];
      this.bytes = 0;
      return null;
    }
    if ((flags & FLAG_LAST) === 0) return null;
    const full = new Uint8Array(this.bytes);
    let offset = 0;
    for (const p of this.parts) {
      full.set(p, offset);
      offset += p.length;
    }
    this.id = null;
    this.parts = [];
    this.bytes = 0;
    return { data: full, isText: this.isText };
  }
}
