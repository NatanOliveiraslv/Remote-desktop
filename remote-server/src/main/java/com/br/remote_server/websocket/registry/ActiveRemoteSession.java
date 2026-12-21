package com.br.remote_server.websocket.registry;

import java.util.UUID;

import org.springframework.web.socket.WebSocketSession;

/**
 * Sessão remota ativa. A sessão do client é substituível: se o
 * WebSocket do client cair (ex.: navegador do celular suspenso com o
 * seletor de arquivos aberto), o client pode reconectar dentro do
 * período de graça e retomar a mesma sessão sem novo consentimento.
 */
public final class ActiveRemoteSession {

    private final UUID id;
    private final UUID computerId;
    private final UUID userId;
    private final WebSocketSession agentSession;
    private volatile WebSocketSession clientSession;
    private volatile int screenWidth;
    private volatile int screenHeight;

    public ActiveRemoteSession(UUID id, UUID computerId, UUID userId,
            WebSocketSession clientSession, WebSocketSession agentSession) {
        this.id = id;
        this.computerId = computerId;
        this.userId = userId;
        this.clientSession = clientSession;
        this.agentSession = agentSession;
    }

    public UUID id() {
        return id;
    }

    public UUID computerId() {
        return computerId;
    }

    public UUID userId() {
        return userId;
    }

    public WebSocketSession clientSession() {
        return clientSession;
    }

    public WebSocketSession agentSession() {
        return agentSession;
    }

    public void rebindClientSession(WebSocketSession newClientSession) {
        this.clientSession = newClientSession;
    }

    public int screenWidth() {
        return screenWidth;
    }

    public int screenHeight() {
        return screenHeight;
    }

    public void setScreenSize(int screenWidth, int screenHeight) {
        this.screenWidth = screenWidth;
        this.screenHeight = screenHeight;
    }
}
