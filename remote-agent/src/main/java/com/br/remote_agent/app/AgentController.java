package com.br.remote_agent.app;

import java.io.IOException;
import java.net.URI;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;

import javax.swing.JOptionPane;
import javax.swing.SwingUtilities;

import com.br.remote_agent.api.AgentApiClient;
import com.br.remote_agent.api.GoogleLoginFlow;
import com.br.remote_agent.config.AgentConfig;
import com.br.remote_agent.config.AgentInfo;
import com.br.remote_agent.config.AgentSettings;
import com.br.remote_agent.security.AgentCredentials;
import com.br.remote_agent.security.SecureCredentialStore;
import com.br.remote_agent.ui.CreateAccountWindow;
import com.br.remote_agent.ui.LoginWindow;
import com.br.remote_agent.ui.MainWindow;
import com.br.remote_agent.ui.RegisterComputerWindow;
import com.br.remote_agent.ui.SettingsWindow;
import com.br.remote_agent.websocket.AgentWebSocketHandler;

/**
 * Orchestrates the Agent UI flow (issue #9):
 *
 * <pre>
 * no credentials → Login → Cadastrar computador → Main window (online)
 * credentials    → Main window (online, or disabled by the switch)
 * </pre>
 *
 * Network calls run on a background executor; windows are only touched
 * through their thread-safe methods. The server address is fixed in
 * {@link AgentInfo} and never shown to the user.
 */
public final class AgentController {

    private final String[] args;
    private final AgentSettings settings;
    private final Path credentialsPath;
    private final SecureCredentialStore credentialStore = new SecureCredentialStore();
    private final AgentApiClient apiClient = new AgentApiClient();
    private final ExecutorService executor = Executors.newCachedThreadPool(runnable -> {
        Thread thread = new Thread(runnable, "remote-agent-ui-worker");
        thread.setDaemon(true);
        return thread;
    });

    private AgentCredentials credentials;
    private AgentWebSocketHandler handler;
    private LoginWindow loginWindow;
    private CreateAccountWindow createAccountWindow;
    private String pendingFirstName = "";
    private RegisterComputerWindow registerWindow;
    private MainWindow mainWindow;
    private SettingsWindow settingsWindow;
    private GoogleLoginFlow googleFlow;
    private String pendingAccessToken;
    private String pendingEmail;
    private volatile boolean shuttingDown;

    public AgentController(String[] args, AgentSettings settings, Path credentialsPath) {
        this.args = args;
        this.settings = settings;
        this.credentialsPath = credentialsPath;
    }

    /** Entry point: main window when credentials exist, login otherwise. */
    public void start(AgentCredentials existingCredentials) {
        this.credentials = existingCredentials;
        if (existingCredentials != null) {
            showMainWindow();
            if (settings.allowRemoteAccess()) {
                connect();
            } else {
                mainWindow.setStatus(MainWindow.Status.DISABLED, 0L);
            }
        } else {
            showLoginWindow();
        }
    }

    public void shutdown() {
        shuttingDown = true;
        if (googleFlow != null) {
            googleFlow.close();
        }
        disconnect();
        executor.shutdownNow();
    }

    // ---------------------------------------------------------------- login

    private void showLoginWindow() {
        if (loginWindow == null) {
            loginWindow = new LoginWindow(new LoginWindow.Listener() {
                @Override
                public void onSignIn(String email, String password) {
                    signIn(email, password);
                }

                @Override
                public void onGoogleSignIn() {
                    signInWithGoogle();
                }

                @Override
                public void onCreateAccount() {
                    showCreateAccountWindow();
                }

                @Override
                public void onClose() {
                    exitApplication();
                }
            });
        }
        loginWindow.setBusy(false, "");
        loginWindow.show();
    }

    private void signIn(String email, String password) {
        if (email.isBlank() || password.isBlank()) {
            loginWindow.showError("Preencha e-mail e senha para entrar.");
            return;
        }
        loginWindow.setBusy(true, "Entrando…");
        executor.execute(() -> {
            try {
                String accessToken = apiClient.signIn(email, password);
                onLoginSuccess(accessToken, email);
            } catch (AgentApiClient.ApiException e) {
                loginWindow.setBusy(false, "");
                loginWindow.showError(e.getMessage());
            }
        });
    }

    private void showCreateAccountWindow() {
        if (loginWindow != null) {
            loginWindow.hide();
        }
        if (createAccountWindow == null) {
            createAccountWindow = new CreateAccountWindow(new CreateAccountWindow.Listener() {
                @Override
                public void onCreateAccount(String firstName, String lastName,
                                            String email, String password) {
                    createAccount(firstName, lastName, email, password);
                }

                @Override
                public void onBackToLogin() {
                    createAccountWindow.hide();
                    showLoginWindow();
                }

                @Override
                public void onClose() {
                    exitApplication();
                }
            });
        }
        createAccountWindow.setBusy(false, "");
        createAccountWindow.show();
    }

