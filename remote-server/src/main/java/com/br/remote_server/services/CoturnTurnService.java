package com.br.remote_server.services;

import java.nio.charset.StandardCharsets;
import java.time.Instant;
import java.util.ArrayList;
import java.util.Base64;
import java.util.List;
import java.util.Map;

import javax.crypto.Mac;
import javax.crypto.spec.SecretKeySpec;

import org.springframework.beans.factory.annotation.Value;
import org.springframework.stereotype.Service;

/**
 * ICE servers (STUN + TURN) para client e agent montarem o WebRTC.
 *
 * O TURN é o coturn rodando na mesma VM do servidor (docker-compose),
 * com credenciais efêmeras no formato REST (use-auth-secret):
 * username = "&lt;expiração unix&gt;:orbita" e
 * credential = base64(HMAC-SHA1(segredo, username)). O segredo
 * (TURN_SECRET) fica só no servidor e no coturn; client/agent
 * recebem apenas a credencial de curta duração. Sem PUBLIC_HOST ou
 * TURN_SECRET configurados (dev), devolve só o STUN público.
 */
@Service
public class CoturnTurnService {

    static final String STUN_URL = "stun:stun.l.google.com:19302";

    private final String publicHost;
    private final String turnSecret;
    private final long ttlSeconds;

    public CoturnTurnService(
            @Value("${app.turn.host:}") String publicHost,
            @Value("${app.turn.secret:}") String turnSecret,
            @Value("${app.turn.ttl-seconds:3600}") long ttlSeconds) {
        this.publicHost = publicHost;
        this.turnSecret = turnSecret;
        this.ttlSeconds = ttlSeconds;
    }

    public List<Map<String, Object>> iceServers() {
        return iceServers(Instant.now());
    }

    List<Map<String, Object>> iceServers(Instant now) {
        List<Map<String, Object>> servers = new ArrayList<>();
        servers.add(Map.of("urls", List.of(STUN_URL)));

        if (isConfigured()) {
            String username = (now.getEpochSecond() + ttlSeconds) + ":orbita";
            servers.add(Map.of(
                    "urls", List.of(
                            "turn:" + publicHost.trim() + ":3478?transport=udp",
                            "turn:" + publicHost.trim() + ":3478?transport=tcp"),
                    "username", username,
                    "credential", hmacSha1Base64(turnSecret, username)));
        }

        return servers;
    }

    private boolean isConfigured() {
        return publicHost != null && !publicHost.isBlank()
                && turnSecret != null && !turnSecret.isBlank();
    }

    static String hmacSha1Base64(String secret, String value) {
        try {
            Mac mac = Mac.getInstance("HmacSHA1");
            mac.init(new SecretKeySpec(secret.getBytes(StandardCharsets.UTF_8), "HmacSHA1"));
            return Base64.getEncoder()
                    .encodeToString(mac.doFinal(value.getBytes(StandardCharsets.UTF_8)));
        } catch (Exception e) {
            throw new IllegalStateException("Falha ao gerar credencial TURN", e);
        }
    }
}
