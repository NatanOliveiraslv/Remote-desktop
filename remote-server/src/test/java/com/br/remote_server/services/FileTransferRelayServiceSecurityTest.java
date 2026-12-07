package com.br.remote_server.services;

import com.br.remote_server.enums.FileTransferDirection;
import com.br.remote_server.enums.FileTransferStatus;
import com.br.remote_server.infra.security.FileTransferValidator;
import com.br.remote_server.websocket.registry.FileTransferRegistry;
import com.br.remote_server.websocket.registry.RemoteSessionRegistry;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.ArgumentCaptor;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.Spy;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.web.socket.BinaryMessage;
import org.springframework.web.socket.TextMessage;
import org.springframework.web.socket.WebSocketSession;
import tools.jackson.databind.ObjectMapper;

import java.nio.ByteBuffer;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.*;
import static org.mockito.ArgumentMatchers.*;
import static org.mockito.Mockito.*;

@ExtendWith(MockitoExtension.class)
class FileTransferRelayServiceSecurityTest {

    @Spy
    private FileTransferRegistry fileRegistry = new FileTransferRegistry();
    @Mock
    private RemoteSessionRegistry remoteSessionRegistry;
    @Spy
    private FileTransferValidator validator = new FileTransferValidator();
    @Mock
    private FileTransferService auditService;
    @Spy
    private ObjectMapper objectMapper = new ObjectMapper();

    @InjectMocks
    private FileTransferRelayService relayService;

    private WebSocketSession clientSession;
    private WebSocketSession agentSession;
    private UUID remoteSessionId;

    @BeforeEach
    void setUp() {
        remoteSessionId = UUID.randomUUID();
        clientSession = mock(WebSocketSession.class);
        agentSession = mock(WebSocketSession.class);

        lenient().when(clientSession.getId()).thenReturn("client-ws-1");
        lenient().when(agentSession.getId()).thenReturn("agent-ws-1");
        lenient().when(clientSession.isOpen()).thenReturn(true);
        lenient().when(agentSession.isOpen()).thenReturn(true);
        lenient().when(remoteSessionRegistry.isActive(remoteSessionId)).thenReturn(true);

        fileRegistry.registerClientFileSession(remoteSessionId, clientSession);
        fileRegistry.registerAgentFileSession(remoteSessionId, agentSession);
    }

    @Test
    void rejectsMaliciousFileNameAndDoesNotAuditOrForward() throws Exception {
        UUID transferId = UUID.randomUUID();
        String payload = String.format(
                "{\"type\":\"FILE_TRANSFER_REQUEST\",\"remoteSessionId\":\"%s\",\"transferId\":\"%s\",\"fileName\":\"../../etc/passwd\",\"fileSize\":128,\"sha256\":\"abc\"}",
                remoteSessionId, transferId);

        relayService.handleText(clientSession, new TextMessage(payload), true);

        assertNull(fileRegistry.getTransfer(transferId));
        verify(auditService, never()).recordRequest(any(), any(), any(), any(), anyLong(), any());
        verify(agentSession, never()).sendMessage(any());

        ArgumentCaptor<TextMessage> captor = ArgumentCaptor.forClass(TextMessage.class);
        verify(clientSession).sendMessage(captor.capture());
        assertTrue(captor.getValue().getPayload().contains("Invalid file name or size"));
    }

    @Test
    void blocksChunksBeforeTransferIsAccepted() throws Exception {
        UUID transferId = UUID.randomUUID();
        fileRegistry.createTransfer(transferId, remoteSessionId, FileTransferDirection.CLIENT_TO_AGENT, "doc.pdf", 1024);

        BinaryMessage chunk = buildChunk(transferId, new byte[128]);
        relayService.handleBinary(clientSession, chunk);

        verify(agentSession, never()).sendMessage(any());
        verify(clientSession).sendMessage(any(TextMessage.class));
    }

    @Test
    void blocksChunksExceedingMaxChunkSize() throws Exception {
        UUID transferId = UUID.randomUUID();
        var transfer = fileRegistry.createTransfer(
                transferId, remoteSessionId, FileTransferDirection.CLIENT_TO_AGENT, "big.bin", 10_000_000L);
        transfer.markAccepted();

        BinaryMessage oversizedChunk = buildChunk(transferId, new byte[FileTransferValidator.MAX_CHUNK_SIZE_BYTES + 1]);
        relayService.handleBinary(clientSession, oversizedChunk);

        verify(agentSession, never()).sendMessage(any());
        ArgumentCaptor<TextMessage> captor = ArgumentCaptor.forClass(TextMessage.class);
        verify(clientSession).sendMessage(captor.capture());
        assertTrue(captor.getValue().getPayload().contains("MAX_CHUNK_SIZE"));
    }

    @Test
    void blocksChunksExceedingDeclaredFileSize() throws Exception {
        UUID transferId = UUID.randomUUID();
        var transfer = fileRegistry.createTransfer(
                transferId, remoteSessionId, FileTransferDirection.CLIENT_TO_AGENT, "small.txt", 100);
        transfer.markAccepted();

        // Primeiro chunk (60 bytes) passa
        relayService.handleBinary(clientSession, buildChunk(transferId, new byte[60]));
        verify(agentSession, times(1)).sendMessage(any(BinaryMessage.class));

        // Segundo chunk (60 bytes -> total 120 > 100) é bloqueado
        relayService.handleBinary(clientSession, buildChunk(transferId, new byte[60]));
        verify(agentSession, times(1)).sendMessage(any(BinaryMessage.class));
        verify(clientSession).sendMessage(any(TextMessage.class));
    }

