package com.br.remote_server.services;

import com.br.remote_server.websocket.SessionSends;
import com.br.remote_server.enums.FileTransferDirection;
import com.br.remote_server.enums.FileTransferStatus;
import com.br.remote_server.infra.security.FileTransferValidator;
import com.br.remote_server.websocket.registry.FileTransferRegistry;
import com.br.remote_server.websocket.registry.FileTransferRegistry.ActiveFileTransfer;
import com.br.remote_server.websocket.registry.RemoteSessionRegistry;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.stereotype.Service;
import org.springframework.web.socket.BinaryMessage;
import org.springframework.web.socket.TextMessage;
import org.springframework.web.socket.WebSocketSession;
import tools.jackson.databind.JsonNode;
import tools.jackson.databind.ObjectMapper;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.util.Map;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;

@Service
public class FileTransferRelayService {

    @Autowired
    private FileTransferRegistry fileRegistry;
    @Autowired
    private RemoteSessionRegistry remoteSessionRegistry;
    @Autowired
    private FileTransferValidator validator;
    @Autowired
    private FileTransferService auditService;
    @Autowired
    private ObjectMapper objectMapper;

    // Buffers de fragmentos de mensagens binárias parciais, por sessão de origem.
    // O Spring/Tomcat normalmente remonta a mensagem antes de entregá-la aqui
    // (handler "whole"), mas se um fragmento chegar (isLast=false), ele não
    // carrega o cabeçalho UUID completo e não pode ser validado nem repassado
    // sozinho: acumulamos até o fragmento final e só então processamos o
    // frame completo (mesma regra do lado do agent).
    private final Map<String, ByteArrayOutputStream> partialBinaryBuffers = new ConcurrentHashMap<>();

    public void handleText(WebSocketSession sender, TextMessage message, boolean fromClient) throws IOException {
        JsonNode json = objectMapper.readTree(message.getPayload());
        String type = json.path("type").asText();

        switch (type) {
            case "PING" -> sendJson(sender, Map.of("type", "PONG"));
            case "FILE_CHANNEL_REGISTER" -> handleRegister(sender, json, fromClient);
            case "FILE_TRANSFER_REQUEST" -> handleRequest(sender, json, fromClient);
            case "FILE_TRANSFER_ACCEPT" -> handleAccept(sender, json);
            case "FILE_TRANSFER_REJECT" -> handleReject(sender, json);
            case "FILE_TRANSFER_CANCEL" -> handleCancel(sender, json);
            case "FILE_TRANSFER_COMPLETE" -> handleComplete(sender, json);
            case "FILE_TRANSFER_RECEIVED", "FILE_TRANSFER_FAILED" -> forwardToPeer(sender, json, fromClient);
            default -> sendError(sender, "Unsupported file message type: " + type);
        }
    }

    private void handleRegister(WebSocketSession session, JsonNode json, boolean fromClient) throws IOException {
        UUID remoteSessionId = parseUuid(json.path("remoteSessionId").asText());
        if (remoteSessionId == null || !remoteSessionRegistry.isActive(remoteSessionId)) {
            System.out.println("[arquivos] registro recusado (sessão inválida/inativa) de "
                    + (fromClient ? "client" : "agent") + ": " + remoteSessionId);
            sendError(session, "Invalid or inactive remoteSessionId");
            return;
        }
        System.out.println("[arquivos] canal registrado (" + (fromClient ? "client" : "agent")
                + ") para a sessão " + remoteSessionId);

        if (fromClient) {
            fileRegistry.registerClientFileSession(remoteSessionId, session);
        } else {
            fileRegistry.registerAgentFileSession(remoteSessionId, session);
        }
        sendJson(session, Map.of("type", "FILE_CHANNEL_READY", "remoteSessionId", remoteSessionId.toString()));
    }