    private void createAccount(String firstName, String lastName, String email, String password) {
        if (firstName.isBlank() || lastName.isBlank() || email.isBlank() || password.isBlank()) {
            createAccountWindow.showError("Preencha nome, sobrenome, e-mail e senha.");
            return;
        }
        createAccountWindow.setBusy(true, "Criando sua conta…");
        executor.execute(() -> {
            try {
                apiClient.createAccount(firstName, lastName, email, password);
                String accessToken = apiClient.signIn(email, password);
                pendingFirstName = firstName;
                if (createAccountWindow != null) {
                    createAccountWindow.setBusy(false, "");
                    createAccountWindow.hide();
                }
                onLoginSuccess(accessToken, email);
            } catch (AgentApiClient.ApiException e) {
                createAccountWindow.setBusy(false, "");
                createAccountWindow.showError(e.getMessage());
            }
        });
    }

    private void signInWithGoogle() {
        loginWindow.setBusy(true, "Abrindo o navegador para o login com Google…");
        googleFlow = new GoogleLoginFlow(apiClient);
        googleFlow.start()
                .orTimeout(3, TimeUnit.MINUTES)
                .whenComplete((accessToken, error) -> {
                    if (googleFlow != null) {
                        googleFlow.close();
                        googleFlow = null;
                    }
                    if (shuttingDown) {
                        return;
                    }
                    if (error != null) {
                        loginWindow.setBusy(false, "");
                        loginWindow.showError(googleErrorMessage(error));
                        return;
                    }
                    String email = AgentApiClient.emailFromAccessToken(accessToken);
                    onLoginSuccess(accessToken, email);
                });
    }

    private String googleErrorMessage(Throwable error) {
        Throwable cause = error;
        while (cause.getCause() != null && !(cause instanceof AgentApiClient.ApiException)
                && !(cause instanceof TimeoutException)) {
            cause = cause.getCause();
        }
        if (cause instanceof TimeoutException) {
            return "O login com Google demorou demais. Tente novamente.";
        }
        if (cause instanceof AgentApiClient.ApiException api) {
            return api.getMessage();
        }
        return "Não foi possível entrar com o Google. Tente novamente.";
    }

    private void onLoginSuccess(String accessToken, String email) {
        pendingAccessToken = accessToken;
        pendingEmail = email != null ? email : "";
        if (pendingFirstName == null || pendingFirstName.isBlank()) {
            executor.execute(() -> {
                String firstName = apiClient.fetchFirstName(accessToken);
                if (!firstName.isBlank()) {
                    pendingFirstName = firstName;
                }
            });
        }
        if (loginWindow != null) {
            loginWindow.setBusy(false, "");
            loginWindow.hide();
        }
        registerWindow = new RegisterComputerWindow(
                pendingEmail.isBlank() ? "sua conta" : pendingEmail,
                new RegisterComputerWindow.Listener() {
                    @Override
                    public void onRegister(String computerName) {
                        registerComputer(computerName);
                    }

                    @Override
                    public void onUseAnotherAccount() {
                        pendingAccessToken = null;
                        pendingEmail = null;
                        if (registerWindow != null) {
                            registerWindow.dispose();
                            registerWindow = null;
                        }
                        showLoginWindow();
                    }

                    @Override
                    public void onClose() {
                        exitApplication();
                    }
                });
        registerWindow.show();
    }

    // ------------------------------------------------------------- register

    private void registerComputer(String computerName) {
        if (computerName.isBlank()) {
            registerWindow.showError("Dê um nome para este computador.");
            return;
        }
        registerWindow.setBusy(true, "Cadastrando este computador…");
        executor.execute(() -> {
            try {
                AgentApiClient.RegisteredComputer registered = apiClient.registerComputer(
                        pendingAccessToken, computerName,
                        AgentInfo.operatingSystem(), AgentInfo.VERSION);
                credentials = new AgentCredentials(registered.id(), registered.agentToken());
                credentialStore.saveCredentials(credentialsPath, credentials);
                settings.setComputerName(registered.nameComputer());
                settings.setAccountEmail(pendingEmail);
                if (pendingFirstName == null || pendingFirstName.isBlank()) {
                    pendingFirstName = apiClient.fetchFirstName(pendingAccessToken);
                }
                settings.setAccountFirstName(pendingFirstName != null ? pendingFirstName : "");
                settings.setAllowRemoteAccess(true);
                saveSettingsQuietly();
                pendingAccessToken = null;
                if (registerWindow != null) {
                    registerWindow.dispose();
                    registerWindow = null;
                }
                if (loginWindow != null) {
                    loginWindow.dispose();
                    loginWindow = null;
                }
                if (createAccountWindow != null) {
                    createAccountWindow.dispose();
                    createAccountWindow = null;
                }
                showMainWindow();
                connect();
            } catch (AgentApiClient.ApiException e) {
                registerWindow.setBusy(false, "");
                registerWindow.showError(e.getMessage());
            } catch (IOException e) {
                registerWindow.setBusy(false, "");
                registerWindow.showError("Não foi possível salvar as credenciais neste PC: "
                        + e.getMessage());
            }
        });
    }

    // ------------------------------------------------------------ main flow

