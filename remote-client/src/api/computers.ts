export interface Computer {
  id: string;
  nameComputer: string;
  operatingSystem: string;
  agentVersion: string;
  online: boolean;
  unattendedEnabled?: boolean;
  // Tipo do dispositivo ("computer" | "phone"). O backend ainda não
  // envia este campo; sem ele, a lista mostra ícone de computador.
  deviceType?: string | null;
  lastSeenAt?: string | null;
}

export interface PageMetadata {
  size: number;
  number: number;
  totalElements: number;
  totalPages: number;
}

export interface ComputersResponse {
  content: Computer[];
  page: PageMetadata;
}

export interface FetchComputersOptions {
  page?: number;
  size?: number;
  signal?: AbortSignal;
}

import { ApiError, apiFetch } from "./http";

// Computadores online primeiro; dentro de cada grupo, ordem alfabética.
function byStatusThenName(a: Computer, b: Computer): number {
  return (
    Number(b.online) - Number(a.online) ||
    a.nameComputer.localeCompare(b.nameComputer, "pt-BR")
  );
}

export async function fetchComputers(
  optionsOrSignal?: FetchComputersOptions | AbortSignal
): Promise<ComputersResponse> {
  const options: FetchComputersOptions =
    optionsOrSignal instanceof AbortSignal
      ? { signal: optionsOrSignal }
      : optionsOrSignal ?? {};

  const { page, size, signal } = options;

  const queryParams = new URLSearchParams();
  if (page !== undefined) queryParams.set("page", String(page));
  if (size !== undefined) queryParams.set("size", String(size));

  const queryString = queryParams.toString() ? `?${queryParams.toString()}` : "";

  let response: Response;

  try {
    // apiFetch envia o token e o renova sozinho quando necessário.
    response = await apiFetch(`/computers${queryString}`, {
      signal,
      headers: { Accept: "application/json" },
    });
  } catch (error) {
    // Cancelamentos e erros da API (como sessão expirada) seguem como estão.
    if (signal?.aborted || error instanceof ApiError) throw error;
    throw new Error("Não foi possível conectar. Tente novamente.", { cause: error });
  }

  if (!response.ok) {
    throw new Error(`Não foi possível carregar os computadores (erro ${response.status}).`);
  }

  let data: unknown;

  try {
    data = await response.json();
  } catch {
    throw new Error("Resposta inválida. Tente novamente.");
  }

  let content: Computer[];
  let pageMetadata: PageMetadata;

  if (
    data &&
    typeof data === "object" &&
    "content" in data &&
    Array.isArray((data as { content: unknown }).content)
  ) {
    const paged = data as { content: Computer[]; page?: Partial<PageMetadata> };
    content = paged.content;
    pageMetadata = {
      size: paged.page?.size ?? content.length,
      number: paged.page?.number ?? 0,
      totalElements: paged.page?.totalElements ?? content.length,
      totalPages: paged.page?.totalPages ?? (content.length > 0 ? 1 : 0),
    };
  } else if (Array.isArray(data)) {
    // Compatibilidade caso retorne array direto
    content = data as Computer[];
    pageMetadata = {
      size: content.length,
      number: 0,
      totalElements: content.length,
      totalPages: content.length > 0 ? 1 : 0,
    };
  } else {
    throw new Error("Resposta inesperada. Tente novamente.");
  }

  return {
    content: [...content].sort(byStatusThenName),
    page: pageMetadata,
  };
}

export async function renameComputer(id: string, nameComputer: string): Promise<void> {
  const response = await apiFetch(`/computers/${id}`, {
    method: "PUT",
    headers: { "Content-Type": "application/json", Accept: "application/json" },
    body: JSON.stringify({ nameComputer }),
  });
  if (!response.ok) {
    throw new Error(`Não foi possível renomear (erro ${response.status}).`);
  }
}

export async function deleteComputer(id: string): Promise<void> {
  const response = await apiFetch(`/computers/${id}`, { method: "DELETE" });
  if (!response.ok) {
    throw new Error(`Não foi possível remover (erro ${response.status}).`);
  }
}