    private void handleRequest(WebSocketSession sender, JsonNode json, boolean fromClient) throws IOException {
        UUID remoteSessionId = parseUuid(json.path("remoteSessionId").asText());
        UUID transferId = parseUuid(json.path("transferId").asText());
        String fileName = json.path("fileName").asText("");
        long fileSize = json.path("fileSize").asLong(-1);
        String sha256 = json.path("sha256").asText("");

        if (remoteSessionId == null || transferId == null || !remoteSessionRegistry.isActive(remoteSessionId)) {
            sendError(sender, "Invalid or inactive remote session");
            return;
        }
        if (!validator.isValidFileName(fileName) || !validator.isValidFileSize(fileSize)) {
            sendError(sender, "Invalid file name or size");
            return;
        }

        FileTransferDirection direction = fromClient
                ? FileTransferDirection.CLIENT_TO_AGENT
                : FileTransferDirection.AGENT_TO_CLIENT;

        WebSocketSession target = fromClient
                ? fileRegistry.getAgentFileSession(remoteSessionId)
                : fileRegistry.getClientFileSession(remoteSessionId);

        if (target == null || !target.isOpen()) {
            System.out.println("[arquivos] pedido sem canal do outro lado ("
                    + (fromClient ? "agent" : "client") + " offline) na sessão " + remoteSessionId);
            sendError(sender, "Target file channel is offline");
            return;
        }

        fileRegistry.createTransfer(transferId, remoteSessionId, direction, fileName, fileSize);
        auditService.recordRequest(transferId, remoteSessionId, direction, fileName, fileSize, sha256);

        sendJson(target, Map.of(
                "type", "FILE_TRANSFER_REQUEST",
                "remoteSessionId", remoteSessionId.toString(),
                "transferId", transferId.toString(),
                "direction", direction.name(),
                "fileName", fileName,
                "fileSize", fileSize,
                "sha256", sha256));
    }

    private void handleAccept(WebSocketSession sender, JsonNode json) throws IOException {
        UUID transferId = parseUuid(json.path("transferId").asText());
        ActiveFileTransfer transfer = transferId != null ? fileRegistry.getTransfer(transferId) : null;
        if (transfer == null) {
            sendError(sender, "Transfer not found");
            return;
        }

        transfer.markAccepted();
        auditService.updateStatus(transferId, FileTransferStatus.ACCEPTED, null);

        WebSocketSession initiator = getInitiatorSession(transfer);
        if (initiator != null && initiator.isOpen()) {
            sendJson(initiator, Map.of(
                    "type", "FILE_TRANSFER_ACCEPT",
                    "transferId", transferId.toString()));
        }
    }

    private void handleReject(WebSocketSession sender, JsonNode json) throws IOException {
        UUID transferId = parseUuid(json.path("transferId").asText());
        ActiveFileTransfer transfer = transferId != null ? fileRegistry.removeTransfer(transferId) : null;
        if (transfer == null) return;

        auditService.updateStatus(transferId, FileTransferStatus.REJECTED, null);

        WebSocketSession initiator = getInitiatorSession(transfer);
        if (initiator != null && initiator.isOpen()) {
            sendJson(initiator, Map.of(
                    "type", "FILE_TRANSFER_REJECT",
                    "transferId", transferId.toString(),
                    "reason", json.path("reason").asText("Transfer rejected")));
        }
    }

    private void handleCancel(WebSocketSession sender, JsonNode json) throws IOException {
        UUID transferId = parseUuid(json.path("transferId").asText());
        ActiveFileTransfer transfer = transferId != null ? fileRegistry.removeTransfer(transferId) : null;
        if (transfer == null) return;

        auditService.updateStatus(transferId, FileTransferStatus.CANCELLED, null);

        WebSocketSession peer = getPeerSession(transfer, sender);
        if (peer != null && peer.isOpen()) {
            sendJson(peer, Map.of("type", "FILE_TRANSFER_CANCEL", "transferId", transferId.toString()));
        }
    }

    private void handleComplete(WebSocketSession sender, JsonNode json) throws IOException {
        UUID transferId = parseUuid(json.path("transferId").asText());
        ActiveFileTransfer transfer = transferId != null ? fileRegistry.removeTransfer(transferId) : null;
        if (transfer == null) return;

        String finalHash = json.path("sha256").asText(null);
        auditService.updateStatus(transferId, FileTransferStatus.COMPLETED, finalHash);

        WebSocketSession peer = getPeerSession(transfer, sender);
        if (peer != null && peer.isOpen()) {
            sendJson(peer, Map.of(
                    "type", "FILE_TRANSFER_COMPLETE",
                    "transferId", transferId.toString(),
                    "sha256", finalHash != null ? finalHash : ""));
        }
    }

    // Formato binário: [16 bytes transferId (UUID)] + [bytes do chunk (até 256 KB)]
    public void handleBinary(WebSocketSession sender, BinaryMessage message) throws IOException {
        ByteBuffer payload = message.getPayload().asReadOnlyBuffer();
        byte[] bytes = new byte[payload.remaining()];
        payload.get(bytes);

        if (!message.isLast()) {
            // Fragmento intermediário: ainda não é um frame válido (só o
            // primeiro carrega o UUID). Acumula e aguarda o fragmento final.
            ByteArrayOutputStream pending = partialBinaryBuffers.computeIfAbsent(
                    sender.getId(), k -> new ByteArrayOutputStream());
            synchronized (pending) {
                pending.write(bytes);
            }
            return;
        }

        ByteArrayOutputStream pending = partialBinaryBuffers.remove(sender.getId());
        byte[] frame;
        if (pending != null && pending.size() > 0) {
            synchronized (pending) {
                pending.write(bytes);
                frame = pending.toByteArray();
            }
        } else {
            frame = bytes;
        }
        processCompleteBinaryFrame(sender, frame);
    }

