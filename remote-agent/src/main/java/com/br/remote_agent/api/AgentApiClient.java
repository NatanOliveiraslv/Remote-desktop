package com.br.remote_agent.api;

import java.io.IOException;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.charset.StandardCharsets;
import java.time.Duration;
import java.util.Base64;
import java.util.Map;
import java.util.Objects;
import java.util.UUID;

import com.br.remote_agent.config.AgentInfo;
import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;

/**
 * HTTP client for the first-access flow: sign-in and computer registration.
 * The server address comes from {@link AgentInfo#HTTP_BASE_URL} and is never
 * asked to the user.
 */
public final class AgentApiClient {

    /** Friendly, user-facing API failure. */
    public static final class ApiException extends Exception {
        private final int status;

        public ApiException(String message, int status) {
            super(message);
            this.status = status;
        }

        public ApiException(String message, Throwable cause) {
            super(message, cause);
            this.status = -1;
        }

        public int status() {
            return status;
        }
    }

    /** Result of POST /computers/create. */
    public record RegisteredComputer(UUID id, String nameComputer, String agentToken) {
    }

    private final String baseUrl;
    private final HttpClient httpClient;
    private final ObjectMapper objectMapper = new ObjectMapper();

    public AgentApiClient() {
        this(AgentInfo.HTTP_BASE_URL);
    }

    public AgentApiClient(String baseUrl) {
        this.baseUrl = Objects.requireNonNull(baseUrl, "baseUrl").replaceAll("/+$", "");
        this.httpClient = HttpClient.newBuilder()
                .connectTimeout(Duration.ofSeconds(10))
                .build();
    }

    /** URL that starts the Google OAuth flow on the server. */
    public String googleLoginUrl(String loopbackRedirectUri) {
        return baseUrl + "/oauth2/authorization/google?redirect_uri="
                + java.net.URLEncoder.encode(loopbackRedirectUri, StandardCharsets.UTF_8);
    }

    /**
     * POST /auth/sign-in. The backend calls the e-mail "username".
     *
     * @return the access token (JWT) for the account
     */
    public String signIn(String email, String password) throws ApiException {
        JsonNode response = postJson("/auth/sign-in",
                Map.of("username", email, "password", password), null);
        String accessToken = response.path("accessToken").asText("");
        if (accessToken.isBlank()) {
            throw new ApiException("Resposta inválida do servidor. Tente novamente.", -1);
        }
        return accessToken;
    }

    /**
     * POST /computers/create with the account token. Returns the computerId
     * and the agent token to persist in the credential store.
     */
    public RegisteredComputer registerComputer(String accessToken, String nameComputer,
                                               String operatingSystem, String agentVersion) throws ApiException {
        JsonNode response = postJson("/computers/create", Map.of(
                "nameComputer", nameComputer,
                "operatingSystem", operatingSystem,
                "agentVersion", agentVersion), accessToken);
        String id = response.path("id").asText("");
        String agentToken = response.path("agentToken").asText("");
        if (id.isBlank() || agentToken.isBlank()) {
            throw new ApiException("Resposta inválida do servidor ao cadastrar o computador.", -1);
        }
        return new RegisteredComputer(UUID.fromString(id),
                response.path("nameComputer").asText(nameComputer), agentToken);
    }

    /**
     * POST /auth/register. Creates the account; the caller signs in right
     * after to continue the first-access flow.
     */
    public void createAccount(String firstName, String lastName,
                              String email, String password) throws ApiException {
        postJson("/auth/register", Map.of(
                "firstName", firstName,
                "lastName", lastName,
                "email", email,
                "password", password), null);
    }

