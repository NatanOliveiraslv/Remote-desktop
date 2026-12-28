package com.br.remote_server.websocket.handler;

import com.br.remote_server.enums.SessionEndReason;
import com.br.remote_server.services.RemoteSessionService;
import com.br.remote_server.websocket.registry.ActiveRemoteSession;
import com.br.remote_server.websocket.registry.RemoteSessionRegistry;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.Spy;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.web.socket.CloseStatus;
import org.springframework.web.socket.TextMessage;
import org.springframework.web.socket.WebSocketSession;
import tools.jackson.databind.ObjectMapper;

import java.util.UUID;

import static org.junit.jupiter.api.Assertions.*;
import static org.mockito.Mockito.*;

@ExtendWith(MockitoExtension.class)
class ClientWebSocketHandlerReconnectTest {

    @Spy
    private RemoteSessionRegistry remoteSessionRegistry = new RemoteSessionRegistry();
    @Mock
    private RemoteSessionService remoteSessionService;
    @Spy
    private ObjectMapper objectMapper = new ObjectMapper();

    @InjectMocks
    private ClientWebSocketHandler handler;

    private WebSocketSession clientSession;
    private WebSocketSession agentSession;
    private ActiveRemoteSession remoteSession;

    @BeforeEach
    void setUp() {
        clientSession = mock(WebSocketSession.class);
        agentSession = mock(WebSocketSession.class);
        lenient().when(clientSession.getId()).thenReturn("client-ws-1");
        lenient().when(agentSession.getId()).thenReturn("agent-ws-1");
        lenient().when(agentSession.isOpen()).thenReturn(true);

        remoteSession = remoteSessionRegistry.create(
                UUID.randomUUID(), UUID.randomUUID(), clientSession, agentSession);
        remoteSessionRegistry.activate(remoteSession.id());
    }

    @Test
    void unexpectedCloseKeepsSessionRegisteredForReconnect() {
        // Queda sem DISCONNECT (ex.: celular suspendeu a página): a
        // sessão tem que continuar no registro para o RECONNECT achá-la,
        // e o Agent não pode ser avisado de encerramento ainda.
        handler.afterConnectionClosed(clientSession, CloseStatus.SESSION_NOT_RELIABLE);

        assertNotNull(remoteSessionRegistry.get(remoteSession.id()));
        assertTrue(remoteSessionRegistry.isActive(remoteSession.id()));
        verifyNoInteractions(remoteSessionService);
    }

    @Test
    void reconnectOfUnknownSessionIsRefusedWithTypedCode() throws Exception {
        // Sessão que o servidor não conhece (ex.: reiniciou e o
        // registro em memória esvaziou): a recusa precisa do code
        // tipado para o client descartar a sessão guardada e abrir
        // conexão nova, em vez de repetir o RECONNECT em loop.
        handler.handleTextMessage(clientSession,
                new TextMessage("{\"type\":\"RECONNECT\",\"remoteSessionId\":\""
                        + UUID.randomUUID() + "\"}"));

        verify(clientSession).sendMessage(argThat(message ->
                message instanceof TextMessage text
                        && text.getPayload().contains("\"code\":\"RECONNECT_REFUSED\"")
                        && text.getPayload().contains("Invalid or inactive remote session")));
    }

    @Test
    void explicitDisconnectEndsSessionImmediatelyAndNotifiesAgent() throws Exception {
        handler.handleTextMessage(clientSession,
                new TextMessage("{\"type\":\"DISCONNECT\",\"remoteSessionId\":\""
                        + remoteSession.id() + "\"}"));

        assertNull(remoteSessionRegistry.get(remoteSession.id()));
        verify(remoteSessionService).endSession(remoteSession.id(), SessionEndReason.USER_DISCONNECTED);
        verify(agentSession).sendMessage(argThat(message ->
                message instanceof TextMessage text
                        && text.getPayload().contains("REMOTE_CONNECTION_CLOSED")));
    }
}
