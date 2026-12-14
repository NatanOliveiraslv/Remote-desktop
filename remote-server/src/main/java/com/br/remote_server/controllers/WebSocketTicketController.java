package com.br.remote_server.controllers;

import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.http.ResponseEntity;
import org.springframework.security.core.Authentication;
import org.springframework.security.core.annotation.AuthenticationPrincipal;
import org.springframework.security.core.context.SecurityContextHolder;
import org.springframework.web.bind.annotation.PostMapping;
import org.springframework.web.bind.annotation.RequestMapping;
import org.springframework.web.bind.annotation.RestController;

import com.br.remote_server.dtos.websocket.WebSocketTicketResponseDTO;
import com.br.remote_server.models.User;
import com.br.remote_server.services.WebSocketTicketService;

// Emite o ticket de uso único que autentica o WebSocket do client.
//
// O endpoint é protegido pelo SecurityFilter como qualquer outro: /ws/ticket
// NÃO está em SecurityConfigurations.ENDPOINTS_PERMIT_ALL, então a
// requisição precisa do Bearer token normal. O usuário autenticado aqui é o
// dono do ticket — é ele quem o handshake vai autenticar depois.
@RestController
@RequestMapping("/ws")
public class WebSocketTicketController {

    @Autowired
    private WebSocketTicketService ticketService;

    @PostMapping("/ticket")
    public ResponseEntity<WebSocketTicketResponseDTO> issueTicket(@AuthenticationPrincipal User user) {
        String ticket = ticketService.issue(user);
        return ResponseEntity.ok(new WebSocketTicketResponseDTO(ticket, WebSocketTicketService.TICKET_TTL_SECONDS));
    }
}
