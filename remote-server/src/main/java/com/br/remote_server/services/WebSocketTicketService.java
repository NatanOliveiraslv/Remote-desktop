package com.br.remote_server.services;

import java.time.Clock;
import java.time.Instant;
import java.util.Map;
import java.util.Optional;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;

import org.springframework.stereotype.Service;

import com.br.remote_server.models.User;

// Tickets de uso único para autenticar o WebSocket do client.
//
// O navegador não envia headers no handshake do WebSocket, então o access
// token ia na URL (?access_token=) e podia aparecer em logs de proxies e do
// servidor. No lugar dele, o client pede um ticket em POST /ws/ticket
// (autenticado com Bearer, como qualquer endpoint) e apresenta o ticket na
// URL do handshake. O ticket vale poucos segundos, só pode ser usado uma
// vez e está amarrado ao usuário que o pediu.
@Service
public class WebSocketTicketService {

    // Validade curta de propósito: só precisa cobrir o tempo entre pedir o
    // ticket e abrir o WebSocket.
    public static final int TICKET_TTL_SECONDS = 10;

    private final Clock clock;

    // ticketId -> ticket. O consumo é um remove() atômico: quem tirar o
    // ticket do mapa primeiro fica com ele; a segunda tentativa não acha nada.
    private final Map<String, Ticket> tickets = new ConcurrentHashMap<>();

    public WebSocketTicketService() {
        this(Clock.systemUTC());
    }

    // Construtor com Clock existe para os testes controlarem o tempo
    // (ticket expirado) sem Thread.sleep.
    public WebSocketTicketService(Clock clock) {
        this.clock = clock;
    }

    public String issue(User user) {
        purgeExpired();
        String ticketId = UUID.randomUUID().toString();
        tickets.put(ticketId, new Ticket(user.getEmail(), Instant.now(clock).plusSeconds(TICKET_TTL_SECONDS)));
        return ticketId;
    }

    // Consome o ticket: devolve o e-mail do usuário dono, ou vazio se o
    // ticket não existir, já tiver sido usado ou estiver expirado.
    public Optional<String> consume(String ticketId) {
        if (ticketId == null || ticketId.isBlank()) {
            return Optional.empty();
        }
        Ticket ticket = tickets.remove(ticketId);
        if (ticket == null || ticket.expiresAt().isBefore(Instant.now(clock))) {
            return Optional.empty();
        }
        return Optional.of(ticket.userEmail());
    }

    // Limpeza preguiçosa dos expirados para o mapa não crescer para sempre.
    private void purgeExpired() {
        Instant now = Instant.now(clock);
        tickets.entrySet().removeIf(entry -> entry.getValue().expiresAt().isBefore(now));
    }

    private record Ticket(String userEmail, Instant expiresAt) {
    }
}
