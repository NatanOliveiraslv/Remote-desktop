package com.br.remote_server.websocket.handler;

import java.io.IOException;
import java.util.HashMap;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.ScheduledFuture;
import java.util.concurrent.TimeUnit;

import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.security.core.Authentication;
import org.springframework.stereotype.Component;
import org.springframework.web.socket.CloseStatus;
import org.springframework.web.socket.TextMessage;
import org.springframework.web.socket.WebSocketSession;
import org.springframework.web.socket.handler.TextWebSocketHandler;

import com.br.remote_server.websocket.SessionSends;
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
            "SET_ZOOM",
            // Client reconectou/retomou após reload: pede tela completa
            "REQUEST_KEYFRAME");

    // Período de graça: se o WebSocket do client cair com a sessão já
    // aceita (ex.: navegador do celular suspenso com o seletor de
    // arquivos aberto), a sessão fica viva aguardando o RECONNECT em
    // vez de encerrar na hora. Sem reconexão, encerra como antes.
    private static final long RECONNECT_GRACE_SECONDS = 90;
    private final ScheduledExecutorService graceScheduler = Executors.newSingleThreadScheduledExecutor(r -> {
        Thread t = new Thread(r, "client-reconnect-grace");
        t.setDaemon(true);
        return t;
    });
    private final Map<UUID, ScheduledFuture<?>> graceTasks = new ConcurrentHashMap<>();

    // Limites de tamanho de payload para prevenir abusos
    private static final int MAX_CONTROL_PAYLOAD_SIZE = 1024; // 1 KB para mouse/teclado
    private static final int MAX_TEXT_PAYLOAD_SIZE = 8192; // 8 KB para TYPE_TEXT
    // Sinalização WebRTC (#23): SDP/candidatos ICE passam de 8 KB.
    // Teto abaixo do buffer de texto do container (64 KB).
    private static final int MAX_SIGNAL_PAYLOAD_SIZE = 60 * 1024;

    @Override
    public void afterConnectionEstablished(WebSocketSession session) {

        System.out.println("[sessão] socket do client estabelecido: " + session.getId()
                + " usuário=" + (getUser(session) != null ? getUser(session).getEmail() : "?"));

    }

    @Override
    protected void handleTextMessage(WebSocketSession session, TextMessage message) throws IOException {

        try {

            // 1. Validação rápida de tamanho total do payload
            int payloadLength = message.getPayloadLength();
            if (payloadLength > MAX_SIGNAL_PAYLOAD_SIZE) {
                sendJson(session, Map.of("type", "ERROR", "message", "Payload size exceeds limit"));
                return;
            }

            JsonNode json = objectMapper.readTree(message.getPayload());
            String type = json.path("type").asText();
            if (!type.equals("WEBRTC_SIGNAL") && payloadLength > MAX_TEXT_PAYLOAD_SIZE) {
                sendJson(session, Map.of("type", "ERROR", "message", "Payload size exceeds limit"));
                return;
            }
            if (type.equals("RECONNECT") || type.equals("CONNECT") || type.equals("DISCONNECT")) {
                System.out.println("[sessão] mensagem " + type + " recebida no socket " + session.getId());
            }

            // Validação do tipo de mensagem
            if (type.equals("PING")) {
                // Keepalive do client: responde sem encaminhar ao Agent.
                sendJson(session, Map.of("type", "PONG"));
            } else if (type.equals("RECONNECT")) {
                reconnectToSession(session, json.path("remoteSessionId").asText());
            } else if (type.equals("DISCONNECT")) {
                // Encerramento explícito pelo usuário: encerra na hora,
                // sem período de graça (que é só para queda inesperada).
                disconnectSession(session);
            } else if (type.equals("WEBRTC_SIGNAL")) {
                // Sinalização WebRTC (#23): o servidor só repassa
                // offer/ICE do client para o agent da MESMA sessão já
                // autorizada e ativa (forwardToAgent confere sessão,
                // remetente e estado). Sem sessão ativa, nada passa —
                // SDP/ICE de sessão não autorizada nunca é repassado.
                String kind = json.path("signal").path("kind").asText();
                if (!kind.equals("offer") && !kind.equals("ice")) {
                    sendJson(session, Map.of("type", "ERROR", "message", "Invalid WebRTC signal"));
                    return;
                }
                forwardToAgent(session, json);
            } else if (type.equals("CONNECT")) {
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

        SessionSends.send(agentSession, new TextMessage(objectMapper.writeValueAsString(json)));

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
            SessionSends.send(clientSession, new TextMessage("{\"type\":\"ERROR\",\"message\":\"Computer offline\"}"));
            return;
        }

        ActiveRemoteSession remoteSession;

        try {
            remoteSession = remoteSessionRegistry.create(computerId, user.getId(), clientSession, agentSession);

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

    /**
     * Retoma uma sessão aceita cujo client caiu, dentro do período de
     * graça. Só o mesmo usuário dono da sessão pode retomar, e o Agent
     * precisa continuar conectado. Sem novo consentimento: a sessão
     * nunca foi encerrada do lado do Agent.
     */
    private void reconnectToSession(WebSocketSession clientSession, String remoteSessionIdValue)
            throws IOException {
        User user = getUser(clientSession);
        UUID remoteSessionId;
        try {
            remoteSessionId = UUID.fromString(remoteSessionIdValue);
        } catch (Exception e) {
            sendReconnectRefused(clientSession);
            return;
        }

        ActiveRemoteSession remoteSession = remoteSessionRegistry.get(remoteSessionId);
        if (user == null || remoteSession == null
                || !remoteSession.userId().equals(user.getId())
                || !remoteSessionRegistry.isActive(remoteSessionId)
                || !remoteSession.agentSession().isOpen()) {
            System.out.println("[sessão] RECONNECT recusado: sessão=" + remoteSessionId
                    + " existe=" + (remoteSession != null)
                    + " ativa=" + remoteSessionRegistry.isActive(remoteSessionId)
                    + " agentAberto=" + (remoteSession != null && remoteSession.agentSession().isOpen()));
            sendReconnectRefused(clientSession);
            return;
        }

        ScheduledFuture<?> grace = graceTasks.remove(remoteSessionId);
        if (grace != null) {
            grace.cancel(false);
        }
        remoteSession.rebindClientSession(clientSession);

        Map<String, Object> response = new HashMap<>();
        response.put("type", "CONNECTION_ACCEPTED");
        response.put("remoteSessionId", remoteSession.id().toString());
        response.put("computerId", remoteSession.computerId().toString());
        if (remoteSession.screenWidth() > 0 && remoteSession.screenHeight() > 0) {
            response.put("screenWidth", remoteSession.screenWidth());
            response.put("screenHeight", remoteSession.screenHeight());
        }
        sendJson(clientSession, response);
        System.out.println("Client reconnected to remote session: " + remoteSessionId);
    }

    /**
     * Recusa definitiva do RECONNECT (sessão inexistente, de outro
     * usuário, inativa ou com Agent fechado — ex.: servidor reiniciou
     * e o registro em memória esvaziou). O {@code code} tipado é o
     * sinal para o client parar de repetir o RECONNECT, descartar a
     * sessão guardada e iniciar uma conexão nova; sem ele, o ERROR
     * genérico era tratado como transitório e o client ficava em
     * loop de "Reconectando...". A {@code message} antiga é mantida
     * para clients que ainda não conhecem o código.
     */
    private void sendReconnectRefused(WebSocketSession clientSession) throws IOException {
        sendJson(clientSession, Map.of(
                "type", "ERROR",
                "code", "RECONNECT_REFUSED",
                "message", "Invalid or inactive remote session"));
    }

    private void sendJson(WebSocketSession session, Map<String, Object> data) throws IOException {

        SessionSends.send(session, new TextMessage(objectMapper.writeValueAsString(data)));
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

    /**
     * Encerra a sessão agora: persiste o fim, avisa o Agent e remove do
     * registro. Usado no DISCONNECT explícito, no fechamento sem graça
     * (sessão ainda pendente) e quando o período de graça expira.
     */
    private void endSessionNow(ActiveRemoteSession remoteSession) {
        ScheduledFuture<?> grace = graceTasks.remove(remoteSession.id());
        if (grace != null) {
            grace.cancel(false);
        }
        try {
            remoteSessionService.endSession(remoteSession.id(), SessionEndReason.USER_DISCONNECTED);
        } catch (Exception e) {
            System.err.println("Error persisting session end in database: " + e.getMessage());
        }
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
        remoteSessionRegistry.remove(remoteSession.id());
    }

    private void disconnectSession(WebSocketSession clientSession) {
        ActiveRemoteSession remoteSession = remoteSessionRegistry.getByClientSession(clientSession);
        if (remoteSession != null) {
            endSessionNow(remoteSession);
            System.out.println("Client explicitly disconnected, session closed: " + remoteSession.id());
        }
    }

    @Override
    public void afterConnectionClosed(WebSocketSession session, CloseStatus status) {

        boolean holdingForReconnect = false;
        try {
            // 1. Busca a sessão do cliente (mesmo se ainda estava pendente de aceite)
            ActiveRemoteSession remoteSession = remoteSessionRegistry.getByClientSession(session);

            if (remoteSession != null && remoteSessionRegistry.isActive(remoteSession.id())) {
                // Sessão já aceita e queda sem DISCONNECT explícito:
                // segura pelo período de graça aguardando RECONNECT do
                // mesmo usuário. A sessão precisa continuar no registro
                // (senão o RECONNECT não a encontra), então o finally
                // abaixo não pode removê-la neste caminho.
                holdingForReconnect = true;
                UUID remoteSessionId = remoteSession.id();
                ScheduledFuture<?> task = graceScheduler.schedule(() -> {
                    graceTasks.remove(remoteSessionId);
                    ActiveRemoteSession current = remoteSessionRegistry.get(remoteSessionId);
                    if (current == null || current.clientSession().isOpen()) {
                        return; // reconectou (ou já foi removida)
                    }
                    endSessionNow(current);
                    System.out.println("Reconnect grace expired, session closed: " + remoteSessionId);
                }, RECONNECT_GRACE_SECONDS, TimeUnit.SECONDS);
                graceTasks.put(remoteSessionId, task);
                System.out.println("Client disconnected, holding session for reconnect: " + remoteSessionId);
                return;
            }

            if (remoteSession != null) {
                endSessionNow(remoteSession);
            }
        } catch (Exception e) {
            System.err.println("Error during client connection cleanup: " + e.getMessage());
        } finally {
            // Limpa a memória, exceto quando a sessão está sendo segurada
            // para reconexão dentro do período de graça.
            if (!holdingForReconnect) {
                remoteSessionRegistry.removeByClientSession(session);
            }
            System.out.println("WebSocket connection closed: " + session.getId() + " with status: " + status);
        }
    }

}
