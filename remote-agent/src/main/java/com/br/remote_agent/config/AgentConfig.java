package com.br.remote_agent.config;

import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashSet;
import java.util.Properties;
import java.util.Set;

import com.br.remote_agent.security.SessionSecurityGuard;

/**
 * Agent runtime configuration loaded from (highest priority first):
 * 1. CLI flags (--server-uri, --max-width, --quality, --fps, --credentials-file)
 * 2. JVM system properties (agent.*)
 * 3. Environment variables (AGENT_*)
 * 4. Optional properties file (agent.properties in working directory or --config)
 * 5. Sensible defaults
 */
public final class AgentConfig {

    public static final String DEFAULT_SERVER_URI = "ws://localhost:8080/api/v1/ws/agent";
    public static final String DEFAULT_CREDENTIALS_FILE = ".agent-credentials";
    public static final String DEFAULT_CONFIG_FILE = "agent.properties";

    public static final int DEFAULT_MAX_WIDTH = QualityPreset.HIGH.maxWidth();
    public static final float DEFAULT_QUALITY = QualityPreset.HIGH.baseQuality();
    public static final int DEFAULT_FPS = 12;
    public static final int DEFAULT_CONSENT_TIMEOUT_SECONDS = 30;
    public static final int DEFAULT_INACTIVITY_TIMEOUT_SECONDS = 600;

    private final String serverUri;
    private final Path credentialsFile;
    private final int maxWidth;
    private final float jpegQuality;
    private final int targetFps;
    private final int consentTimeoutSeconds;
    private final int inactivityTimeoutSeconds;
    private final boolean unattendedEnabled;
    private final String unattendedPinHash;
    private final Set<String> allowedUsers;

    public AgentConfig(
            String serverUri,
            Path credentialsFile,
            int maxWidth,
            float jpegQuality,
            int targetFps) {
        this(
                serverUri,
                credentialsFile,
                maxWidth,
                jpegQuality,
                targetFps,
                DEFAULT_CONSENT_TIMEOUT_SECONDS,
                DEFAULT_INACTIVITY_TIMEOUT_SECONDS,
                false,
                "",
                Set.of());
    }

    public AgentConfig(
            String serverUri,
            Path credentialsFile,
            int maxWidth,
            float jpegQuality,
            int targetFps,
            int consentTimeoutSeconds,
            int inactivityTimeoutSeconds,
            boolean unattendedEnabled,
            String unattendedPinHash,
            Set<String> allowedUsers) {
        this.serverUri = serverUri;
        this.credentialsFile = credentialsFile;
        this.maxWidth = Math.max(320, Math.min(7680, maxWidth));
        this.jpegQuality = Math.max(0.1f, Math.min(1.0f, jpegQuality));
        this.targetFps = Math.max(1, Math.min(30, targetFps));
        this.consentTimeoutSeconds = Math.max(5, Math.min(120, consentTimeoutSeconds));
        this.inactivityTimeoutSeconds = Math.max(30, Math.min(86400, inactivityTimeoutSeconds));
        this.unattendedEnabled = unattendedEnabled;
        this.unattendedPinHash = unattendedPinHash != null ? unattendedPinHash.trim() : "";
        this.allowedUsers = allowedUsers != null ? Set.copyOf(allowedUsers) : Set.of();
    }

    public String serverUri() {
        return serverUri;
    }

    public Path credentialsFile() {
        return credentialsFile;
    }

    public int maxWidth() {
        return maxWidth;
    }

    public float jpegQuality() {
        return jpegQuality;
    }

    public int targetFps() {
        return targetFps;
    }

    public int consentTimeoutSeconds() {
        return consentTimeoutSeconds;
    }

    public int inactivityTimeoutSeconds() {
        return inactivityTimeoutSeconds;
    }

    public boolean unattendedEnabled() {
        return unattendedEnabled;
    }

    public String unattendedPinHash() {
        return unattendedPinHash;
    }

    public Set<String> allowedUsers() {
        return allowedUsers;
    }