    private void processCompleteBinaryFrame(WebSocketSession sender, byte[] frame) throws IOException {
        if (frame.length <= 16) {
            sendError(sender, "Invalid binary chunk");
            return;
        }

        ByteBuffer payload = ByteBuffer.wrap(frame);
        UUID transferId = new UUID(payload.getLong(), payload.getLong());
        int chunkLength = payload.remaining();

        if (!validator.isValidChunkSize(chunkLength)) {
            sendError(sender, "Chunk exceeds MAX_CHUNK_SIZE");
            return;
        }

        ActiveFileTransfer transfer = fileRegistry.getTransfer(transferId);
        if (transfer == null || !transfer.tryConsumeChunk(chunkLength)) {
            sendError(sender, "Transfer not accepted, size exceeded, or rate limit reached");
            return;
        }

        WebSocketSession receiver = getReceiverSession(transfer);
        if (receiver != null && receiver.isOpen()) {
            SessionSends.send(receiver, new BinaryMessage(ByteBuffer.wrap(frame), true));
        }
    }

    /**
     * Confirmação de recebimento/verificação (agent -> client) ou falha na
     * verificação. Não depende do registro da transferência — que já foi
     * removido quando o FILE_TRANSFER_COMPLETE passou — apenas repassa ao
     * peer da sessão indicada, para o cliente saber se o arquivo realmente
     * foi salvo no computador remoto.
     */
    private void forwardToPeer(WebSocketSession sender, JsonNode json, boolean fromClient) throws IOException {
        UUID remoteSessionId = parseUuid(json.path("remoteSessionId").asText());
        if (remoteSessionId == null) {
            sendError(sender, "Invalid or missing remoteSessionId");
            return;
        }
        WebSocketSession peer = fromClient
                ? fileRegistry.getAgentFileSession(remoteSessionId)
                : fileRegistry.getClientFileSession(remoteSessionId);
        if (peer == null || !peer.isOpen()) {
            return;
        }
        java.util.HashMap<String, Object> data = new java.util.HashMap<>();
        data.put("type", json.path("type").asText());
        data.put("remoteSessionId", remoteSessionId.toString());
        data.put("transferId", json.path("transferId").asText(""));
        if (json.hasNonNull("fileName")) {
            data.put("fileName", json.path("fileName").asText());
        }
        if (json.hasNonNull("reason")) {
            data.put("reason", json.path("reason").asText());
        }
        sendJson(peer, data);
    }

    public void handleDisconnect(WebSocketSession session) {
        partialBinaryBuffers.remove(session.getId());
        for (ActiveFileTransfer interrupted : fileRegistry.removeAllForSession(session)) {
            auditService.updateStatus(interrupted.transferId, FileTransferStatus.FAILED, null);
        }
    }

    private WebSocketSession getInitiatorSession(ActiveFileTransfer t) {
        return t.direction == FileTransferDirection.CLIENT_TO_AGENT
                ? fileRegistry.getClientFileSession(t.remoteSessionId)
                : fileRegistry.getAgentFileSession(t.remoteSessionId);
    }

    private WebSocketSession getReceiverSession(ActiveFileTransfer t) {
        return t.direction == FileTransferDirection.CLIENT_TO_AGENT
                ? fileRegistry.getAgentFileSession(t.remoteSessionId)
                : fileRegistry.getClientFileSession(t.remoteSessionId);
    }

    private WebSocketSession getPeerSession(ActiveFileTransfer t, WebSocketSession sender) {
        WebSocketSession client = fileRegistry.getClientFileSession(t.remoteSessionId);
        WebSocketSession agent = fileRegistry.getAgentFileSession(t.remoteSessionId);
        return (client != null && client.getId().equals(sender.getId())) ? agent : client;
    }

    private UUID parseUuid(String raw) {
        try {
            return raw != null && !raw.isBlank() ? UUID.fromString(raw) : null;
        } catch (IllegalArgumentException e) {
            return null;
        }
    }

    private void sendError(WebSocketSession session, String msg) throws IOException {
        if (session.isOpen()) {
            sendJson(session, Map.of("type", "ERROR", "message", msg));
        }
    }

    private void sendJson(WebSocketSession session, Map<String, Object> data) throws IOException {
        SessionSends.send(session, new TextMessage(objectMapper.writeValueAsString(data)));
    }
}