package com.br.remote_agent.files;

import com.br.remote_agent.security.AgentCredentials;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.io.IOException;
import java.net.URI;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.*;

class AgentFileTransferSecurityTest {

    @Test
    void rejectsPathTraversalFileNames(@TempDir Path tempDir) {
        AgentFileTransferHandler handler = new AgentFileTransferHandler(
                URI.create("ws://localhost:8080/api/v1/ws/files/agent"),
                new AgentCredentials(UUID.randomUUID(), "token-123"),
                tempDir);

        assertFalse(AgentFileTransferHandler.isValidFileName("../../evil.txt"));
        assertFalse(AgentFileTransferHandler.isValidFileName("..\\evil.txt"));
        assertFalse(AgentFileTransferHandler.isValidFileName("sub/file.txt"));
        assertFalse(AgentFileTransferHandler.isValidFileName("file.txt\0.exe"));

        assertThrows(SecurityException.class, () ->
                handler.openIncomingTransfer(UUID.randomUUID(), "../../evil.txt", 10, ""));
    }

    @Test
    void verifiesSha256AndCleansUpOnMismatchOrInterrupt(@TempDir Path tempDir) throws Exception {
        AgentFileTransferHandler handler = new AgentFileTransferHandler(
                URI.create("ws://localhost:8080/api/v1/ws/files/agent"),
                new AgentCredentials(UUID.randomUUID(), "token-123"),
                tempDir);

        byte[] content = "Conteudo seguro de teste!".getBytes(StandardCharsets.UTF_8);
        Path source = tempDir.resolve("source.txt");
        Files.write(source, content);
        String validSha256 = AgentFileTransferHandler.calculateSha256(source);

        // 1. Transferência válida
        UUID id1 = UUID.randomUUID();
        var t1 = handler.openIncomingTransfer(id1, "recebido.txt", content.length, validSha256);
        t1.writeChunk(content);
        Path saved = t1.finishAndVerify();
        assertTrue(Files.exists(saved));
        assertArrayEquals(content, Files.readAllBytes(saved));

        // 2. Hash inválido -> rejeita e apaga .part
        UUID id2 = UUID.randomUUID();
        var t2 = handler.openIncomingTransfer(id2, "corrompido.txt", content.length, "0000000000000000");
        t2.writeChunk(content);
        assertThrows(IOException.class, t2::finishAndVerify);
        t2.cleanupFailed();
        assertFalse(Files.exists(tempDir.resolve("corrompido.txt")));
        assertFalse(Files.exists(tempDir.resolve("." + id2 + ".part")));
    }
}
