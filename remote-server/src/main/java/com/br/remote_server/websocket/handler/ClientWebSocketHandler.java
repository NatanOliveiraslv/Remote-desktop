package com.br.remote_server.websocket.handler;

import java.io.IOException;
import java.util.Map;
import java.util.Set;
import java.util.UUID;

import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.security.core.Authentication;
import org.springframework.stereotype.Component;
import org.springframework.web.socket.CloseStatus;
import org.springframework.web.socket.TextMessage;
import org.springframework.web.socket.WebSocketSession;
import org.springframework.web.socket.handler.TextWebSocketHandler;

import com.br.remote_server.websocket.registry.ActiveRemoteSession;
import com.br.remote_server.websocket.registry.ComputerConnectionRegistry;
import com.br.remote_server.websocket.registry.RemoteSessionRegistry;
import com.br.remote_server.dtos.websocket.ConnectComputerMessage;
import com.br.remote_server.enums.SessionEndReason;
import com.br.remote_server.models.Computer;
import com.br.remote_server.models.User;
import com.br.remote_server.repositorys.ComputerRepository;
import com.br.remote_server.services.ComputerService;
import com.br.remote_server.services.RemoteSessionService;

import tools.jackson.databind.JsonNode;
import tools.jackson.databind.ObjectMapper;

@Component
public class ClientWebSocketHandler extends TextWebSocketHandler {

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
    @Autowired
    private ComputerRepository computerRepository;

    // Tipos de mensagens de controle suportadas
    private static final Set<String> ALLOWED_CONTROL_TYPES = Set.of(
            // Mouse
            "MOUSE_MOVE",
            "MOUSE_BUTTON_DOWN",
            "MOUSE_BUTTON_UP",
            "MOUSE_WHEEL",
            // Teclado
            "KEY_DOWN",
            "KEY_UP",
            "RELEASE_ALL_KEYS",
            // Texto direto (acentos / clipboard)
            "TYPE_TEXT",
            // Comandos de controle do Agent
            "SET_QUALITY",
            "SET_ZOOM");

    // Limites de tamanho de payload para prevenir abusos
    private static final int MAX_CONTROL_PAYLOAD_SIZE = 1024; // 1 KB para mouse/teclado
    private static final int MAX_TEXT_PAYLOAD_SIZE = 8192; // 8 KB para TYPE_TEXT

    @Override
    public void afterConnectionEstablished(WebSocketSession session) {

        System.out.println("WebSocket connection established: " + session.getId());

    }

    @Override
    protected void handleTextMessage(WebSocketSession session, TextMessage message) throws IOException {

        try {

            // 1. Validação rápida de tamanho total do payload
            int payloadLength = message.getPayloadLength();
            if (payloadLength > MAX_TEXT_PAYLOAD_SIZE) {
                sendJson(session, Map.of("type", "ERROR", "message", "Payload size exceeds limit"));
                return;
            }

            JsonNode json = objectMapper.readTree(message.getPayload());
            String type = json.path("type").asText();

            // Validação do tipo de mensagem
            if (type.equals("CONNECT")) {
                ConnectComputerMessage connectMessage = objectMapper.readValue(message.getPayload(),
                        ConnectComputerMessage.class);
                String pin = json.path("pin").asText(null);
                connectToComputer(session, connectMessage.computerId(), pin);
            } else {
                // Valida se o tipo é um comando de controle conhecido (mouse ou teclado)
                if (!ALLOWED_CONTROL_TYPES.contains(type)) {
                    sendJson(session, Map.of("type", "ERROR", "message", "Unsupported message type: " + type));
                    return;
                }

                 // 2. Validações específicas para KEY_DOWN e KEY_UP
                if (type.equals("KEY_DOWN") || type.equals("KEY_UP")) {
                    if (payloadLength > MAX_CONTROL_PAYLOAD_SIZE) {
                        sendJson(session, Map.of("type", "ERROR", "message", "Key event payload too large"));
                        return;
                    }
                    String code = json.path("code").asText();
                    String key = json.path("key").asText();
                    // Validação de sanidade dos campos de tecla
                    if (code.isBlank() || code.length() > 50 || key.length() > 50) {
                        sendJson(session, Map.of("type", "ERROR", "message", "Invalid key event attributes"));
                        return;
                    }
                }

                // 3. Validação específica para TYPE_TEXT
                if (type.equals("TYPE_TEXT")) {
                    String text = json.path("text").asText();
                    if (text.length() > 2000) {
                        sendJson(session, Map.of("type", "ERROR", "message", "Text exceeds maximum character limit"));
                        return;
                    }
                }

                // Encaminha a mensagem sanitizada ao Agent
                forwardToAgent(session, json);
            }

        } catch (Exception e) {
            System.err.println("Error processing Client message: " + e.getMessage());
            e.printStackTrace();
        }
    }