    /**
     * GET /user/me. Returns the account first name for display, or an empty
     * string when it cannot be read (display only, never blocks the flow).
     */
    public String fetchFirstName(String accessToken) {
        try {
            HttpRequest request = HttpRequest.newBuilder()
                    .uri(URI.create(baseUrl + "/user/me"))
                    .timeout(Duration.ofSeconds(10))
                    .header("Authorization", "Bearer " + accessToken)
                    .GET()
                    .build();
            HttpResponse<String> response = httpClient.send(request,
                    HttpResponse.BodyHandlers.ofString(StandardCharsets.UTF_8));
            if (response.statusCode() >= 200 && response.statusCode() < 300) {
                return objectMapper.readTree(response.body()).path("firstName").asText("");
            }
        } catch (Exception ignored) {
            // display name is optional
        }
        return "";
    }

    /**
     * Extracts the account e-mail from the JWT subject, for display only
     * (no signature check — the token came straight from the server).
     * Returns an empty string when it cannot be read.
     */
    public static String emailFromAccessToken(String accessToken) {
        if (accessToken == null) {
            return "";
        }
        String[] parts = accessToken.split("\\.");
        if (parts.length < 2) {
            return "";
        }
        try {
            byte[] payload = Base64.getUrlDecoder().decode(parts[1]);
            JsonNode claims = new ObjectMapper().readTree(payload);
            return claims.path("sub").asText("");
        } catch (Exception e) {
            return "";
        }
    }

    private JsonNode postJson(String path, Map<String, String> body, String accessToken) throws ApiException {
        HttpRequest.Builder builder = HttpRequest.newBuilder()
                .uri(URI.create(baseUrl + path))
                .timeout(Duration.ofSeconds(20))
                .header("Content-Type", "application/json")
                .POST(HttpRequest.BodyPublishers.ofString(toJson(body), StandardCharsets.UTF_8));
        if (accessToken != null && !accessToken.isBlank()) {
            builder.header("Authorization", "Bearer " + accessToken);
        }
        HttpResponse<String> response;
        try {
            response = httpClient.send(builder.build(), HttpResponse.BodyHandlers.ofString(StandardCharsets.UTF_8));
        } catch (IOException e) {
            throw new ApiException("Não foi possível falar com o servidor. "
                    + "Confira se ele está rodando e tente de novo.", e);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            throw new ApiException("Operação cancelada.", e);
        }
        int status = response.statusCode();
        if (status >= 200 && status < 300) {
            try {
                return objectMapper.readTree(response.body());
            } catch (IOException e) {
                throw new ApiException("Resposta inválida do servidor.", e);
            }
        }
        throw new ApiException(friendlyError(path, status, response.body()), status);
    }

    private String friendlyError(String path, int status, String responseBody) {
        if (path.endsWith("/auth/sign-in") && (status == 401 || status == 403)) {
            return "E-mail ou senha incorretos.";
        }
        if (path.endsWith("/auth/register") && status == 409) {
            return "Este e-mail já tem uma conta. Volte e entre com ele.";
        }
        if (path.endsWith("/auth/register") && status == 400) {
            String serverMessage = extractServerMessage(responseBody);
            return !serverMessage.isBlank() ? serverMessage
                    : "Confira os dados: a senha precisa de 8+ caracteres, com maiúscula, "
                            + "minúscula, número e caractere especial.";
        }
        if (status == 401 || status == 403) {
            return "Sessão expirada. Entre novamente.";
        }
        String serverMessage = extractServerMessage(responseBody);
        if (!serverMessage.isBlank()) {
            return serverMessage;
        }
        return "O servidor respondeu com erro (" + status + "). Tente novamente.";
    }

    private String extractServerMessage(String responseBody) {
        if (responseBody == null || responseBody.isBlank()) {
            return "";
        }
        try {
            JsonNode node = objectMapper.readTree(responseBody);
            for (String field : new String[] {"message", "error", "detail"}) {
                String value = node.path(field).asText("");
                if (!value.isBlank() && value.length() <= 200) {
                    return value;
                }
            }
        } catch (Exception ignored) {
            // not JSON — no server message to show
        }
        return "";
    }

    private String toJson(Map<String, String> body) throws ApiException {
        try {
            return objectMapper.writeValueAsString(body);
        } catch (IOException e) {
            throw new ApiException("Não foi possível montar a requisição.", e);
        }
    }
}
