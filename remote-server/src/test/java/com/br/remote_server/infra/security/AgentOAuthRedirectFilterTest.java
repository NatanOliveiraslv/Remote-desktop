package com.br.remote_server.infra.security;

import org.junit.jupiter.api.Test;

import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

class AgentOAuthRedirectFilterTest {

    @Test
    void acceptsLoopbackRedirectsWithPort() {
        assertTrue(AgentOAuthRedirectFilter.isLoopbackRedirect("http://127.0.0.1:54321/callback"));
        assertTrue(AgentOAuthRedirectFilter.isLoopbackRedirect("http://localhost:8081/callback"));
    }

    @Test
    void rejectsExternalOrUnsafeRedirects() {
        assertFalse(AgentOAuthRedirectFilter.isLoopbackRedirect("https://evil.example.com/callback"));
        assertFalse(AgentOAuthRedirectFilter.isLoopbackRedirect("http://evil.example.com:8080/callback"));
        assertFalse(AgentOAuthRedirectFilter.isLoopbackRedirect("http://127.0.0.1/callback"));
        assertFalse(AgentOAuthRedirectFilter.isLoopbackRedirect("https://127.0.0.1:54321/callback"));
        assertFalse(AgentOAuthRedirectFilter.isLoopbackRedirect("http://127.0.0.1.evil.com:54321/callback"));
        assertFalse(AgentOAuthRedirectFilter.isLoopbackRedirect(""));
        assertFalse(AgentOAuthRedirectFilter.isLoopbackRedirect(null));
        assertFalse(AgentOAuthRedirectFilter.isLoopbackRedirect("not a url"));
    }
}