    // Encaminha a mensagem recebida do Client para o Agent correspondente, se a
    // sessão remota estiver ativa.
    private void forwardToAgent(WebSocketSession clientSession, JsonNode json) throws IOException {

        String sessionIdValue = json.path("remoteSessionId").asText();

        if (sessionIdValue.isBlank()) {
            sendJson(clientSession, Map.of(
                    "type", "ERROR",
                    "message", "Missing remoteSessionId"));
            return;
        }

        UUID remoteSessionId = UUID.fromString(sessionIdValue);

        ActiveRemoteSession remoteSession = remoteSessionRegistry.get(remoteSessionId);

        if (remoteSession == null
                || !remoteSession.clientSession().getId().equals(clientSession.getId())
                || !remoteSessionRegistry.isActive(remoteSessionId)) {

            sendJson(clientSession, Map.of(
                    "type", "ERROR",
                    "message", "Invalid or inactive remote session"));
            return;
        }

        WebSocketSession agentSession = remoteSession.agentSession();

        if (!agentSession.isOpen()) {
            sendJson(clientSession, Map.of(
                    "type", "ERROR",
                    "message", "Agent disconnected"));
            return;
        }

        agentSession.sendMessage(new TextMessage(objectMapper.writeValueAsString(json)));

    }

    private void connectToComputer(WebSocketSession clientSession, UUID computerId, String pin) throws IOException {

        User user = getUser(clientSession);

        // Mesma resposta para "não existe" e "não é seu": não revela quais computadores
        // existem.
        if (user == null || !computerService.canAccess(computerId, user.getId())) {
            sendJson(clientSession, Map.of("type", "ERROR", "message", "Access denied"));
            return;
        }

        WebSocketSession agentSession = connectionRegistry.get(computerId);

        if (agentSession == null || !agentSession.isOpen()) {
            clientSession.sendMessage(new TextMessage("{\"type\":\"ERROR\",\"message\":\"Computer offline\"}"));
            return;
        }

        ActiveRemoteSession remoteSession;

        try {
            remoteSession = remoteSessionRegistry.create(computerId, clientSession, agentSession);

            // Busca o objeto Computer
            Computer computer = computerRepository.findById(computerId).orElse(null);

            // Persiste o início da solicitação no banco
            remoteSessionService.startSessionRequest(
                    remoteSession.id(),
                    user,
                    computer,
                    extractClientIp(clientSession));

        } catch (IllegalStateException e) {
            sendJson(clientSession, Map.of(
                    "type", "ERROR",
                    "message", "Computer already has an active session"));
            return;
        }

        try {
            // Primeiro, avisa o Client que a solicitação está em andamento
            sendJson(clientSession, Map.of(
                    "type", "CONNECTING",
                    "remoteSessionId", remoteSession.id().toString()));

            // Depois, encaminha o pedido ao Agent.
            var requestPayload = new java.util.HashMap<String, Object>();
            requestPayload.put("type", "REMOTE_CONNECTION_REQUEST");
            requestPayload.put("remoteSessionId", remoteSession.id().toString());
            requestPayload.put("computerId", computerId.toString());
            requestPayload.put("requestedBy", user.getEmail());
            if (pin != null && !pin.isBlank()) {
                requestPayload.put("pin", pin);
            }
            sendJson(agentSession, requestPayload);
        } catch (IOException e) {
            // Se houver um erro ao enviar a mensagem para o Agent, remove a sessão remota e
            // notifica o Client.
            remoteSessionRegistry.remove(remoteSession.id());

            if (clientSession.isOpen()) {
                sendJson(clientSession, Map.of(
                        "type", "ERROR",
                        "message", "Failed to initiate remote session"));
            }

            throw e;
        }

    }

    private void sendJson(WebSocketSession session, Map<String, Object> data) throws IOException {

        session.sendMessage(new TextMessage(objectMapper.writeValueAsString(data)));
    }

    private User getUser(WebSocketSession session) {
        if (session.getPrincipal() instanceof Authentication authentication
                && authentication.getPrincipal() instanceof User user) {
            return user;
        }
        return null;
    }

    private String extractClientIp(WebSocketSession session) {
        if (session.getRemoteAddress() != null && session.getRemoteAddress().getAddress() != null) {
            return session.getRemoteAddress().getAddress().getHostAddress();
        }
        return "UNKNOWN";
    }

    @Override
    public void afterConnectionClosed(WebSocketSession session, CloseStatus status) {

        try {
            // 1. Busca a sessão do cliente (mesmo se ainda estava pendente de aceite)
            ActiveRemoteSession remoteSession = remoteSessionRegistry.getByClientSession(session);

            if (remoteSession != null) {
                // Finaliza no banco de dados
                try {
                    remoteSessionService.endSession(remoteSession.id(), SessionEndReason.USER_DISCONNECTED);
                } catch (Exception e) {
                    System.err.println("Error persisting session end in database: " + e.getMessage());
                }

                // 2. Só envia mensagem ao Agent se a conexão dele ainda estiver aberta
                WebSocketSession agentSession = remoteSession.agentSession();
                if (agentSession != null && agentSession.isOpen()) {
                    try {
                        sendJson(agentSession, Map.of(
                                "type", "REMOTE_CONNECTION_CLOSED",
                                "remoteSessionId", remoteSession.id().toString()));
                    } catch (IOException e) {
                        System.err.println("Failed to notify Agent about Client disconnect: " + e.getMessage());
                    }
                }
            }
        } catch (Exception e) {
            System.err.println("Error during client connection cleanup: " + e.getMessage());
        } finally {
            // 3. Garante que a memória SEMPRE seja limpa, mesmo se der erro acima
            remoteSessionRegistry.removeByClientSession(session);
            System.out.println("WebSocket connection closed: " + session.getId() + " with status: " + status);
        }
    }

}
