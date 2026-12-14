package com.br.remote_server.infra.security;

import java.io.IOException;
import java.net.URI;
import java.net.URLDecoder;
import java.net.URLEncoder;
import java.nio.charset.StandardCharsets;

import org.springframework.http.ResponseCookie;
import org.springframework.stereotype.Component;
import org.springframework.web.filter.OncePerRequestFilter;

import jakarta.servlet.FilterChain;
import jakarta.servlet.ServletException;
import jakarta.servlet.http.Cookie;
import jakarta.servlet.http.HttpServletRequest;
import jakarta.servlet.http.HttpServletResponse;

/**
 * Lets the desktop Agent finish the Google login: when the authorization
 * request carries {@code ?redirect_uri=http://127.0.0.1:<port>/callback},
 * the loopback address is kept in a short-lived cookie and
 * {@link OAuth2AuthenticationSuccessHandler} redirects the browser there
 * (with the access token) instead of to the web frontend.
 *
 * Only loopback redirect URIs are accepted, so the token can never be sent
 * to an external site through this parameter.
 */
@Component
public class AgentOAuthRedirectFilter extends OncePerRequestFilter {

    public static final String COOKIE_NAME = "agent_oauth_redirect";
    public static final String REDIRECT_PARAM = "redirect_uri";

    @Override
    protected void doFilterInternal(HttpServletRequest request, HttpServletResponse response,
                                    FilterChain filterChain) throws ServletException, IOException {
        if (request.getRequestURI().contains("/oauth2/authorization/")) {
            String redirectUri = request.getParameter(REDIRECT_PARAM);
            if (isLoopbackRedirect(redirectUri)) {
                ResponseCookie cookie = ResponseCookie.from(COOKIE_NAME,
                                URLEncoder.encode(redirectUri, StandardCharsets.UTF_8))
                        .httpOnly(true)
                        .path("/")
                        .maxAge(300)
                        .sameSite("Lax")
                        .build();
                response.addHeader("Set-Cookie", cookie.toString());
            }
        }
        filterChain.doFilter(request, response);
    }

    /** Reads (and validates again) the loopback redirect stored in the cookie. */
    public static String readLoopbackRedirect(HttpServletRequest request) {
        if (request.getCookies() == null) {
            return null;
        }
        for (Cookie cookie : request.getCookies()) {
            if (COOKIE_NAME.equals(cookie.getName())) {
                String value = URLDecoder.decode(cookie.getValue(), StandardCharsets.UTF_8);
                return isLoopbackRedirect(value) ? value : null;
            }
        }
        return null;
    }

    public static ResponseCookie clearCookie() {
        return ResponseCookie.from(COOKIE_NAME, "")
                .httpOnly(true)
                .path("/")
                .maxAge(0)
                .sameSite("Lax")
                .build();
    }

    /** Only http://127.0.0.1:<port>/... or http://localhost:<port>/... */
    static boolean isLoopbackRedirect(String redirectUri) {
        if (redirectUri == null || redirectUri.isBlank()) {
            return false;
        }
        try {
            URI uri = URI.create(redirectUri.trim());
            String host = uri.getHost();
            return "http".equalsIgnoreCase(uri.getScheme())
                    && ("127.0.0.1".equals(host) || "localhost".equalsIgnoreCase(host))
                    && uri.getPort() > 0;
        } catch (IllegalArgumentException e) {
            return false;
        }
    }
}
