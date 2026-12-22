import { useEffect, useRef, useState } from "react";
import type { Computer, PageMetadata } from "../api/computers";
import { ApprovalIcon, LockIcon, MonitorIcon, PhoneIcon } from "./icons";

interface ComputerListProps {
  computers: Computer[];
  loading: boolean;
  error: string | null;
  onSelect: (computer: Computer) => void;
  onRetry: () => void;
  onRename: (computer: Computer, name: string) => Promise<void>;
  onDelete: (computer: Computer) => Promise<void>;
  page?: PageMetadata | null;
  onPageChange?: (newPage: number) => void;
}

function formatLastSeen(lastSeenAt?: string | null): string | null {
  if (!lastSeenAt) return null;
  const seen = new Date(lastSeenAt);
  if (Number.isNaN(seen.getTime())) return null;
  const minutes = Math.floor((Date.now() - seen.getTime()) / 60000);
  if (minutes < 1) return "visto agora há pouco";
  if (minutes < 60) return `visto há ${minutes} min`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `visto há ${hours} h`;
  const days = Math.floor(hours / 24);
  if (days < 30) return `visto há ${days} ${days === 1 ? "dia" : "dias"}`;
  return `visto em ${seen.toLocaleDateString("pt-BR")}`;
}

function describe(computer: Computer): string {
  return [
    computer.operatingSystem,
    computer.agentVersion && `Agent v${computer.agentVersion}`,
    !computer.online && formatLastSeen(computer.lastSeenAt),
  ]
    .filter(Boolean)
    .join(" · ");
}

// O backend ainda não informa o tipo do dispositivo: quando informar
// (deviceType "phone"), o ícone vira celular; sem o campo, computador.
function isPhone(computer: Computer): boolean {
  const type = computer.deviceType?.toLowerCase();
  return type === "phone" || type === "mobile" || type === "celular";
}

