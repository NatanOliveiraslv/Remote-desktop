package com.br.remote_server.infra.security;

import java.io.IOException;

import java.util.Optional;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.context.annotation.Configuration;
import org.springframework.security.authentication.UsernamePasswordAuthenticationToken;
import org.springframework.security.core.context.SecurityContextHolder;
import org.springframework.util.AntPathMatcher;
import org.springframework.web.filter.OncePerRequestFilter;

import com.br.remote_server.models.User;
import com.br.remote_server.repositorys.UserRepository;
import com.br.remote_server.services.WebSocketTicketService;

import jakarta.servlet.FilterChain;
import jakarta.servlet.ServletException;
import jakarta.servlet.http.HttpServletRequest;
import jakarta.servlet.http.HttpServletResponse;

@Configuration
public class SecurityFilter extends OncePerRequestFilter {

    @Autowired
    private TokenService tokenService;

    @Autowired
    private UserRepository userRepository;

    @Autowired
    private WebSocketTicketService ticketService;

    private AntPathMatcher pathMatcher = new AntPathMatcher();

    @Override
    protected void doFilterInternal(HttpServletRequest request, HttpServletResponse response, FilterChain filterChain)
            throws ServletException, IOException {
        // Log para depuração
        System.out.println("SecurityFilter: Processando requisição para URI: " + request.getRequestURI());

        if (checkIfEndpointIsNotPublic(request)) {
            String path = request.getRequestURI().substring(request.getContextPath().length());
            try {
                String subject;
                if (isClientWebSocketPath(path)) {
                    // O navegador não envia headers no handshake do WebSocket.
                    // O client apresenta um ticket de uso único (?ticket=),
                    // emitido em POST /ws/ticket. O ticket é consumido aqui:
                    // inválido, expirado ou já usado -> 401. O access_token
                    // na URL não é mais aceito em lugar nenhum.
                    String ticket = request.getParameter("ticket");
                    Optional<String> ticketSubject = ticketService.consume(ticket);
                    if (ticketSubject.isEmpty()) {
                        throw new RuntimeException("Ticket inválido, expirado ou já utilizado");
                    }
                    subject = ticketSubject.get();
                } else {
                    String token = getToken(request);
                    if (token == null) {
                        logger.warn("SecurityFilter: Token ausente para URI protegida: " + request.getRequestURI());
                        response.setStatus(HttpServletResponse.SC_UNAUTHORIZED); // 401
                        response.setContentType("application/json");
                        response.getWriter().write("{\"erro\": \"Falha de autenticação: token ausente\"}");
                        return;
                    }
                    subject = tokenService.getSubject(token);
                }

                Optional<User> userOptional = userRepository.findByEmail(subject);

                if (userOptional.isPresent()) {
                    User user = userOptional.get();
                    var authentication = new UsernamePasswordAuthenticationToken(user, null, user.getAuthorities());
                    SecurityContextHolder.getContext().setAuthentication(authentication);
                    System.out.println(
                            "SecurityFilter: Usuário '" + subject + "' autenticado com sucesso via token.");
                } else {
                    logger.warn("SecurityFilter: Usuário não encontrado para o assunto do token: " + subject);
                    response.setStatus(HttpServletResponse.SC_UNAUTHORIZED); // 401
                    response.setContentType("application/json");
                    response.getWriter().write("{\"erro\": \"Falha de autenticação: usuário não encontrado\"}");
                    return;
                }
            } catch (Exception e) {
                logger.warn("SecurityFilter: Falha na autenticação do token: " + e.getMessage());
                response.setStatus(HttpServletResponse.SC_UNAUTHORIZED); // 401
                response.setContentType("application/json");
                response.getWriter().write("{\"erro\": \"Falha de autenticação: token inválido ou erro interno\"}");
                return;
            }
        } else {
            System.out.println("SecurityFilter: URI '" + request.getRequestURI()
                    + "' é um endpoint público. Pulando verificação de token.");
        }

        filterChain.doFilter(request, response);
    }

    // WebSockets do client (navegador): sessão remota e canal de arquivos.
    // O WebSocket do agent (/ws/agent, /ws/files/agent) usa agentToken e não
    // passa por aqui.
    private boolean isClientWebSocketPath(String path) {
        return path.equals("/ws/client") || path.equals("/ws/files/client");
    }

    private String getToken(HttpServletRequest request) {
        var authorizationHeader = request.getHeader("Authorization");
        if (authorizationHeader != null && authorizationHeader.startsWith("Bearer ")) {
            return authorizationHeader.substring("Bearer ".length());
        }

        return null;
    }

    private boolean checkIfEndpointIsNotPublic(HttpServletRequest request) {
        String path = request.getRequestURI().substring(request.getContextPath().length());
        for (String publicEndpoint : SecurityConfigurations.ENDPOINTS_PERMIT_ALL) {
            // Se o requestURI corresponde a um dos padrões públicos
            if (pathMatcher.match(publicEndpoint, path)) {
                return false;
            }
        }
        return true;
    }
}