    public static AgentConfig load(String[] args) {
        String configPathStr = resolveRaw(args, "--config", "agent.config", "AGENT_CONFIG_FILE", null, DEFAULT_CONFIG_FILE);
        Properties fileProps = loadPropertiesFile(Path.of(configPathStr));

        String serverUri = resolveRaw(
                args, "--server-uri", "agent.server-uri", "AGENT_SERVER_URI", fileProps, DEFAULT_SERVER_URI);
        String credentialsPath = resolveRaw(
                args, "--credentials-file", "agent.credentials.file", "AGENT_CREDENTIALS_FILE", fileProps, DEFAULT_CREDENTIALS_FILE);

        int maxWidth = parseInt(
                resolveRaw(args, "--max-width", "agent.screen.max-width", "AGENT_SCREEN_MAX_WIDTH", fileProps,
                        String.valueOf(DEFAULT_MAX_WIDTH)),
                DEFAULT_MAX_WIDTH);

        float quality = parseFloat(
                resolveRaw(args, "--quality", "agent.screen.quality", "AGENT_SCREEN_QUALITY", fileProps,
                        String.valueOf(DEFAULT_QUALITY)),
                DEFAULT_QUALITY);

        int fps = parseInt(
                resolveRaw(args, "--fps", "agent.screen.fps", "AGENT_SCREEN_FPS", fileProps,
                        String.valueOf(DEFAULT_FPS)),
                DEFAULT_FPS);

        int consentTimeout = parseInt(
                resolveRaw(args, "--consent-timeout", "agent.consent.timeout-seconds", "AGENT_CONSENT_TIMEOUT_SECONDS",
                        fileProps, String.valueOf(DEFAULT_CONSENT_TIMEOUT_SECONDS)),
                DEFAULT_CONSENT_TIMEOUT_SECONDS);

        int inactivityTimeout = parseInt(
                resolveRaw(args, "--inactivity-timeout", "agent.session.inactivity-timeout-seconds",
                        "AGENT_INACTIVITY_TIMEOUT_SECONDS", fileProps, String.valueOf(DEFAULT_INACTIVITY_TIMEOUT_SECONDS)),
                DEFAULT_INACTIVITY_TIMEOUT_SECONDS);

        boolean unattendedEnabled = Boolean.parseBoolean(
                resolveRaw(args, "--unattended", "agent.unattended.enabled", "AGENT_UNATTENDED_ENABLED",
                        fileProps, "false"));

        String pinHash = resolveRaw(
                args, "--unattended-pin-hash", "agent.unattended.pin-hash", "AGENT_UNATTENDED_PIN_HASH",
                fileProps, "");
        if (pinHash.isBlank()) {
            String rawPin = resolveRaw(
                    args, "--unattended-pin", "agent.unattended.pin", "AGENT_UNATTENDED_PIN",
                    fileProps, "");
            if (!rawPin.isBlank()) {
                pinHash = SessionSecurityGuard.hashPin(rawPin);
            }
        }

        String allowedUsersRaw = resolveRaw(
                args, "--allowed-users", "agent.allowed-users", "AGENT_ALLOWED_USERS", fileProps, "");
        Set<String> allowedUsers = parseAllowedUsers(allowedUsersRaw);

        return new AgentConfig(
                serverUri,
                Path.of(credentialsPath),
                maxWidth,
                quality,
                fps,
                consentTimeout,
                inactivityTimeout,
                unattendedEnabled,
                pinHash,
                allowedUsers);
    }

    private static Set<String> parseAllowedUsers(String raw) {
        if (raw == null || raw.isBlank()) {
            return Set.of();
        }
        Set<String> users = new HashSet<>();
        for (String part : raw.split(",")) {
            String trimmed = part.trim().toLowerCase();
            if (!trimmed.isEmpty()) {
                users.add(trimmed);
            }
        }
        return Set.copyOf(users);
    }

    private static Properties loadPropertiesFile(Path path) {
        Properties props = new Properties();
        if (Files.isRegularFile(path)) {
            try (InputStream in = Files.newInputStream(path)) {
                props.load(in);
            } catch (IOException e) {
                System.err.println("Warning: could not read config file " + path + ": " + e.getMessage());
            }
        }
        return props;
    }

    private static String resolveRaw(
            String[] args,
            String flagName,
            String sysProp,
            String envVar,
            Properties fileProps,
            String defaultValue) {
        if (args != null) {
            for (int i = 0; i < args.length; i++) {
                if (flagName.equalsIgnoreCase(args[i]) && i + 1 < args.length) {
                    return args[i + 1].trim();
                }
            }
        }

        String propVal = System.getProperty(sysProp);
        if (propVal != null && !propVal.isBlank()) {
            return propVal.trim();
        }

        String envVal = System.getenv(envVar);
        if (envVal != null && !envVal.isBlank()) {
            return envVal.trim();
        }

        if (fileProps != null) {
            String fileVal = fileProps.getProperty(sysProp);
            if (fileVal != null && !fileVal.isBlank()) {
                return fileVal.trim();
            }
        }

        return defaultValue;
    }

    private static int parseInt(String raw, int fallback) {
        try {
            return Integer.parseInt(raw.trim());
        } catch (Exception e) {
            return fallback;
        }
    }

    private static float parseFloat(String raw, float fallback) {
        try {
            return Float.parseFloat(raw.trim());
        } catch (Exception e) {
            return fallback;
        }
    }
}