export function ComputerList({
  computers,
  loading,
  error,
  onSelect,
  onRetry,
  onRename,
  onDelete,
  page,
  onPageChange,
}: ComputerListProps) {
  const [menuFor, setMenuFor] = useState<string | null>(null);
  const [renameTarget, setRenameTarget] = useState<Computer | null>(null);
  const [renameValue, setRenameValue] = useState("");
  const [deleteTarget, setDeleteTarget] = useState<Computer | null>(null);
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!menuFor) return;
    function onClickOutside(event: MouseEvent) {
      if (menuRef.current && !menuRef.current.contains(event.target as Node)) {
        setMenuFor(null);
      }
    }
    document.addEventListener("mousedown", onClickOutside);
    return () => document.removeEventListener("mousedown", onClickOutside);
  }, [menuFor]);

  async function handleRenameSubmit(event: React.FormEvent) {
    event.preventDefault();
    if (!renameTarget || !renameValue.trim()) return;
    setBusy(true);
    setActionError(null);
    try {
      await onRename(renameTarget, renameValue.trim());
      setRenameTarget(null);
    } catch (err) {
      setActionError(err instanceof Error ? err.message : "Não foi possível renomear.");
    } finally {
      setBusy(false);
    }
  }

  async function handleDeleteConfirm() {
    if (!deleteTarget) return;
    setBusy(true);
    setActionError(null);
    try {
      await onDelete(deleteTarget);
      setDeleteTarget(null);
    } catch (err) {
      setActionError(err instanceof Error ? err.message : "Não foi possível remover.");
    } finally {
      setBusy(false);
    }
  }

  if (loading) {
    return (
      <ul className="pc-list" aria-busy="true" aria-label="Carregando computadores">
        {[0, 1, 2].map((i) => (
          <li key={i} className="pc-row pc-skeleton" />
        ))}
      </ul>
    );
  }

  if (computers.length === 0) {
    return (
      <div className="state-box" role={error ? "alert" : undefined}>
        <p>{error ?? "Nenhum computador cadastrado ainda."}</p>
        {page && page.number > 0 ? (
          <button
            type="button"
            className="btn btn-outline"
            onClick={() => onPageChange?.(0)}
          >
            Voltar para a primeira página
          </button>
        ) : error ? (
          <button type="button" className="btn btn-outline" onClick={onRetry}>
            Tentar novamente
          </button>
        ) : null}
      </div>
    );
  }

  return (
    <>
      {error && (
        <div className="notice notice-error" role="alert">
          {error} Exibindo a última lista carregada.
        </div>
      )}

      <ul className="pc-list">
        {computers.map((computer) => (
          <li key={computer.id} className="pc-item">
            <div className={`pc-row ${computer.online ? "" : "pc-row-offline"}`}>
              <span className={`pc-icon ${computer.online ? "" : "pc-icon-offline"}`}>
                {isPhone(computer) ? (
                  <PhoneIcon size={32} />
                ) : (
                  <MonitorIcon size={32} />
                )}
              </span>

              <span className="pc-info">
                <span
                  className={`pc-status ${computer.online ? "pc-status-online" : ""}`}
                >
                  <span className="badge-dot" />
                  {computer.online ? "ONLINE" : "OFFLINE"}
                </span>
                <span className="pc-name">{computer.nameComputer}</span>
                <span className="pc-meta">{describe(computer)}</span>
                <span className="access-badge">
                  {computer.unattendedEnabled ? (
                    <>
                      <LockIcon size={18} />
                      PIN
                    </>
                  ) : (
                    <>
                      <ApprovalIcon size={18} />
                      Aprovação
                    </>
                  )}
                </span>
              </span>

              {computer.online ? (
                <button
                  type="button"
                  className="btn btn-ink pc-connect"
                  onClick={() => onSelect(computer)}
                >
                  Conectar
                </button>
              ) : (
                <button
                  type="button"
                  className="btn btn-outline pc-connect"
                  disabled
                  title="Computador offline"
                >
                  Offline
                </button>
              )}
            </div>

            <div
              className="pc-menu-wrap"
              ref={menuFor === computer.id ? menuRef : undefined}
            >
              <button
                type="button"
                className="pc-menu-button"
                aria-label={`Opções de ${computer.nameComputer}`}
                aria-haspopup="menu"
                aria-expanded={menuFor === computer.id}
                onClick={() =>
                  setMenuFor(menuFor === computer.id ? null : computer.id)
                }
              >
                ⋮
              </button>
              {menuFor === computer.id && (
                <div className="pc-menu" role="menu">
                  <button
                    type="button"
                    role="menuitem"
                    onClick={() => {
                      setMenuFor(null);
                      setActionError(null);
                      setRenameValue(computer.nameComputer);
                      setRenameTarget(computer);
                    }}
                  >
                    Renomear
                  </button>
                  <button
                    type="button"
                    role="menuitem"
                    className="pc-menu-danger"
                    onClick={() => {
                      setMenuFor(null);
                      setActionError(null);
                      setDeleteTarget(computer);
                    }}
                  >
                    Remover
                  </button>
                </div>
              )}
            </div>
          </li>
        ))}
      </ul>

      {page && page.totalPages > 1 && (
        <nav className="pagination" aria-label="Navegação entre páginas">
          <button
            type="button"
            className="btn btn-outline btn-sm"
            disabled={page.number <= 0 || loading}
            onClick={() => onPageChange?.(page.number - 1)}
          >
            Anterior
          </button>
          <span className="pagination-info">
            Página {page.number + 1} de {page.totalPages}
          </span>
          <button
            type="button"
            className="btn btn-outline btn-sm"
            disabled={page.number >= page.totalPages - 1 || loading}
            onClick={() => onPageChange?.(page.number + 1)}
          >
            Próxima
          </button>
        </nav>
      )}

      {renameTarget && (
        <div
          className="modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-labelledby="rename-modal-title"
        >
          <form className="modal-card" onSubmit={handleRenameSubmit}>
            <h2 id="rename-modal-title">Renomear computador</h2>
            <input
              type="text"
              className="modal-input"
              value={renameValue}
              maxLength={100}
              onChange={(event) => setRenameValue(event.target.value)}
              placeholder="Nome do computador"
              autoFocus
            />
            {actionError && (
              <div className="notice notice-error" role="alert">
                {actionError}
              </div>
            )}
            <div className="modal-actions">
              <button
                type="submit"
                className="btn btn-primary"
                disabled={busy || !renameValue.trim()}
              >
                {busy ? "Salvando…" : "Salvar nome"}
              </button>
              <button
                type="button"
                className="btn btn-outline"
                disabled={busy}
                onClick={() => setRenameTarget(null)}
              >
                Cancelar
              </button>
            </div>
          </form>
        </div>
      )}

      {deleteTarget && (
        <div
          className="modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-labelledby="delete-modal-title"
        >
          <div className="modal-card">
            <h2 id="delete-modal-title">Remover computador?</h2>
            <p className="modal-description">
              <strong>{deleteTarget.nameComputer}</strong> será removido da sua
              lista e o acesso dele será revogado: se estiver online, a
              conexão cai na hora. Para usar de novo, será preciso cadastrar
              o computador outra vez nele.
            </p>
            {actionError && (
              <div className="notice notice-error" role="alert">
                {actionError}
              </div>
            )}
            <div className="modal-actions">
              <button
                type="button"
                className="btn btn-danger"
                disabled={busy}
                onClick={handleDeleteConfirm}
              >
                {busy ? "Removendo…" : "Remover computador"}
              </button>
              <button
                type="button"
                className="btn btn-outline"
                disabled={busy}
                onClick={() => setDeleteTarget(null)}
              >
                Cancelar
              </button>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