    private void showMainWindow() {
        if (mainWindow == null) {
            mainWindow = new MainWindow(settings.allowRemoteAccess(), new MainWindow.Listener() {
                @Override
                public void onAllowRemoteAccessChanged(boolean allow) {
                    settings.setAllowRemoteAccess(allow);
                    saveSettingsQuietly();
                    if (allow) {
                        connect();
                    } else {
                        disconnect();
                        mainWindow.setStatus(MainWindow.Status.DISABLED, 0L);
                    }
                }

                @Override
                public void onOpenSettings() {
                    openSettings();
                }

                @Override
                public void onSignOut() {
                    confirmSignOut();
                }

                @Override
                public void onClose() {
                    exitApplication();
                }
            });
        }
        mainWindow.setIdentity(settings.computerName(), settings.accountEmail());
        mainWindow.setAllowRemoteAccess(settings.allowRemoteAccess());
        mainWindow.setLastAccess(displayNameFor(settings.lastAccessBy()), settings.lastAccessAt());
        mainWindow.show();
    }

    /** Shows the account first name instead of the e-mail when it is the owner. */
    private String displayNameFor(String requestedBy) {
        if (requestedBy != null && requestedBy.equalsIgnoreCase(settings.accountEmail())
                && !settings.accountFirstName().isBlank()) {
            return settings.accountFirstName();
        }
        return requestedBy;
    }

    private synchronized void connect() {
        if (credentials == null || shuttingDown) {
            return;
        }
        disconnect();
        mainWindow.setStatus(MainWindow.Status.CONNECTING, 0L);
        try {
            AgentConfig config = AgentConfig.load(args);
            AgentWebSocketHandler newHandler = new AgentWebSocketHandler(
                    URI.create(config.serverUri()), credentials, config);
            newHandler.setConnectionListener(connected -> {
                if (handler != newHandler || shuttingDown) {
                    return;
                }
                if (connected) {
                    mainWindow.setStatus(MainWindow.Status.ONLINE, System.currentTimeMillis());
                } else if (settings.allowRemoteAccess()) {
                    mainWindow.setStatus(MainWindow.Status.OFFLINE, 0L);
                }
            });
            newHandler.setSessionListener(requestedBy -> {
                settings.recordLastAccess(requestedBy, System.currentTimeMillis());
                saveSettingsQuietly();
                if (mainWindow != null) {
                    mainWindow.setLastAccess(displayNameFor(settings.lastAccessBy()), settings.lastAccessAt());
                }
            });
            handler = newHandler;
            newHandler.connect();
        } catch (Exception e) {
            System.err.println("Could not start Agent connection: " + e.getMessage());
            mainWindow.setStatus(MainWindow.Status.OFFLINE, 0L);
        }
    }

    private synchronized void disconnect() {
        AgentWebSocketHandler current = handler;
        handler = null;
        if (current != null) {
            executor.execute(current::close);
        }
    }

    private void openSettings() {
        if (settingsWindow != null) {
            return;
        }
        settingsWindow = new SettingsWindow(settings, edited -> {
            settingsWindow = null;
            settings.setStartWithSystem(edited.startWithSystem());
            settings.setAutoUpdate(edited.autoUpdate());
            settings.setQualityPreset(edited.qualityPreset());
            settings.setUnattendedEnabled(edited.unattendedEnabled());
            settings.setUnattendedPinHash(edited.unattendedPinHash());
            settings.setConsentTimeoutSeconds(edited.consentTimeoutSeconds());
            settings.setInactivityTimeoutSeconds(edited.inactivityTimeoutSeconds());
            saveSettingsQuietly();
            // Runtime config is read when the handler is created, so saving
            // while online reconnects briefly with the new values.
            if (settings.allowRemoteAccess() && credentials != null) {
                connect();
            }
        }, () -> settingsWindow = null);
        settingsWindow.show();
    }

    private void confirmSignOut() {
        SwingUtilities.invokeLater(() -> {
            int choice = JOptionPane.showConfirmDialog(null,
                    "Sair da conta neste computador?\n\n"
                            + "O computador deixa de ficar online e, para voltar, "
                            + "será preciso entrar e cadastrar novamente.",
                    "Sair da conta", JOptionPane.YES_NO_OPTION, JOptionPane.WARNING_MESSAGE);
            if (choice != JOptionPane.YES_OPTION) {
                return;
            }
            disconnect();
            credentials = null;
            try {
                Files.deleteIfExists(credentialsPath);
            } catch (IOException e) {
                System.err.println("Could not delete credentials file: " + e.getMessage());
            }
            settings.clearAccountState();
            saveSettingsQuietly();
            if (settingsWindow != null) {
                settingsWindow.disposeWindow();
                settingsWindow = null;
            }
            if (mainWindow != null) {
                mainWindow.dispose();
                mainWindow = null;
            }
            showLoginWindow();
        });
    }

    private void saveSettingsQuietly() {
        try {
            settings.save();
        } catch (IOException e) {
            System.err.println("Could not save settings: " + e.getMessage());
        }
    }

    private void exitApplication() {
        shutdown();
        System.exit(0);
    }
}
