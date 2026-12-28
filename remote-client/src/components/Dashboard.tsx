import { useEffect, useRef, useState } from "react";
import type { FormEvent } from "react";
import type { Computer } from "../api/computers";
import { deleteComputer, renameComputer } from "../api/computers";
import { useAuth } from "../auth/auth-context";
import { useComputers } from "../hooks/useComputers";
import { useRemoteSession } from "../hooks/useRemoteSession";
import { loadRecoverableSession } from "../utils/sessionRecovery";
import { ComputerList } from "./ComputerList";
import { RecentSessions } from "./RecentSessions";
import { RemoteScreen } from "./RemoteScreen";
import { ThemeToggle } from "./ThemeToggle";
import { LockIcon, OrbitaLogo, OrbitaSymbol, RefreshIcon } from "./icons";

export function Dashboard() {
  const auth = useAuth();
  const session = useRemoteSession();
  // Sessão salva antes de um recarregamento da página (aba suspensa
  // descartada pelo navegador móvel): retoma direto, sem passar
  // pelo dashboard nem pedir novo consentimento.
  const [recovery] = useState(loadRecoverableSession);
  const [resuming, setResuming] = useState(recovery !== null);
  const [selected, setSelected] = useState<Computer | null>(
    recovery
      ? {
          id: recovery.computerId,
          nameComputer: recovery.computerName,
          operatingSystem: "",
          agentVersion: "",
          online: true,
        }
      : null
  );
  const [pinTarget, setPinTarget] = useState<Computer | null>(null);
  const [pinValue, setPinValue] = useState("");
  const [pinError, setPinError] = useState<string | null>(null);

  // PIN incorreto: volta pra tela de PIN do mesmo computador, com o
  // erro visível, para digitar de novo — sem reconectar sozinho.
  useEffect(() => {
    if (session.errorCode === "PIN_INCORRECT" && selected) {
      setPinTarget(selected);
      setPinValue("");
      setPinError("PIN incorreto. Tente novamente.");
    }
    // selected é o computador da tentativa que falhou.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [session.errorCode]);

  const resumeStartedRef = useRef(false);
  useEffect(() => {
    if (!recovery) return;
    // StrictMode (dev) roda o efeito duas vezes: a segunda retomada
    // substitui a primeira (o cleanup do hook fecha o socket dela),
    // então não bloquear com ref aqui.
    void session.resumeSession(recovery);
    resumeStartedRef.current = true;
    // Só na montagem: recovery é lido uma única vez.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (resumeStartedRef.current && session.status !== "disconnected") {
      setResuming(false);
    }
  }, [session.status]);

  const inSession =
    resuming ||
    session.status === "connecting" ||
    session.status === "connected";

  // A lista só é atualizada enquanto não há uma sessão aberta.
  const { computers, page, loading, error, refresh, setPageNumber } =
    useComputers(!inSession);

  const onlineCount = computers.filter((computer) => computer.online).length;

  const [sessionsRefreshKey, setSessionsRefreshKey] = useState(0);
  const wasInSessionRef = useRef(false);
  useEffect(() => {
    if (wasInSessionRef.current && !inSession) {
      setSessionsRefreshKey((key) => key + 1);
    }
    wasInSessionRef.current = inSession;
  }, [inSession]);

  function handleSelect(computer: Computer) {
    if (computer.unattendedEnabled) {
      setPinTarget(computer);
      setPinValue("");
      setPinError(null);
      return;
    }

    setSelected(computer);
    void session.connect(computer.id, undefined, computer.nameComputer);
  }

  function handlePinSubmit(event: FormEvent) {
    event.preventDefault();
    if (!pinTarget || !pinValue.trim()) return;

    const target = pinTarget;
    const pin = pinValue.trim();
    setPinTarget(null);
    setPinValue("");
    setPinError(null);
    setSelected(target);
    void session.connect(target.id, pin, target.nameComputer);
  }

  function handleConnectWithConsent() {
    if (!pinTarget) return;

    const target = pinTarget;
    setPinTarget(null);
    setPinValue("");
    setPinError(null);
    setSelected(target);
    void session.connect(target.id, undefined, target.nameComputer);
  }

  const totalCount = page ? page.totalElements : computers.length;
  const descriptionText = loading
    ? "Carregando computadores…"
    : page && page.totalPages > 1
      ? `${totalCount} dispositivos · ${onlineCount} online nesta página`
      : `${totalCount} ${totalCount === 1 ? "dispositivo" : "dispositivos"} · ${onlineCount} online`;

  return (
    <div className="app">
      {/* "inert" impede foco e cliques na lista atrás da sessão remota. */}
      <div className="app-content" inert={inSession}>
        <header className="app-header">
          <OrbitaLogo size={38} />

          <div className="app-user">
            <ThemeToggle />
            {auth.email && (
              <>
                <span className="app-avatar" aria-hidden="true">
                  {auth.email.charAt(0).toUpperCase()}
                </span>
                <span className="app-user-email">{auth.email}</span>
              </>
            )}
            <button
              type="button"
              className="btn btn-outline btn-sm"
              onClick={() => void auth.signOut()}
            >
              Sair
            </button>
          </div>
        </header>

        <main className="page">
          <nav className="page-tabs" aria-label="Seções">
            <span className="page-tab page-tab-active" aria-current="page">
              Meus computadores
            </span>
            <a className="page-tab" href="#sessoes-recentes">
              Sessões recentes
            </a>
          </nav>

          <div className="page-heading">
            <div>
              <h1>Meus computadores</h1>
              <p className="page-description">{descriptionText}</p>
            </div>

            <button type="button" className="btn btn-outline" onClick={refresh}>
              <RefreshIcon size={18} />
              Atualizar
            </button>
          </div>

          {!inSession && !pinTarget && session.statusMessage && (
            <div
              className={`notice ${session.status === "error" ? "notice-error" : ""}`}
              role={session.status === "error" ? "alert" : "status"}
            >
              {session.statusMessage}
            </div>
          )}

          <div className="dashboard-grid">
            <div className="dashboard-list">
              <ComputerList
                computers={computers}
                page={page}
                onPageChange={setPageNumber}
                loading={loading}
                error={error}
                onSelect={handleSelect}
                onRetry={refresh}
                onRename={async (computer, name) => {
                  await renameComputer(computer.id, name);
                  refresh();
                }}
                onDelete={async (computer) => {
                  await deleteComputer(computer.id);
                  refresh();
                }}
              />
            </div>

            <RecentSessions refreshKey={sessionsRefreshKey} />
          </div>
        </main>
      </div>

      {pinTarget && (
        <div
          className="modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-labelledby="pin-modal-title"
        >
          <form className="modal-card pin-card" onSubmit={handlePinSubmit}>
            <div className="pin-symbol">
              <OrbitaSymbol size={72} />
            </div>
            <h2 id="pin-modal-title">{pinTarget.nameComputer}</h2>
            <p className="modal-description pin-description">
              <LockIcon size={18} />
              Digite o PIN de acesso sem aprovação
            </p>

            {pinError && (
              <p className="notice notice-error" role="alert">
                {pinError}
              </p>
            )}

            <input
              type="password"
              className="modal-input pin-input"
              value={pinValue}
              onChange={(event) => setPinValue(event.target.value)}
              placeholder="••••"
              aria-label="PIN de acesso"
              autoComplete="off"
              autoFocus
            />

            <div className="modal-actions">
              <button
                type="submit"
                className="btn btn-primary btn-block"
                disabled={!pinValue.trim()}
              >
                Entrar em {pinTarget.nameComputer}
              </button>
              <button
                type="button"
                className="btn btn-outline btn-block"
                onClick={handleConnectWithConsent}
              >
                Pedir aprovação na tela
              </button>
              <button
                type="button"
                className="btn btn-ghost btn-block"
                onClick={() => {
                  setPinTarget(null);
                  setPinValue("");
                  setPinError(null);
                }}
              >
                Cancelar
              </button>
            </div>
          </form>
        </div>
      )}

      {inSession && selected && (
        <RemoteScreen
          computerId={selected.id}
          computerName={selected.nameComputer}
          status={session.status}
          statusMessage={session.statusMessage}
          hasFrame={session.hasFrame}
          canvasRef={session.canvasRef}
          videoRef={session.videoRef}
          videoActive={session.videoActive}
          remoteSessionId={session.remoteSessionId}
          remoteScreenWidth={session.remoteScreenWidth}
          remoteScreenHeight={session.remoteScreenHeight}
          fps={session.fps}
          screenStatic={session.screenStatic}
          latencyMs={session.latencyMs}
          transport={session.transport}
          filesChannel={session.filesChannel}
          filesFragmentation={session.filesFragmentation}
          socketRef={session.socketRef}
          sendControl={session.sendControl}
          onDisconnect={session.disconnect}
        />
      )}
    </div>
  );
}
