package com.br.remote_server.services;

import com.br.remote_server.models.User;
import org.junit.jupiter.api.Test;

import java.time.Clock;
import java.time.Duration;
import java.time.Instant;
import java.time.ZoneId;
import java.time.ZoneOffset;
import java.util.Optional;

import static org.junit.jupiter.api.Assertions.*;

class WebSocketTicketServiceTest {

    private static final Instant NOW = Instant.parse("2026-12-08T12:00:00Z");

    private User user(String email) {
        return User.builder().email(email).firstName("Teste").build();
    }

    @Test
    void issuedTicketCanBeConsumedOnce() {
        WebSocketTicketService service = new WebSocketTicketService(Clock.fixed(NOW, ZoneOffset.UTC));

        String ticket = service.issue(user("a@exemplo.com"));

        assertEquals(Optional.of("a@exemplo.com"), service.consume(ticket));
    }

    @Test
    void reusedTicketIsRejected() {
        WebSocketTicketService service = new WebSocketTicketService(Clock.fixed(NOW, ZoneOffset.UTC));

        String ticket = service.issue(user("a@exemplo.com"));

        assertTrue(service.consume(ticket).isPresent());
        // Segunda tentativa com o mesmo ticket: já foi consumido.
        assertTrue(service.consume(ticket).isEmpty());
    }

    @Test
    void expiredTicketIsRejected() {
        MutableClock clock = new MutableClock(NOW);
        WebSocketTicketService service = new WebSocketTicketService(clock);

        String ticket = service.issue(user("a@exemplo.com"));

        clock.advance(Duration.ofSeconds(WebSocketTicketService.TICKET_TTL_SECONDS + 1));

        assertTrue(service.consume(ticket).isEmpty());
    }

    @Test
    void unknownTicketIsRejected() {
        WebSocketTicketService service = new WebSocketTicketService(Clock.fixed(NOW, ZoneOffset.UTC));

        assertTrue(service.consume("ticket-inexistente").isEmpty());
        assertTrue(service.consume(null).isEmpty());
        assertTrue(service.consume("  ").isEmpty());
    }

    @Test
    void ticketIsBoundToTheUserWhoRequestedIt() {
        WebSocketTicketService service = new WebSocketTicketService(Clock.fixed(NOW, ZoneOffset.UTC));

        String ticketA = service.issue(user("a@exemplo.com"));
        String ticketB = service.issue(user("b@exemplo.com"));

        // Cada ticket devolve o dono dele, não quem está fazendo a requisição.
        assertEquals(Optional.of("a@exemplo.com"), service.consume(ticketA));
        assertEquals(Optional.of("b@exemplo.com"), service.consume(ticketB));
    }

    // Relógio controlável para o teste de expiração não depender de sleep.
    private static final class MutableClock extends Clock {
        private Instant instant;

        MutableClock(Instant instant) {
            this.instant = instant;
        }

        void advance(Duration duration) {
            instant = instant.plus(duration);
        }

        @Override
        public ZoneId getZone() {
            return ZoneOffset.UTC;
        }

        @Override
        public Clock withZone(ZoneId zone) {
            return this;
        }

        @Override
        public Instant instant() {
            return instant;
        }
    }
}
