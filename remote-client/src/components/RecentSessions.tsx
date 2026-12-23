import { useEffect, useState } from "react";
import { fetchRecentSessions } from "../api/sessions";
import type { RecentSession } from "../api/sessions";

function formatWhen(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return "";
  const time = date.toLocaleTimeString("pt-BR", {
    hour: "2-digit",
    minute: "2-digit",
  });

  const startOfDay = (d: Date) =>
    new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
  const daysAgo = Math.round((startOfDay(new Date()) - startOfDay(date)) / 86400000);

  if (daysAgo === 0) return `Hoje · ${time}`;
  if (daysAgo === 1) return `Ontem · ${time}`;
  const day = date.toLocaleDateString("pt-BR", {
    day: "2-digit",
    month: "short",
  });
  return `${day} · ${time}`;
}

function formatDuration(session: RecentSession): string {
  // Sessão ainda aberta (sem endedAt): sinaliza em vez de mostrar duração.
  if (!session.endedAt) return "em andamento";
  const seconds = session.durationSeconds ?? 0;
  if (seconds < 60) return `${seconds} s`;
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${minutes} min`;
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  return rest === 0 ? `${hours} h` : `${hours} h ${String(rest).padStart(2, "0")} min`;
}

interface RecentSessionsProps {
  // Muda quando uma sessão termina, para a lista se atualizar sozinha.
  refreshKey?: number;
}

export function RecentSessions({ refreshKey = 0 }: RecentSessionsProps) {
  const [sessions, setSessions] = useState<RecentSession[] | null>(null);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    const controller = new AbortController();
    fetchRecentSessions(8, controller.signal)
      .then((result) => {
        if (controller.signal.aborted) return;
        setSessions(result);
        setFailed(false);
      })
      .catch(() => {
        if (controller.signal.aborted) return;
        setFailed(true);
      });
    return () => controller.abort();
  }, [refreshKey]);

  return (
    <section
      className="recent-sessions"
      id="sessoes-recentes"
      aria-label="Sessões recentes"
    >
      <h2>Sessões recentes</h2>

      {sessions === null && !failed && (
        <p className="recent-empty">Carregando sessões…</p>
      )}

      {failed && sessions === null && (
        <p className="recent-empty">Não foi possível carregar as sessões.</p>
      )}

      {sessions !== null && sessions.length === 0 && (
        <p className="recent-empty">
          Nenhuma sessão ainda. Conecte em um computador para ela aparecer aqui.
        </p>
      )}

      {sessions !== null && sessions.length > 0 && (
        <ul className="recent-list">
          {sessions.map((session, index) => (
            <li key={session.sessionId} className="recent-row">
              <span
                className={`recent-dot ${index < 2 ? "recent-dot-live" : ""}`}
                aria-hidden="true"
              />
              <span className="recent-info">
                <span className="recent-name">
                  {session.computerName ?? "Computador removido"}
                </span>
                <span className="recent-when">
                  {formatWhen(session.startedAt ?? session.createdAt ?? "")}
                </span>
              </span>
              <span className="recent-duration">{formatDuration(session)}</span>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
