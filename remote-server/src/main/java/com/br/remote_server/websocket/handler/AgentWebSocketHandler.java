package com.br.remote_server.websocket.handler;

import java.io.IOException;
import java.util.Map;
import java.util.UUID;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.stereotype.Component;
import org.springframework.web.socket.BinaryMessage;
import org.springframework.web.socket.CloseStatus;
import org.springframework.web.socket.TextMessage;
import org.springframework.web.socket.WebSocketSession;
import org.springframework.web.socket.handler.TextWebSocketHandler;
import com.br.remote_server.websocket.SessionSends;
import com.br.remote_server.websocket.registry.ComputerConnectionRegistry;
import com.br.remote_server.dtos.websocket.AgentRegisterMessage;
import com.br.remote_server.enums.SessionEndReason;
import com.br.remote_server.websocket.registry.RemoteSessionRegistry;
import com.br.remote_server.websocket.registry.ActiveRemoteSession;
import com.br.remote_server.services.ComputerService;
import com.br.remote_server.services.RemoteSessionService;

import tools.jackson.databind.JsonNode;
import tools.jackson.databind.ObjectMapper;

@Component
public class AgentWebSocketHandler extends TextWebSocketHandler {

    @Autowired
    private ComputerConnectionRegistry connectionRegistry;
    @Autowired
    private ObjectMapper objectMapper;
    @Autowired
    private RemoteSessionRegistry remoteSessionRegistry;
    @Autowired
    private ComputerService computerService;
    @Autowired
    private RemoteSessionService remoteSessionService;

    @Override
    public void afterConnectionEstablished(WebSocketSession session) {
        // computerId já foi validado e colocado pelo interceptor
        UUID computerId = (UUID) session.getAttributes().get("computerId");
        connectionRegistry.register(computerId, session);
        computerService.updateLastSeenAt(computerId);
        System.out.println("Agent connected and registered: " + computerId);

    }

    @Override
    protected void handleTextMessage(WebSocketSession session, TextMessage message) throws IOException {

        try {
            JsonNode json = objectMapper.readTree(message.getPayload());

            String type = json.path("type").asText();

            switch (type) {

                case "CONNECTION_ACCEPTED" -> {

                    AgentRegisterMessage agentMessage = objectMapper.treeToValue(json, AgentRegisterMessage.class);

                    if (agentMessage.remoteSessionId() == null) {
                        System.err.println("Missing remoteSessionId in Agent response");
                        return;
                    }

                    UUID remoteSessionId = agentMessage.remoteSessionId();

                    ActiveRemoteSession remoteSession = remoteSessionRegistry.get(remoteSessionId);

                    if (remoteSession == null) {
                        System.err.println("Remote session not found: " + remoteSessionId);
                        return;
                    }

                    // Confirma que a resposta veio do Agent esperado.
                    if (!remoteSession.agentSession().getId().equals(session.getId())) {
                        System.err.println("Agent session mismatch for remote session: " + remoteSessionId);
                        return;
                    }

                    WebSocketSession clientSession = remoteSession.clientSession();

                    if (!clientSession.isOpen()) {
                        remoteSessionRegistry.remove(remoteSessionId);
                        return;
                    }

                    boolean activated = remoteSessionRegistry.activate(remoteSessionId);

                    if (!activated) {
                        System.err.println("Could not activate remote session: " + remoteSessionId);
                        return;
                    }

                    remoteSessionService.markAsAccepted(remoteSessionId);

                    int screenWidth = json.path("screenWidth").asInt(0);
                    int screenHeight = json.path("screenHeight").asInt(0);
                    remoteSession.setScreenSize(screenWidth, screenHeight);

                    if (screenWidth <= 0 || screenHeight <= 0) {
                        System.out.println("Invalid remote screen dimensions");
                        return;
                    }

                    Map<String, Object> response = Map.of(
                            "type", "CONNECTION_ACCEPTED",
                            "remoteSessionId", remoteSession.id().toString(),
                            "computerId", remoteSession.computerId().toString(),
                            "screenWidth", screenWidth,
                            "screenHeight", screenHeight);

                    SessionSends.send(clientSession, new TextMessage(objectMapper.writeValueAsString(response)));

                    System.out.println("Connection accepted and forwarded to Client: " + remoteSessionId);

                }

                case "CONNECTION_REJECTED" -> {

                    AgentRegisterMessage agentMessage = objectMapper.treeToValue(json, AgentRegisterMessage.class);

                    if (agentMessage.remoteSessionId() != null) {

                        ActiveRemoteSession remoteSession = remoteSessionRegistry.get(agentMessage.remoteSessionId());

                        if (remoteSession != null) {
                            remoteSessionService.markAsRejected(agentMessage.remoteSessionId());

                            // Avisa o cliente que foi recusado. O code
                            // tipado (ex.: PIN_INCORRECT) atravessa para
                            // o client mostrar o erro certo e parar, sem
                            // tentar reconectar uma sessão que nunca foi
                            // aceita. Agent antigo sem code: o reason
                            // "PIN incorreto" vira o código aqui.
                            if (remoteSession.clientSession().isOpen()) {
                                String reason = json.path("reason")
                                        .asText("The agent rejected the connection.");
                                String code = json.path("code").asText(null);
                                if (code == null && reason.equals("PIN incorreto")) {
                                    code = "PIN_INCORRECT";
                                }
                                var error = new java.util.HashMap<String, Object>();
                                error.put("type", "ERROR");
                                error.put("message", reason);
                                if (code != null) {
                                    error.put("code", code);
                                }
                                SessionSends.send(remoteSession.clientSession(), new TextMessage(
                                        objectMapper.writeValueAsString(error)));
                            }
                            remoteSessionRegistry.remove(agentMessage.remoteSessionId());
                        }
                    }
                }

                case "REMOTE_SESSION_CLOSED" -> {
                    AgentRegisterMessage agentMessage = objectMapper.treeToValue(json, AgentRegisterMessage.class);
                    if (agentMessage.remoteSessionId() == null) {
                        return;
                    }

                    ActiveRemoteSession remoteSession = remoteSessionRegistry.get(agentMessage.remoteSessionId());

                    if (remoteSession == null
                            || !remoteSession.agentSession().getId().equals(session.getId())) {
                        return;
                    }

                    String reasonStr = json.path("reason").asText("USER_DISCONNECTED");
                    SessionEndReason endReason = switch (reasonStr.toUpperCase()) {
                        case "INACTIVITY" -> SessionEndReason.INACTIVITY;
                        case "ERROR" -> SessionEndReason.ERROR;
                        default -> SessionEndReason.USER_DISCONNECTED;
                    };

                    remoteSessionService.endSession(agentMessage.remoteSessionId(), endReason);

                    if (remoteSession.clientSession().isOpen()) {
                        String clientMessage = endReason == SessionEndReason.INACTIVITY
                                ? "Session closed due to inactivity"
                                : "Session ended by remote host";
                        SessionSends.send(remoteSession.clientSession(), new TextMessage(
                                objectMapper.writeValueAsString(Map.of(
                                        "type", "ERROR",
                                        "message", clientMessage))));
                    }

                    remoteSessionRegistry.remove(agentMessage.remoteSessionId());
                }

                case "AGENT_STATUS" -> {
                    UUID computerId = (UUID) session.getAttributes().get("computerId");
                    if (computerId != null) {
                        boolean unattendedEnabled = json.path("unattendedEnabled").asBoolean(false);
                        computerService.updateUnattendedStatus(computerId, unattendedEnabled);
                    }
                }

                case "WEBRTC_SIGNAL" -> {
                    // Sinalização WebRTC (#23): só answer/ICE do agent
                    // para o client da mesma sessão ativa
                    // (forwardToClient confere remetente e estado).
                    String kind = json.path("signal").path("kind").asText();
                    if (kind.equals("answer") || kind.equals("ice")) {
                        forwardToClient(session, message, json);
                    }
                }

                default -> {
                    forwardToClient(session, message, json);
                }
            }

        } catch (Exception e) {
            System.err.println("Error processing message: " + e.getMessage());
            e.printStackTrace();
        }
    }

