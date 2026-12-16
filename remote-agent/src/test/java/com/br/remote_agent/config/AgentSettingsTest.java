package com.br.remote_agent.config;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.nio.file.Files;
import java.nio.file.Path;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

class AgentSettingsTest {

    @TempDir
    Path tempDir;

    @Test
    void defaultsMatchApprovedLayout() {
        AgentSettings settings = AgentSettings.load(tempDir.resolve("agent.properties"));

        assertTrue(settings.allowRemoteAccess());
        assertFalse(settings.startWithSystem());
        assertTrue(settings.autoUpdate());
        assertEquals(QualityPreset.HIGH, settings.qualityPreset());
        assertFalse(settings.unattendedEnabled());
        assertEquals(30, settings.consentTimeoutSeconds());
        assertEquals(600, settings.inactivityTimeoutSeconds());
        assertEquals("", settings.computerName());
        assertEquals(0L, settings.lastAccessAt());
    }

    @Test
    void saveAndReloadRoundTrip() throws Exception {
        Path file = tempDir.resolve("agent.properties");
        AgentSettings settings = AgentSettings.load(file);
        settings.setComputerName("PC do quarto");
        settings.setAccountEmail("natan@email.com");
        settings.setAllowRemoteAccess(false);
        settings.setStartWithSystem(true);
        settings.setAutoUpdate(false);
        settings.setQualityPreset(QualityPreset.MEDIUM);
        settings.setUnattendedEnabled(true);
        settings.setUnattendedPinHash("hash-do-pin");
        settings.setConsentTimeoutSeconds(45);
        settings.setInactivityTimeoutSeconds(900);
        settings.recordLastAccess("Natan (Web)", 1_700_000_000_000L);
        settings.save();

        AgentSettings reloaded = AgentSettings.load(file);
        assertEquals("PC do quarto", reloaded.computerName());
        assertEquals("natan@email.com", reloaded.accountEmail());
        assertFalse(reloaded.allowRemoteAccess());
        assertTrue(reloaded.startWithSystem());
        assertFalse(reloaded.autoUpdate());
        assertEquals(QualityPreset.MEDIUM, reloaded.qualityPreset());
        assertTrue(reloaded.unattendedEnabled());
        assertEquals("hash-do-pin", reloaded.unattendedPinHash());
        assertEquals(45, reloaded.consentTimeoutSeconds());
        assertEquals(900, reloaded.inactivityTimeoutSeconds());
        assertEquals("Natan (Web)", reloaded.lastAccessBy());
        assertEquals(1_700_000_000_000L, reloaded.lastAccessAt());
    }

    @Test
    void qualityPresetWritesKeysAgentConfigReads() throws Exception {
        Path file = tempDir.resolve("agent.properties");
        AgentSettings settings = AgentSettings.load(file);
        settings.setQualityPreset(QualityPreset.LOW);
        settings.save();

        AgentConfig config = AgentConfig.load(new String[] {"--config", file.toString()});
        assertEquals(QualityPreset.LOW.maxWidth(), config.maxWidth());
        assertEquals(QualityPreset.LOW.baseQuality(), config.jpegQuality(), 0.001f);
    }

    @Test
    void savePreservesUnknownKeys() throws Exception {
        Path file = tempDir.resolve("agent.properties");
        Files.writeString(file, "agent.allowed-users=natan@email.com\nagent.screen.fps=20\n");

        AgentSettings settings = AgentSettings.load(file);
        settings.setComputerName("PC do quarto");
        settings.save();

        String content = Files.readString(file);
        assertTrue(content.contains("agent.allowed-users=natan@email.com"), content);
        assertTrue(content.contains("agent.screen.fps=20"), content);
    }

    @Test
    void clearAccountStateKeepsPreferences() throws Exception {
        Path file = tempDir.resolve("agent.properties");
        AgentSettings settings = AgentSettings.load(file);
        settings.setComputerName("PC do quarto");
        settings.setAccountEmail("natan@email.com");
        settings.recordLastAccess("Natan", 123L);
        settings.setStartWithSystem(true);
        settings.clearAccountState();
        settings.save();

        AgentSettings reloaded = AgentSettings.load(file);
        assertEquals("", reloaded.computerName());
        assertEquals("", reloaded.accountEmail());
        assertEquals(0L, reloaded.lastAccessAt());
        assertTrue(reloaded.startWithSystem());
    }
}
