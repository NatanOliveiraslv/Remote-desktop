package com.br.remote_server.websocket.handler;

import com.br.remote_server.services.FileTransferRelayService;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.stereotype.Component;
import org.springframework.web.socket.*;
import org.springframework.web.socket.handler.AbstractWebSocketHandler;

@Component
public class AgentFileWebSocketHandler extends AbstractWebSocketHandler {

    @Autowired
    private FileTransferRelayService relayService;

    @Override
    protected void handleTextMessage(WebSocketSession session, TextMessage message) throws Exception {
        relayService.handleText(session, message, false);
    }

    @Override
    protected void handleBinaryMessage(WebSocketSession session, BinaryMessage message) throws Exception {
        relayService.handleBinary(session, message);
    }

    @Override
    public void afterConnectionClosed(WebSocketSession session, CloseStatus status) {
        relayService.handleDisconnect(session);
    }
}