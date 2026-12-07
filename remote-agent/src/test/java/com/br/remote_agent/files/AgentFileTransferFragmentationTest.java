package com.br.remote_agent.files;

import com.br.remote_agent.security.AgentCredentials;
import com.fasterxml.jackson.databind.ObjectMapper;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.net.URI;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.SecureRandom;
import java.util.Arrays;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.*;

/**
 * Regression tests for the client -> agent file receive path.
 *
 * Root cause: the JDK HttpClient WebSocket listener delivers a large binary
 * message in fragments (Tomcat fragments ~8 KB on the wire), but
 * AgentFileTransferHandler.onBinary used to treat every fragment as a complete
 * frame. Only the first fragment carries the 16-byte UUID header, so every
 * later fragment was parsed as a transferId from file data, the lookup failed
 * and the chunk was silently dropped. The file then failed verification
 * ("Incomplete file"), the .part file was deleted and nothing ever appeared
 * in Downloads/RemoteDesktop — while the client still reported "Arquivo enviado".
 */
class AgentFileTransferFragmentationTest {

    private static final int FRAGMENT_BYTES = 8 * 1024; // ~Tomcat wire fragmentation

    @Test
    void reassemblesChunkSplitIntoMultipleBinaryFragments() {
        AgentFileTransferHandler.BinaryFrameAssembler assembler =
                new AgentFileTransferHandler.BinaryFrameAssembler();

        byte[] chunk = new byte[AgentFileTransferHandler.CHUNK_SIZE_BYTES];
        new SecureRandom().nextBytes(chunk);
        byte[] frame = buildFrame(UUID.randomUUID(), chunk);

        int offset = 0;
        byte[] reassembled = null;
        while (offset < frame.length) {
            int len = Math.min(FRAGMENT_BYTES, frame.length - offset);
            boolean last = offset + len == frame.length;
            byte[] fragment = Arrays.copyOfRange(frame, offset, offset + len);
            byte[] result = assembler.add(ByteBuffer.wrap(fragment), last);
            if (last) {
                reassembled = result;
            } else {
                assertNull(result, "Intermediate fragment must not produce a frame");
            }
            offset += len;
        }

        assertNotNull(reassembled, "Final fragment must produce the complete frame");
        assertArrayEquals(frame, reassembled);
    }

    @Test
    void unfragmentedFrameStillDeliveredAsSingleMessage() {
        AgentFileTransferHandler.BinaryFrameAssembler assembler =
                new AgentFileTransferHandler.BinaryFrameAssembler();
        byte[] frame = buildFrame(UUID.randomUUID(), "hello".getBytes(StandardCharsets.UTF_8));
        assertArrayEquals(frame, assembler.add(ByteBuffer.wrap(frame), true));
    }

    @Test
    void fragmentedTransferLandsInDestinationDirWithValidSha256(@TempDir Path tempDir) throws Exception {
        AgentFileTransferHandler handler = new AgentFileTransferHandler(
                URI.create("ws://localhost:8080/api/v1/ws/files/agent"),
                new AgentCredentials(UUID.randomUUID(), "token-123"),
                tempDir);

        // 200 KB file => 4 chunks of 64 KB (last one partial), like a real upload.
        byte[] content = new byte[200 * 1024];
        new SecureRandom().nextBytes(content);
        Path source = tempDir.resolve("source.bin");
        Files.write(source, content);
        String sha256 = AgentFileTransferHandler.calculateSha256(source);

        UUID transferId = UUID.randomUUID();
        handler.openIncomingTransfer(transferId, "arquivo.bin", content.length, sha256);

        AgentFileTransferHandler.BinaryFrameAssembler assembler =
                new AgentFileTransferHandler.BinaryFrameAssembler();

        int offset = 0;
        while (offset < content.length) {
            int chunkLen = Math.min(AgentFileTransferHandler.CHUNK_SIZE_BYTES, content.length - offset);
            byte[] frame = buildFrame(transferId, Arrays.copyOfRange(content, offset, offset + chunkLen));

            // Deliver the frame the way the JDK listener sees it on the wire:
            // split into ~8 KB fragments, last=false until the final fragment.
            int fragOffset = 0;
            while (fragOffset < frame.length) {
                int len = Math.min(FRAGMENT_BYTES, frame.length - fragOffset);
                boolean last = fragOffset + len == frame.length;
                byte[] complete = assembler.add(
                        ByteBuffer.wrap(Arrays.copyOfRange(frame, fragOffset, fragOffset + len)), last);
                if (complete != null) {
                    handler.handleBinaryChunk(complete);
                }
                fragOffset += len;
            }
            offset += chunkLen;
        }

        String completeJson = new ObjectMapper().writeValueAsString(java.util.Map.of(
                "type", "FILE_TRANSFER_COMPLETE",
                "transferId", transferId.toString()));
        handler.handleIncomingComplete(new ObjectMapper().readTree(completeJson));

        Path saved = tempDir.resolve("arquivo.bin");
        assertTrue(Files.exists(saved), "File must land in the destination dir after fragmented delivery");
        assertArrayEquals(content, Files.readAllBytes(saved),
                "Saved bytes must match the sent content (SHA-256 verified inside finishAndVerify)");
        assertFalse(Files.exists(tempDir.resolve("." + transferId + ".part")),
                "Temporary .part file must be moved, not left behind");
    }

    private static byte[] buildFrame(UUID transferId, byte[] chunk) {
        ByteBuffer buffer = ByteBuffer.allocate(16 + chunk.length);
        buffer.putLong(transferId.getMostSignificantBits());
        buffer.putLong(transferId.getLeastSignificantBits());
        buffer.put(chunk);
        return buffer.array();
    }
}
