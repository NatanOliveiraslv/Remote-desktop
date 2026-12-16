package com.br.remote_agent.config;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Properties;

/**
 * User-facing Agent settings persisted in agent.properties — the same file
 * {@link AgentConfig#load(String[])} reads, so values saved here are picked
 * up by the runtime config on the next connect. Unknown keys already in the
 * file (allowed users, FPS, server URI overrides…) are preserved on save.
 */
public final class AgentSettings {

    // Keys shared with AgentConfig
    static final String KEY_MAX_WIDTH = "agent.screen.max-width";
    static final String KEY_QUALITY = "agent.screen.quality";
    static final String KEY_CONSENT_TIMEOUT = "agent.consent.timeout-seconds";
    static final String KEY_INACTIVITY_TIMEOUT = "agent.session.inactivity-timeout-seconds";
    static final String KEY_UNATTENDED_ENABLED = "agent.unattended.enabled";
    static final String KEY_UNATTENDED_PIN_HASH = "agent.unattended.pin-hash";

    // UI / account state
    static final String KEY_COMPUTER_NAME = "agent.computer-name";
    static final String KEY_ACCOUNT_EMAIL = "agent.account-email";
    static final String KEY_ACCOUNT_FIRST_NAME = "agent.account-first-name";
    static final String KEY_ALLOW_REMOTE_ACCESS = "agent.ui.allow-remote-access";
    static final String KEY_START_WITH_SYSTEM = "agent.ui.start-with-system";
    static final String KEY_AUTO_UPDATE = "agent.ui.auto-update";
    static final String KEY_LAST_ACCESS_BY = "agent.last-access.by";
    static final String KEY_LAST_ACCESS_AT = "agent.last-access.at";

    private final Path file;
    private final Properties properties;

    private AgentSettings(Path file, Properties properties) {
        this.file = file;
        this.properties = properties;
    }

    public static AgentSettings load(Path file) {
        Properties properties = new Properties();
        if (Files.isRegularFile(file)) {
            try (InputStream in = Files.newInputStream(file)) {
                properties.load(in);
            } catch (IOException e) {
                System.err.println("Warning: could not read settings file " + file + ": " + e.getMessage());
            }
        }
        return new AgentSettings(file, properties);
    }

    public synchronized void save() throws IOException {
        Path parent = file.toAbsolutePath().getParent();
        if (parent != null) {
            Files.createDirectories(parent);
        }
        try (OutputStream out = Files.newOutputStream(file)) {
            properties.store(out, "Remote Agent settings");
        }
    }

    // --- account / computer identity (display state from registration) ---

    public String computerName() {
        return properties.getProperty(KEY_COMPUTER_NAME, "").trim();
    }

    public void setComputerName(String name) {
        setOrRemove(KEY_COMPUTER_NAME, name);
    }

    public String accountEmail() {
        return properties.getProperty(KEY_ACCOUNT_EMAIL, "").trim();
    }

    public void setAccountEmail(String email) {
        setOrRemove(KEY_ACCOUNT_EMAIL, email);
    }

    public String accountFirstName() {
        return properties.getProperty(KEY_ACCOUNT_FIRST_NAME, "").trim();
    }

    public void setAccountFirstName(String firstName) {
        setOrRemove(KEY_ACCOUNT_FIRST_NAME, firstName);
    }

    public String lastAccessBy() {
        return properties.getProperty(KEY_LAST_ACCESS_BY, "").trim();
    }

    /** Epoch millis of the last accepted session, or 0 when never accessed. */
    public long lastAccessAt() {
        try {
            return Long.parseLong(properties.getProperty(KEY_LAST_ACCESS_AT, "0").trim());
        } catch (NumberFormatException e) {
            return 0L;
        }
    }

    public void recordLastAccess(String requestedBy, long atEpochMs) {
        setOrRemove(KEY_LAST_ACCESS_BY, requestedBy);
        properties.setProperty(KEY_LAST_ACCESS_AT, Long.toString(atEpochMs));
    }

