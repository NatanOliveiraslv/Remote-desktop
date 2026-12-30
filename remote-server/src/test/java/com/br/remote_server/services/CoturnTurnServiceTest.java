package com.br.remote_server.services;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.time.Instant;
import java.util.List;
import java.util.Map;

import org.junit.jupiter.api.Test;

class CoturnTurnServiceTest {

    @Test
    void turnCredentialIsBase64HmacSha1OfUsername() {
        // Vetor conferido fora do Java (formato REST do coturn:
        // credential = base64(HMAC-SHA1(segredo, username))).
        assertEquals("bV2dkoxir26LT4YDg3Cyrbvi1KQ=",
                CoturnTurnService.hmacSha1Base64("segredo", "1700000000:orbita"));
    }

    @Test
    void configuredTurnIssuesEphemeralCredentials() {
        CoturnTurnService service = new CoturnTurnService(
                "orbita-acesso-remoto.duckdns.org", "segredo", 3600);

        List<Map<String, Object>> servers =
                service.iceServers(Instant.ofEpochSecond(1_700_000_000L));

        assertEquals(2, servers.size());
        assertEquals(List.of("stun:stun.l.google.com:19302"), servers.get(0).get("urls"));
        assertEquals(List.of(
                "turn:orbita-acesso-remoto.duckdns.org:3478?transport=udp",
                "turn:orbita-acesso-remoto.duckdns.org:3478?transport=tcp"),
                servers.get(1).get("urls"));
        // username = (agora + TTL):orbita; credential = HMAC do username.
        assertEquals("1700003600:orbita", servers.get(1).get("username"));
        assertEquals(CoturnTurnService.hmacSha1Base64("segredo", "1700003600:orbita"),
                servers.get(1).get("credential"));
    }

    @Test
    void withoutHostOrSecretFallsBackToStunOnly() {
        for (CoturnTurnService service : List.of(
                new CoturnTurnService("", "segredo", 3600),
                new CoturnTurnService("orbita.duckdns.org", "", 3600),
                new CoturnTurnService("  ", "  ", 3600),
                new CoturnTurnService(null, null, 3600))) {
            List<Map<String, Object>> servers = service.iceServers();
            assertEquals(1, servers.size());
            assertTrue(((List<?>) servers.get(0).get("urls"))
                    .contains("stun:stun.l.google.com:19302"));
        }
    }
}
