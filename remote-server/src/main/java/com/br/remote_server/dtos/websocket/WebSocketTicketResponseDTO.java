package com.br.remote_server.dtos.websocket;

public record WebSocketTicketResponseDTO(
    String ticket,
    int expiresInSeconds
) {
}