    private void forwardToClient(WebSocketSession agentSession, TextMessage message, JsonNode json) throws IOException {

        String sessionIdValue = json.path("remoteSessionId").asText();

        if (sessionIdValue.isBlank()) {
            System.out.println("Message without remoteSessionId: " + message.getPayload());
            return;
        }

        UUID remoteSessionId = UUID.fromString(sessionIdValue);

        ActiveRemoteSession remoteSession = remoteSessionRegistry.get(remoteSessionId);

        if (remoteSession == null
                || !remoteSession.agentSession().getId().equals(agentSession.getId())
                || !remoteSessionRegistry.isActive(remoteSessionId)) {

            System.out.println("Invalid or inactive remote session: " + remoteSessionId);
            return;
        }

        WebSocketSession clientSession = remoteSession.clientSession();

        if (clientSession.isOpen()) {
            SessionSends.send(clientSession, new TextMessage(message.getPayload()));
            return;
        }
    }

    private void sendJson(WebSocketSession session, Map<String, Object> data) throws IOException {
        SessionSends.send(session, new TextMessage(objectMapper.writeValueAsString(data)));
    }

    @Override
    public void afterConnectionClosed(WebSocketSession session, CloseStatus status) {
        try {
            // Finaliza sessão remota caso existisse uma em andamento
            ActiveRemoteSession activeSession = remoteSessionRegistry.getActiveByAgentSession(session);
            if (activeSession != null) {
                remoteSessionService.endSession(activeSession.id(), SessionEndReason.AGENT_DISCONNECTED);
                // Notifica o Client que o Agent caiu
                try {
                    if (activeSession.clientSession().isOpen()) {
                        sendJson(activeSession.clientSession(), Map.of(
                                "type", "ERROR",
                                "message", "Agent unexpectedly disconnected"));
                    }
                } catch (IOException e) {
                    System.err.println("Error notifying client about agent disconnect: " + e.getMessage());
                }
            }
        } catch (Exception e) {
            System.err.println("Error while handling remote session cleanup: " + e.getMessage());
        } finally {
            // 2. Garante que os registros SEMPRE serão limpos, mesmo se ocorrer algum erro
            // acima
            Object value = session.getAttributes().get("computerId");
            if (value instanceof UUID computerId) {
                connectionRegistry.remove(computerId, session);
            }
            remoteSessionRegistry.removeByAgentSession(session);
            System.out.println("Agent disconnected: " + session.getId());
        }
    }

    @Override
    protected void handleBinaryMessage(
            WebSocketSession agentSession,
            BinaryMessage message) {

        ActiveRemoteSession remoteSession = remoteSessionRegistry.getActiveByAgentSession(agentSession);

        if (remoteSession == null) {
            System.out.println("Ignoring screen frame: no active session for this Agent.");
            return;
        }

        WebSocketSession clientSession = remoteSession.clientSession();
        if (clientSession == null || !clientSession.isOpen()) {
            System.out.println("Ignoring screen frame: Client is disconnected.");
            return;
        }

        // Reuse a read-only view of the incoming JPEG payload.
        try {
            SessionSends.send(clientSession, 
                    new BinaryMessage(message.getPayload().asReadOnlyBuffer()));
        } catch (IOException e) {
            System.err.println("Error forwarding screen frame to Client: " + e.getMessage());
            e.printStackTrace();
        }
    }

}
