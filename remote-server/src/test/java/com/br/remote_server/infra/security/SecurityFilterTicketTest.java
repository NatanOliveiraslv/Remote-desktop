package com.br.remote_server.infra.security;

import com.br.remote_server.models.User;
import com.br.remote_server.repositorys.UserRepository;
import com.br.remote_server.services.WebSocketTicketService;
import jakarta.servlet.FilterChain;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.mock.web.MockHttpServletRequest;
import org.springframework.mock.web.MockHttpServletResponse;
import org.springframework.security.core.context.SecurityContextHolder;

import java.util.Optional;

import static org.junit.jupiter.api.Assertions.*;
import static org.mockito.Mockito.*;

@ExtendWith(MockitoExtension.class)
class SecurityFilterTicketTest {

    @Mock
    private TokenService tokenService;

    @Mock
    private UserRepository userRepository;

    @Mock
    private WebSocketTicketService ticketService;

    @InjectMocks
    private SecurityFilter filter;

    @BeforeEach
    void setUp() {
        SecurityContextHolder.clearContext();
    }

    private User user(String email) {
        return User.builder().email(email).firstName("Teste").build();
    }

    // Handshake do WebSocket do client: GET /api/v1/ws/client?ticket=...
    private MockHttpServletRequest wsRequest(String path, String ticket) {
        MockHttpServletRequest request = new MockHttpServletRequest("GET", "/api/v1" + path);
        request.setContextPath("/api/v1");
        request.setRequestURI("/api/v1" + path);
        if (ticket != null) {
            request.setParameter("ticket", ticket);
        }
        return request;
    }

    @Test
    void validTicketAuthenticatesItsOwner() throws Exception {
        User userA = user("a@exemplo.com");
        when(ticketService.consume("ticket-a")).thenReturn(Optional.of("a@exemplo.com"));
        when(userRepository.findByEmail("a@exemplo.com")).thenReturn(Optional.of(userA));
        FilterChain chain = mock(FilterChain.class);

        MockHttpServletResponse response = new MockHttpServletResponse();
        filter.doFilter(wsRequest("/ws/client", "ticket-a"), response, chain);

        assertEquals(200, response.getStatus());
        verify(chain).doFilter(any(), any());
        assertEquals(userA, SecurityContextHolder.getContext().getAuthentication().getPrincipal());
        // O JWT nem chega a ser consultado no handshake do WebSocket.
        verify(tokenService, never()).getSubject(anyString());
    }

    @Test
    void expiredTicketReturns401AndDoesNotContinue() throws Exception {
        when(ticketService.consume("ticket-expirado")).thenReturn(Optional.empty());
        FilterChain chain = mock(FilterChain.class);

        MockHttpServletResponse response = new MockHttpServletResponse();
        filter.doFilter(wsRequest("/ws/client", "ticket-expirado"), response, chain);

        assertEquals(401, response.getStatus());
        verify(chain, never()).doFilter(any(), any());
        assertNull(SecurityContextHolder.getContext().getAuthentication());
    }

    @Test
    void reusedTicketReturns401OnSecondHandshake() throws Exception {
        User userA = user("a@exemplo.com");
        when(ticketService.consume("ticket-a"))
                .thenReturn(Optional.of("a@exemplo.com"))
                .thenReturn(Optional.empty());
        when(userRepository.findByEmail("a@exemplo.com")).thenReturn(Optional.of(userA));

        // Primeiro handshake: ok.
        MockHttpServletResponse firstResponse = new MockHttpServletResponse();
        filter.doFilter(wsRequest("/ws/client", "ticket-a"), firstResponse, mock(FilterChain.class));
        assertEquals(200, firstResponse.getStatus());

        SecurityContextHolder.clearContext();

        // Segundo handshake com o mesmo ticket: 401.
        FilterChain chain = mock(FilterChain.class);
        MockHttpServletResponse secondResponse = new MockHttpServletResponse();
        filter.doFilter(wsRequest("/ws/client", "ticket-a"), secondResponse, chain);

        assertEquals(401, secondResponse.getStatus());
        verify(chain, never()).doFilter(any(), any());
        assertNull(SecurityContextHolder.getContext().getAuthentication());
    }

    @Test
    void ticketAuthenticatesItsOwnerEvenWhenAnotherUserConnects() throws Exception {
        // O ticket foi emitido para o usuário A. Quem autentica no handshake
        // é o dono do ticket — não existe "usuário da requisição" além dele.
        User userA = user("a@exemplo.com");
        User userB = user("b@exemplo.com");
        when(ticketService.consume("ticket-a")).thenReturn(Optional.of("a@exemplo.com"));
        when(ticketService.consume("ticket-b")).thenReturn(Optional.of("b@exemplo.com"));
        when(userRepository.findByEmail("a@exemplo.com")).thenReturn(Optional.of(userA));
        when(userRepository.findByEmail("b@exemplo.com")).thenReturn(Optional.of(userB));

        MockHttpServletResponse responseA = new MockHttpServletResponse();
        filter.doFilter(wsRequest("/ws/client", "ticket-a"), responseA, mock(FilterChain.class));
        assertEquals(userA, SecurityContextHolder.getContext().getAuthentication().getPrincipal());

        SecurityContextHolder.clearContext();

        MockHttpServletResponse responseB = new MockHttpServletResponse();
        filter.doFilter(wsRequest("/ws/files/client", "ticket-b"), responseB, mock(FilterChain.class));
        assertEquals(userB, SecurityContextHolder.getContext().getAuthentication().getPrincipal());
    }

    @Test
    void accessTokenInUrlNoLongerWorks() throws Exception {
        // Um access token JWT válido passado na URL tem que ser rejeitado:
        // o suporte a ?access_token= foi removido.
        FilterChain chain = mock(FilterChain.class);

        MockHttpServletRequest request = wsRequest("/ws/client", null);
        request.setParameter("access_token", "jwt.valido.assinado");

        MockHttpServletResponse response = new MockHttpServletResponse();
        filter.doFilter(request, response, chain);

        assertEquals(401, response.getStatus());
        verify(chain, never()).doFilter(any(), any());
        verify(tokenService, never()).getSubject(anyString());
        assertNull(SecurityContextHolder.getContext().getAuthentication());
    }
}
