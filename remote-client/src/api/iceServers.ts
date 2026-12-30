import { apiFetch } from "./http";

const FALLBACK_STUN: RTCIceServer[] = [
  { urls: "stun:stun.l.google.com:19302" },
];

/**
 * ICE servers da sessão: STUN + TURN (quando o servidor tem coturn
 * configurado), com credencial efêmera gerada pelo servidor.
 * Qualquer falha cai pro STUN público — o WebRTC tenta direto e,
 * se não der, a sessão segue no WebSocket como sempre.
 */
export async function fetchIceServers(): Promise<RTCIceServer[]> {
  try {
    const response = await apiFetch("/webrtc/ice-servers");
    if (!response.ok) return FALLBACK_STUN;
    const data = (await response.json()) as {
      iceServers?: RTCIceServer[];
    };
    if (Array.isArray(data.iceServers) && data.iceServers.length > 0) {
      return data.iceServers;
    }
  } catch {
    // Sem rede/servidor antigo: STUN público resolve o caso comum.
  }
  return FALLBACK_STUN;
}
