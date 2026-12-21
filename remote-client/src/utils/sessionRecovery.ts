// Recuperação de sessão após recarregamento da página.
//
// No celular, o navegador pode descartar/recarregar a aba suspensa
// (ex.: enquanto o seletor de arquivos está aberto). O estado React
// se perde e o client renasce no dashboard — mas o servidor ainda
// está segurando a sessão aceita pelo período de graça (90s)
// aguardando um RECONNECT. Guardando o mínimo em sessionStorage,
// ao carregar de novo dá para retomar a mesma sessão sem novo
// consentimento.
//
// sessionStorage (não localStorage): some ao fechar a aba e não
// vaza para outras abas/sessões do navegador. Nada sensível é
// guardado: sem token, sem PIN — só ids e dimensões. O servidor
// só aceita o RECONNECT do mesmo usuário dono da sessão.

export interface RecoverableSession {
  remoteSessionId: string;
  computerId: string;
  computerName: string;
  screenWidth?: number;
  screenHeight?: number;
  // Último instante em que a página estava viva com a sessão ativa
  // (atualizado periodicamente enquanto conectado). É a referência
  // para saber se ainda estamos dentro do período de graça.
  savedAt: number;
}

const STORAGE_KEY = "remote-session-recovery";

// Período de graça do servidor é 90s a partir da queda do socket;
// usa-se uma margem para não tentar retomar uma sessão já expirada.
export const RECOVERY_MAX_AGE_MS = 80_000;

export function saveRecoverableSession(session: RecoverableSession): void {
  try {
    sessionStorage.setItem(STORAGE_KEY, JSON.stringify(session));
  } catch {
    // sessionStorage indisponível (modo privado etc.): a recuperação
    // após reload simplesmente não acontece; o resto funciona igual.
  }
}

export function loadRecoverableSession(): RecoverableSession | null {
  let raw: string | null;
  try {
    raw = sessionStorage.getItem(STORAGE_KEY);
  } catch {
    return null;
  }
  if (!raw) return null;

  try {
    const data = JSON.parse(raw) as Partial<RecoverableSession>;
    if (
      typeof data.remoteSessionId !== "string" ||
      !data.remoteSessionId ||
      typeof data.computerId !== "string" ||
      !data.computerId ||
      typeof data.savedAt !== "number"
    ) {
      clearRecoverableSession();
      return null;
    }

    const age = Date.now() - data.savedAt;
    if (age > RECOVERY_MAX_AGE_MS || age < -RECOVERY_MAX_AGE_MS) {
      // Fora da janela de graça (ou relógio inconsistente): não
      // adianta tentar, o servidor já encerrou a sessão.
      clearRecoverableSession();
      return null;
    }

    return {
      remoteSessionId: data.remoteSessionId,
      computerId: data.computerId,
      computerName:
        typeof data.computerName === "string" && data.computerName
          ? data.computerName
          : "Computador remoto",
      screenWidth:
        typeof data.screenWidth === "number" && data.screenWidth > 0
          ? data.screenWidth
          : undefined,
      screenHeight:
        typeof data.screenHeight === "number" && data.screenHeight > 0
          ? data.screenHeight
          : undefined,
      savedAt: data.savedAt,
    };
  } catch {
    clearRecoverableSession();
    return null;
  }
}

export function clearRecoverableSession(): void {
  try {
    sessionStorage.removeItem(STORAGE_KEY);
  } catch {
    // Ignora: nada a fazer se o storage estiver indisponível.
  }
}
