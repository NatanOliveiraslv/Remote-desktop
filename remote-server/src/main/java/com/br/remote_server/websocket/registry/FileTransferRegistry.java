package com.br.remote_server.websocket.registry;

import com.br.remote_server.enums.FileTransferDirection;
import org.springframework.stereotype.Component;
import org.springframework.web.socket.WebSocketSession;

import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;

@Component
public class FileTransferRegistry {

    private static final long MAX_BYTES_PER_SECOND = 64L * 1024 * 1024; // teto de segurança; o ritmo real é o backpressure dos lados

    // Sessões conectadas no canal separado de arquivos, indexadas por remoteSessionId
    private final Map<UUID, WebSocketSession> clientFileSessions = new ConcurrentHashMap<>();
    private final Map<UUID, WebSocketSession> agentFileSessions = new ConcurrentHashMap<>();
    private final Map<UUID, ActiveFileTransfer> transfers = new ConcurrentHashMap<>();

    public void registerClientFileSession(UUID remoteSessionId, WebSocketSession session) {
        clientFileSessions.put(remoteSessionId, session);
    }

    public void registerAgentFileSession(UUID remoteSessionId, WebSocketSession session) {
        agentFileSessions.put(remoteSessionId, session);
    }

    public WebSocketSession getClientFileSession(UUID remoteSessionId) {
        return clientFileSessions.get(remoteSessionId);
    }

    public WebSocketSession getAgentFileSession(UUID remoteSessionId) {
        return agentFileSessions.get(remoteSessionId);
    }

    public ActiveFileTransfer createTransfer(
            UUID transferId,
            UUID remoteSessionId,
            FileTransferDirection direction,
            String fileName,
            long fileSizeBytes) {

        ActiveFileTransfer transfer = new ActiveFileTransfer(
                transferId, remoteSessionId, direction, fileName, fileSizeBytes);
        transfers.put(transferId, transfer);
        return transfer;
    }

    public ActiveFileTransfer getTransfer(UUID transferId) {
        return transfers.get(transferId);
    }

    public ActiveFileTransfer removeTransfer(UUID transferId) {
        return transfers.remove(transferId);
    }

    public List<ActiveFileTransfer> removeAllForSession(WebSocketSession session) {
        clientFileSessions.values().removeIf(s -> s.getId().equals(session.getId()));
        agentFileSessions.values().removeIf(s -> s.getId().equals(session.getId()));

        List<ActiveFileTransfer> affected = new ArrayList<>();
        for (ActiveFileTransfer transfer : new ArrayList<>(transfers.values())) {
            WebSocketSession client = clientFileSessions.get(transfer.remoteSessionId);
            WebSocketSession agent = agentFileSessions.get(transfer.remoteSessionId);
            if (client == null || agent == null) {
                if (transfers.remove(transfer.transferId) != null) {
                    affected.add(transfer);
                }
            }
        }
        return affected;
    }

    public static final class ActiveFileTransfer {
        public final UUID transferId;
        public final UUID remoteSessionId;
        public final FileTransferDirection direction;
        public final String fileName;
        public final long fileSizeBytes;

        private volatile boolean accepted = false;
        private long bytesTransferred = 0L;
        private long windowStartMs = System.currentTimeMillis();
        private long bytesInWindow = 0;

        public ActiveFileTransfer(
                UUID transferId,
                UUID remoteSessionId,
                FileTransferDirection direction,
                String fileName,
                long fileSizeBytes) {
            this.transferId = transferId;
            this.remoteSessionId = remoteSessionId;
            this.direction = direction;
            this.fileName = fileName;
            this.fileSizeBytes = fileSizeBytes;
        }

        public boolean isAccepted() {
            return accepted;
        }

        public void markAccepted() {
            this.accepted = true;
        }

        public synchronized boolean tryConsumeChunk(int chunkLength) {
            if (!accepted) {
                return false;
            }
            if (bytesTransferred + chunkLength > fileSizeBytes) {
                return false;
            }

            long now = System.currentTimeMillis();
            if (now - windowStartMs >= 1000L) {
                windowStartMs = now;
                bytesInWindow = 0;
            }

            if (bytesInWindow + chunkLength > MAX_BYTES_PER_SECOND) {
                return false; // Rate limit atingido
            }

            bytesInWindow += chunkLength;
            bytesTransferred += chunkLength;
            return true;
        }

        public synchronized long getBytesTransferred() {
            return bytesTransferred;
        }
    }
}