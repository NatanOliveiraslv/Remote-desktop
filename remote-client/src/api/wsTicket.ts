import { apiFetch } from "./http";

export interface WsTicketResponse {
  ticket: string;
  expiresInSeconds: number;
}

// Pede um ticket de uso único para abrir o WebSocket do client.
//
// O navegador não envia headers no handshake do WebSocket, então a
// autenticação não pode ir no Authorization. O ticket é pedido aqui, numa
// requisição HTTP normal autenticada com Bearer, e apresentado na URL do
// handshake (?ticket=). Ele vale poucos segundos e só pode ser usado uma
// vez: pede um novo para cada conexão — sessão remota e canal de arquivos
// são sockets separados, então cada um precisa do seu.
export async function requestWsTicket(): Promise<string> {
  const response = await apiFetch("/ws/ticket", { method: "POST" });
  if (!response.ok) {
    throw new Error("Não foi possível iniciar a conexão. Tente novamente.");
  }
  const data = (await response.json()) as WsTicketResponse;
  if (!data.ticket) {
    throw new Error("Não foi possível iniciar a conexão. Tente novamente.");
  }
  return data.ticket;
}
