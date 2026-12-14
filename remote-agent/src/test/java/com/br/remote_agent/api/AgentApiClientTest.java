package com.br.remote_agent.api;

import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;

import com.sun.net.httpserver.HttpServer;

import java.io.IOException;
import java.io.OutputStream;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.util.Base64;
import java.util.UUID;
import java.util.concurrent.atomic.AtomicReference;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

class AgentApiClientTest {

    private HttpServer server;
    private AgentApiClient client;
    private final AtomicReference<String> lastAuthorization = new AtomicReference<>();
    private final AtomicReference<String> lastBody = new AtomicReference<>();

    @BeforeEach
    void setUp() throws IOException {
        server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);        server.createContext("/api/v1/auth/sign-in", exchange -> {
            lastBody.set(new String(exchange.getRequestBody().readAllBytes(), StandardCharsets.UTF_8));
            if (lastBody.get().contains("senha-certa")) {
                respond(exchange, 200, "{\"accessToken\":\"token-123\"}");
            } else {
                respond(exchange, 401, "{\"error\":\"Unauthorized\"}");
            }
        });
        server.createContext("/api/v1/computers/create", exchange -> {
            lastAuthorization.set(exchange.getRequestHeaders().getFirst("Authorization"));
            lastBody.set(new String(exchange.getRequestBody().readAllBytes(), StandardCharsets.UTF_8));
            respond(exchange, 201, "{\"id\":\"" + UUID.randomUUID()
                    + "\",\"nameComputer\":\"PC do quarto\",\"operatingSystem\":\"Windows 11\","
                    + "\"agentVersion\":\"1.0.0\",\"agentToken\":\"agent-token-xyz\"}");
        });
        server.start();
        client = new AgentApiClient("http://127.0.0.1:" + server.getAddress().getPort() + "/api/v1");
    }

    /**
     * Some sandboxes intercept direct TCP (even loopback) from the JVM, which
     * makes HTTP-level tests impossible there. Skip instead of failing; on a
     * normal machine these tests run in full.
     */
    private static void assumeLoopbackHttpWorks(int port) {
        try (java.net.Socket socket = new java.net.Socket()) {
            socket.connect(new InetSocketAddress("127.0.0.1", port), 1_000);
            socket.setSoTimeout(1_000);
            socket.getOutputStream().write("GET / HTTP/1.0\r\n\r\n".getBytes(StandardCharsets.UTF_8));
            byte[] head = socket.getInputStream().readNBytes(5);
            org.junit.jupiter.api.Assumptions.assumeTrue(
                    new String(head, StandardCharsets.UTF_8).startsWith("HTTP/"),
                    "loopback HTTP unavailable in this environment");
        } catch (IOException e) {
            org.junit.jupiter.api.Assumptions.abort("loopback HTTP unavailable: " + e.getMessage());
        }
    }

    @AfterEach
    void tearDown() {
        server.stop(0);
    }

    @Test
    void signInReturnsAccessTokenAndSendsEmailAsUsername() throws Exception {
        assumeLoopbackHttpWorks(server.getAddress().getPort());
        String token = client.signIn("natan@email.com", "senha-certa");

        assertEquals("token-123", token);
        assertTrue(lastBody.get().contains("\"username\":\"natan@email.com\""), lastBody.get());
        assertTrue(lastBody.get().contains("\"password\":\"senha-certa\""), lastBody.get());
    }

    @Test
    void signInWithWrongPasswordShowsFriendlyError() {
        assumeLoopbackHttpWorks(server.getAddress().getPort());
        AgentApiClient.ApiException error = assertThrows(AgentApiClient.ApiException.class,
                () -> client.signIn("natan@email.com", "errada"));

        assertEquals("E-mail ou senha incorretos.", error.getMessage());
        assertEquals(401, error.status());
    }

    @Test
    void registerComputerSendsBearerTokenAndParsesResponse() throws Exception {
        assumeLoopbackHttpWorks(server.getAddress().getPort());
        AgentApiClient.RegisteredComputer registered = client.registerComputer(
                "token-123", "PC do quarto", "Windows 11", "1.0.0");

        assertEquals("Bearer token-123", lastAuthorization.get());
        assertTrue(lastBody.get().contains("\"nameComputer\":\"PC do quarto\""), lastBody.get());
        assertTrue(lastBody.get().contains("\"operatingSystem\":\"Windows 11\""), lastBody.get());
        assertEquals("PC do quarto", registered.nameComputer());
        assertEquals("agent-token-xyz", registered.agentToken());
    }

    @Test
    void emailFromAccessTokenReadsJwtSubject() {
        String payload = Base64.getUrlEncoder().withoutPadding().encodeToString(
                "{\"sub\":\"natan@email.com\",\"type\":\"ACCESS\"}".getBytes(StandardCharsets.UTF_8));
        String jwt = "header." + payload + ".signature";

        assertEquals("natan@email.com", AgentApiClient.emailFromAccessToken(jwt));
        assertEquals("", AgentApiClient.emailFromAccessToken("not-a-jwt"));
        assertEquals("", AgentApiClient.emailFromAccessToken(null));
    }

    @Test
    void googleLoginUrlCarriesLoopbackRedirect() {
        String url = client.googleLoginUrl("http://127.0.0.1:54321/callback");

        assertTrue(url.contains("/oauth2/authorization/google?redirect_uri="), url);
        assertTrue(url.contains("127.0.0.1%3A54321"), url);
    }

    private static void respond(com.sun.net.httpserver.HttpExchange exchange, int status, String json)
            throws IOException {
        byte[] body = json.getBytes(StandardCharsets.UTF_8);
        exchange.getResponseHeaders().set("Content-Type", "application/json");
        exchange.sendResponseHeaders(status, body.length);
        try (OutputStream out = exchange.getResponseBody()) {
            out.write(body);
        }
    }
}