    @Test
    void marksActiveTransferAsFailedWhenSessionDisconnectsMidTransfer() {
        UUID transferId = UUID.randomUUID();
        var transfer = fileRegistry.createTransfer(
                transferId, remoteSessionId, FileTransferDirection.CLIENT_TO_AGENT, "video.mp4", 5_000_000L);
        transfer.markAccepted();

        relayService.handleDisconnect(clientSession);

        assertNull(fileRegistry.getTransfer(transferId));
        verify(auditService).updateStatus(transferId, FileTransferStatus.FAILED, null);
    }

    @Test
    void buffersPartialBinaryMessagesUntilLastAndForwardsExactlyOneAssembledChunk() throws Exception {
        UUID transferId = UUID.randomUUID();
        var transfer = fileRegistry.createTransfer(
                transferId, remoteSessionId, FileTransferDirection.CLIENT_TO_AGENT, "doc.pdf", 1024);
        transfer.markAccepted();

        BinaryMessage full = buildChunk(transferId, new byte[60]);
        byte[] frame = new byte[full.getPayload().remaining()];
        full.getPayload().asReadOnlyBuffer().get(frame);

        byte[] firstHalf = java.util.Arrays.copyOfRange(frame, 0, 30);
        byte[] secondHalf = java.util.Arrays.copyOfRange(frame, 30, frame.length);

        // Fragmento intermediário (isLast=false) não pode ser repassado:
        // ele não carrega o cabeçalho UUID completo.
        relayService.handleBinary(clientSession, new BinaryMessage(ByteBuffer.wrap(firstHalf), false));
        verify(agentSession, never()).sendMessage(any());

        // Fragmento final remonta o frame e repassa exatamente uma vez.
        relayService.handleBinary(clientSession, new BinaryMessage(ByteBuffer.wrap(secondHalf), true));

        ArgumentCaptor<BinaryMessage> captor = ArgumentCaptor.forClass(BinaryMessage.class);
        verify(agentSession, times(1)).sendMessage(captor.capture());
        byte[] forwarded = new byte[captor.getValue().getPayload().remaining()];
        captor.getValue().getPayload().asReadOnlyBuffer().get(forwarded);
        assertArrayEquals(frame, forwarded);
    }

    @Test
    void rejectsOversizedFrameAssembledFromFragments() throws Exception {
        UUID transferId = UUID.randomUUID();
        var transfer = fileRegistry.createTransfer(
                transferId, remoteSessionId, FileTransferDirection.CLIENT_TO_AGENT, "big.bin", 10_000_000L);
        transfer.markAccepted();

        BinaryMessage full = buildChunk(transferId, new byte[FileTransferValidator.MAX_CHUNK_SIZE_BYTES + 1]);
        byte[] frame = new byte[full.getPayload().remaining()];
        full.getPayload().asReadOnlyBuffer().get(frame);

        relayService.handleBinary(clientSession,
                new BinaryMessage(ByteBuffer.wrap(java.util.Arrays.copyOfRange(frame, 0, 100)), false));
        relayService.handleBinary(clientSession,
                new BinaryMessage(ByteBuffer.wrap(java.util.Arrays.copyOfRange(frame, 100, frame.length)), true));

        verify(agentSession, never()).sendMessage(any(BinaryMessage.class));
        ArgumentCaptor<TextMessage> captor = ArgumentCaptor.forClass(TextMessage.class);
        verify(clientSession).sendMessage(captor.capture());
        assertTrue(captor.getValue().getPayload().contains("MAX_CHUNK_SIZE"));
    }

    @Test
    void forwardsReceiptConfirmationToClientWithoutRegistryLookup() throws Exception {
        // O registro da transferência já foi removido quando o
        // FILE_TRANSFER_COMPLETE passou; a confirmação do agent ainda assim
        // precisa chegar ao cliente.
        UUID transferId = UUID.randomUUID();
        String payload = String.format(
                "{\"type\":\"FILE_TRANSFER_RECEIVED\",\"remoteSessionId\":\"%s\",\"transferId\":\"%s\",\"fileName\":\"doc.pdf\"}",
                remoteSessionId, transferId);

        relayService.handleText(agentSession, new TextMessage(payload), false);

        ArgumentCaptor<TextMessage> captor = ArgumentCaptor.forClass(TextMessage.class);
        verify(clientSession).sendMessage(captor.capture());
        assertTrue(captor.getValue().getPayload().contains("FILE_TRANSFER_RECEIVED"));
        assertTrue(captor.getValue().getPayload().contains(transferId.toString()));
    }

    private static BinaryMessage buildChunk(UUID transferId, byte[] data) {
        ByteBuffer buffer = ByteBuffer.allocate(16 + data.length);
        buffer.putLong(transferId.getMostSignificantBits());
        buffer.putLong(transferId.getLeastSignificantBits());
        buffer.put(data);
        buffer.flip();
        return new BinaryMessage(buffer);
    }
}