    public void clearAccountState() {
        properties.remove(KEY_COMPUTER_NAME);
        properties.remove(KEY_ACCOUNT_EMAIL);
        properties.remove(KEY_ACCOUNT_FIRST_NAME);
        properties.remove(KEY_LAST_ACCESS_BY);
        properties.remove(KEY_LAST_ACCESS_AT);
    }

    // --- preferences ---

    public boolean allowRemoteAccess() {
        return Boolean.parseBoolean(properties.getProperty(KEY_ALLOW_REMOTE_ACCESS, "true"));
    }

    public void setAllowRemoteAccess(boolean allow) {
        properties.setProperty(KEY_ALLOW_REMOTE_ACCESS, Boolean.toString(allow));
    }

    /** Preference only for now — implementation lands with issue #18. */
    public boolean startWithSystem() {
        return Boolean.parseBoolean(properties.getProperty(KEY_START_WITH_SYSTEM, "false"));
    }

    public void setStartWithSystem(boolean start) {
        properties.setProperty(KEY_START_WITH_SYSTEM, Boolean.toString(start));
    }

    /** Preference only for now — implementation lands with issue #27. */
    public boolean autoUpdate() {
        return Boolean.parseBoolean(properties.getProperty(KEY_AUTO_UPDATE, "true"));
    }

    public void setAutoUpdate(boolean autoUpdate) {
        properties.setProperty(KEY_AUTO_UPDATE, Boolean.toString(autoUpdate));
    }

    // --- transmission / access (consumed by AgentConfig) ---

    public QualityPreset qualityPreset() {
        int maxWidth = parseInt(properties.getProperty(KEY_MAX_WIDTH), AgentConfig.DEFAULT_MAX_WIDTH);
        QualityPreset closest = QualityPreset.HIGH;
        int bestDiff = Integer.MAX_VALUE;
        for (QualityPreset preset : QualityPreset.values()) {
            int diff = Math.abs(preset.maxWidth() - maxWidth);
            if (diff < bestDiff) {
                bestDiff = diff;
                closest = preset;
            }
        }
        return closest;
    }

    public void setQualityPreset(QualityPreset preset) {
        properties.setProperty(KEY_MAX_WIDTH, Integer.toString(preset.maxWidth()));
        properties.setProperty(KEY_QUALITY, Float.toString(preset.baseQuality()));
    }

    public boolean unattendedEnabled() {
        return Boolean.parseBoolean(properties.getProperty(KEY_UNATTENDED_ENABLED, "false"));
    }

    public void setUnattendedEnabled(boolean enabled) {
        properties.setProperty(KEY_UNATTENDED_ENABLED, Boolean.toString(enabled));
    }

    public String unattendedPinHash() {
        return properties.getProperty(KEY_UNATTENDED_PIN_HASH, "").trim();
    }

    public void setUnattendedPinHash(String pinHash) {
        setOrRemove(KEY_UNATTENDED_PIN_HASH, pinHash);
    }

    public int consentTimeoutSeconds() {
        return parseInt(properties.getProperty(KEY_CONSENT_TIMEOUT),
                AgentConfig.DEFAULT_CONSENT_TIMEOUT_SECONDS);
    }

    public void setConsentTimeoutSeconds(int seconds) {
        properties.setProperty(KEY_CONSENT_TIMEOUT, Integer.toString(seconds));
    }

    public int inactivityTimeoutSeconds() {
        return parseInt(properties.getProperty(KEY_INACTIVITY_TIMEOUT),
                AgentConfig.DEFAULT_INACTIVITY_TIMEOUT_SECONDS);
    }

    public void setInactivityTimeoutSeconds(int seconds) {
        properties.setProperty(KEY_INACTIVITY_TIMEOUT, Integer.toString(seconds));
    }

    private void setOrRemove(String key, String value) {
        if (value == null || value.isBlank()) {
            properties.remove(key);
        } else {
            properties.setProperty(key, value.trim());
        }
    }

    private static int parseInt(String raw, int fallback) {
        if (raw == null || raw.isBlank()) {
            return fallback;
        }
        try {
            return Integer.parseInt(raw.trim());
        } catch (NumberFormatException e) {
            return fallback;
        }
    }
}
