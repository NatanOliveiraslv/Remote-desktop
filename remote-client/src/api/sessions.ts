import { apiFetch } from "./http";

// Resumo de uma sessão remota (GET /remote-sessions, mais recentes primeiro).
export interface RecentSession {
  sessionId: string;
  computerId: string | null;
  computerName: string | null;
  status: string;
  durationSeconds: number | null;
  startedAt: string | null;
  endedAt: string | null;
  createdAt: string | null;
}

/**
 * Busca as sessões mais recentes do usuário. Só entram sessões que de
 * fato começaram (startedAt preenchido): pedidos recusados ou que
 * expiraram esperando aprovação não viram "sessão recente".
 */
export async function fetchRecentSessions(
  size = 8,
  signal?: AbortSignal
): Promise<RecentSession[]> {
  const response = await apiFetch(`/remote-sessions?page=0&size=${size}`, {
    signal,
    headers: { Accept: "application/json" },
  });

  if (!response.ok) {
    throw new Error("Não foi possível carregar as sessões recentes.");
  }

  const data: unknown = await response.json().catch(() => null);
  const content =
    data && typeof data === "object" && "content" in data
      ? (data as { content: unknown }).content
      : data;

  if (!Array.isArray(content)) return [];

  return (content as RecentSession[])
    .filter((session) => session && session.startedAt)
    .slice(0, 4);
}
