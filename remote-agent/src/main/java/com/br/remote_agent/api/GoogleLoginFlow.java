package com.br.remote_agent.api;

import java.awt.Desktop;
import java.io.IOException;
import java.io.OutputStream;
import java.net.InetSocketAddress;
import java.net.URI;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.Executors;

import com.sun.net.httpserver.HttpServer;

/**
 * Google sign-in for the desktop Agent.
 *
 * The OAuth flow itself runs on the server (already implemented there). The
 * Agent only opens the system browser at the server's authorization URL and
 * waits on a temporary loopback HTTP server: after the Google login, the
 * server redirects the browser back to http://127.0.0.1:&lt;port&gt;/callback
 * with the access token, which completes the future returned by {@link #start()}.
 */
public final class GoogleLoginFlow implements AutoCloseable {

    private final AgentApiClient apiClient;
    private HttpServer server;
    private CompletableFuture<String> tokenFuture;

    public GoogleLoginFlow(AgentApiClient apiClient) {
        this.apiClient = apiClient;
    }

    /**
     * Starts the loopback callback server and opens the browser.
     *
     * @return future completed with the access token, or exceptionally when
     *         the browser cannot be opened / the callback has no token
     */
    public CompletableFuture<String> start() {
        tokenFuture = new CompletableFuture<>();
        try {
            server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        } catch (IOException e) {
            tokenFuture.completeExceptionally(
                    new AgentApiClient.ApiException("Não foi possível iniciar o login com Google.", e));
            return tokenFuture;
        }
        server.createContext("/callback", exchange -> {
            String token = queryParam(exchange.getRequestURI().getRawQuery(), "accessToken");
            boolean ok = token != null && !token.isBlank();
            byte[] page = (ok ? successPage() : failurePage()).getBytes(StandardCharsets.UTF_8);
            exchange.getResponseHeaders().set("Content-Type", "text/html; charset=utf-8");
            exchange.sendResponseHeaders(200, page.length);
            try (OutputStream out = exchange.getResponseBody()) {
                out.write(page);
            }
            if (ok) {
                tokenFuture.complete(token);
            } else {
                tokenFuture.completeExceptionally(new AgentApiClient.ApiException(
                        "O login com Google não retornou um token. Tente novamente.", -1));
            }
            close();
        });
        server.setExecutor(Executors.newSingleThreadExecutor(runnable -> {
            Thread thread = new Thread(runnable, "remote-agent-google-callback");
            thread.setDaemon(true);
            return thread;
        }));
        server.start();

        String redirectUri = "http://127.0.0.1:" + server.getAddress().getPort() + "/callback";
        String loginUrl = apiClient.googleLoginUrl(redirectUri);
        try {
            if (!Desktop.isDesktopSupported() || !Desktop.getDesktop().isSupported(Desktop.Action.BROWSE)) {
                throw new IOException("Desktop browse not supported");
            }
            Desktop.getDesktop().browse(URI.create(loginUrl));
        } catch (Exception e) {
            close();
            tokenFuture.completeExceptionally(new AgentApiClient.ApiException(
                    "Não foi possível abrir o navegador para o login com Google.", e));
        }
        return tokenFuture;
    }

    @Override
    public void close() {
        HttpServer current = server;
        server = null;
        if (current != null) {
            current.stop(0);
        }
    }

    static String queryParam(String rawQuery, String name) {
        if (rawQuery == null) {
            return null;
        }
        for (String pair : rawQuery.split("&")) {
            int eq = pair.indexOf('=');
            if (eq > 0 && pair.substring(0, eq).equals(name)) {
                return java.net.URLDecoder.decode(pair.substring(eq + 1), StandardCharsets.UTF_8);
            }
        }
        return null;
    }

    private String successPage() {
        return page("Login concluído",
                "Você já pode fechar esta aba e voltar para o Remote Agent.");
    }

    private String failurePage() {
        return page("Algo deu errado",
                "O login não foi concluído. Feche esta aba e tente novamente no Remote Agent.");
    }

    private String page(String title, String message) {
        return "<!DOCTYPE html><html lang=\"pt-BR\"><head><meta charset=\"utf-8\">"
                + "<title>Remote Agent</title></head>"
                + "<body style=\"font-family:Segoe UI,system-ui,sans-serif;background:#12161b;"
                + "color:#ecf0f4;display:flex;align-items:center;justify-content:center;height:100vh;margin:0\">"
                + "<div style=\"text-align:center\"><h1 style=\"font-size:22px\">" + title + "</h1>"
                + "<p style=\"color:#9aa6b2\">" + message + "</p></div></body></html>";
    }
}
