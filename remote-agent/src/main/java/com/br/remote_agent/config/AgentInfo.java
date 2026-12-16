package com.br.remote_agent.config;

/**
 * Single place for the Agent version and the server address.
 *
 * The server address is intentionally NOT configurable from the UI: while the
 * project runs locally it points to localhost, and when the server is deployed
 * this constant (and {@link AgentConfig#DEFAULT_SERVER_URI}) is the one place
 * to change.
 */
public final class AgentInfo {

    /** Keep in sync with the version in remote-agent/pom.xml. */
    public static final String VERSION = "1.0.0";

    /** HTTP API base (context-path /api/v1). Change here on deploy. */
    public static final String HTTP_BASE_URL = "http://localhost:8080/api/v1";

    private AgentInfo() {
    }

    /** Human-readable operating system, e.g. "Windows 11". */
    public static String operatingSystem() {
        String name = System.getProperty("os.name", "").trim();
        return name.isEmpty() ? "Desconhecido" : name;
    }

    /** Default computer name suggested on the registration screen. */
    public static String defaultComputerName() {
        try {
            String host = java.net.InetAddress.getLocalHost().getHostName();
            if (host != null && !host.isBlank()) {
                return host.trim();
            }
        } catch (Exception ignored) {
            // fall through to the generic name
        }
        return "Meu computador";
    }
}
