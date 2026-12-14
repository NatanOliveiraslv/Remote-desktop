package com.br.remote_agent;

import java.awt.GraphicsEnvironment;
import java.io.IOException;
import java.net.URI;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.UUID;
import java.util.concurrent.CountDownLatch;

import javax.swing.SwingUtilities;
import javax.swing.UIManager;

import com.br.remote_agent.app.AgentController;
import com.br.remote_agent.config.AgentConfig;
import com.br.remote_agent.config.AgentSettings;
import com.br.remote_agent.security.AgentCredentials;
import com.br.remote_agent.security.SecureCredentialStore;
import com.br.remote_agent.websocket.AgentWebSocketHandler;

/**
 * Entry point for the standalone remote Agent.
 *
 * With a display available, the Agent opens its interface (issue #9): login
 * and automatic computer registration on first access, main window with
 * online status afterwards. Headless (or with --no-ui) it keeps the old
 * terminal behavior, resolving credentials from flags/env/file/console.
 */
public final class AgentApplication {

    private static final Path LEGACY_COMPUTER_ID_FILE = Path.of("computer-id.txt");

    private AgentApplication() {
    }

    public static void main(String[] args) throws InterruptedException {
        AgentConfig config = AgentConfig.load(args);
        Path credentialsPath = config.credentialsFile();

        checkLegacyCredentials(credentialsPath);

        if (!GraphicsEnvironment.isHeadless() && !hasFlag(args, "--no-ui")) {
            runWithUi(args, config, credentialsPath);
            return;
        }
        runInTerminal(args, config, credentialsPath);
    }

    private static void runWithUi(String[] args, AgentConfig config, Path credentialsPath) {
        try {
            UIManager.setLookAndFeel(UIManager.getSystemLookAndFeelClassName());
        } catch (Exception ignored) {
            // default look and feel is fine
        }
        AgentSettings settings = AgentSettings.load(Path.of(AgentConfig.DEFAULT_CONFIG_FILE));
        AgentCredentials existing = resolveExistingCredentials(args, credentialsPath);
        AgentController controller = new AgentController(args, settings, credentialsPath);
        Runtime.getRuntime().addShutdownHook(new Thread(controller::shutdown));
        SwingUtilities.invokeLater(() -> controller.start(existing));
    }

    /**
     * Credentials already available without asking the user: CLI flags,
     * environment, or the encrypted credentials file. Null means first
     * access — the login screen takes it from there.
     */
    static AgentCredentials resolveExistingCredentials(String[] args, Path credentialsPath) {
        String computerId = flagValue(args, "--computer-id");
        String token = flagValue(args, "--token");
        if (computerId == null) {
            computerId = System.getenv("AGENT_COMPUTER_ID");
        }
        if (token == null) {
            token = System.getenv("AGENT_TOKEN");
        }
        if (computerId != null && token != null && !computerId.isBlank() && !token.isBlank()) {
            try {
                return new AgentCredentials(UUID.fromString(computerId.trim()), token.trim());
            } catch (IllegalArgumentException e) {
                System.err.println("Invalid --computer-id value: " + e.getMessage());
            }
        }
        if (Files.isRegularFile(credentialsPath)) {
            try {
                return new SecureCredentialStore().loadCredentials(credentialsPath);
            } catch (IOException e) {
                System.err.println("Could not load saved credentials: " + e.getMessage());
            }
        }
        return null;
    }

    private static void runInTerminal(String[] args, AgentConfig config, Path credentialsPath)
            throws InterruptedException {
        try {
            SecureCredentialStore credentialStore = new SecureCredentialStore();
            AgentCredentials credentials = credentialStore.resolveCredentials(args, credentialsPath);

            AgentWebSocketHandler handler = new AgentWebSocketHandler(
                    URI.create(config.serverUri()), credentials, config);

            Runtime.getRuntime().addShutdownHook(new Thread(handler::close));

            System.out.println("==================================================");
            System.out.println(" Remote Agent Starting");
            System.out.println(" Server:           " + config.serverUri());
            System.out.println(" Computer ID:      " + credentials.computerId());
            System.out.println(" Agent Token:      " + credentials.maskedToken());
            System.out.println(" Credentials File: " + credentialsPath.toAbsolutePath());
            System.out.printf(" Stream Config:    maxWidth=%dpx, quality=%.2f, fps=%d%n",
                    config.maxWidth(), config.jpegQuality(), config.targetFps());
            System.out.println(" Keep this terminal open while using the Agent.");
            System.out.println("==================================================");

            handler.connect();
            new CountDownLatch(1).await();
        } catch (IllegalArgumentException e) {
            System.err.println("Configuration error: " + e.getMessage());
        } catch (IOException e) {
            System.err.println("I/O error with credentials: " + e.getMessage());
        } catch (Exception e) {
            System.err.println("Could not start Agent: " + e.getMessage());
            e.printStackTrace();
        }
    }

    private static boolean hasFlag(String[] args, String flag) {
        if (args == null) {
            return false;
        }
        for (String arg : args) {
            if (flag.equalsIgnoreCase(arg)) {
                return true;
            }
        }
        return false;
    }

    private static String flagValue(String[] args, String flag) {
        if (args == null) {
            return null;
        }
        for (int i = 0; i < args.length - 1; i++) {
            if (flag.equalsIgnoreCase(args[i])) {
                return args[i + 1];
            }
        }
        return null;
    }

    private static void checkLegacyCredentials(Path targetCredentialsPath) {
        if (!Files.exists(targetCredentialsPath) && Files.exists(LEGACY_COMPUTER_ID_FILE)) {
            System.out.println("[Notice] Found legacy computer-id.txt.");
            System.out.println("[Notice] remote-server now requires authentication via both computerId and agentToken.");
            System.out.println("[Notice] Open the Agent and sign in to register this computer automatically.");
        }
    }
}
