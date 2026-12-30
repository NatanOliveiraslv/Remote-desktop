package com.br.remote_server.controllers;

import java.util.List;
import java.util.Map;
import java.util.UUID;

import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.RequestHeader;
import org.springframework.web.bind.annotation.RequestMapping;
import org.springframework.web.bind.annotation.RestController;

import com.br.remote_server.infra.security.TokenService;
import com.br.remote_server.services.CoturnTurnService;
import com.br.remote_server.repositorys.UserRepository;
import com.br.remote_server.services.ComputerService;

/**
 * ICE servers (STUN + TURN) para client e agent montarem o WebRTC.
 *
 * O TURN é o coturn na mesma VM do servidor: o servidor guarda o
 * segredo compartilhado e gera credenciais efêmeras via
 * CoturnTurnService. O segredo nunca sai do servidor; client/agent
 * recebem só a credencial de curta duração. Sem TURN configurado
 * (dev), devolve só o STUN público.
 *
 * Autenticação manual (a rota é permitAll no SecurityFilter):
 * - client: Authorization: Bearer <access token>
 * - agent: headers X-Agent-Computer-Id + X-Agent-Token
 */
@RestController
@RequestMapping("/webrtc")
public class IceServersController {

    @Autowired
    private TokenService tokenService;

    @Autowired
    private UserRepository userRepository;

    @Autowired
    private ComputerService computerService;

    @Autowired
    private CoturnTurnService coturnTurnService;

    @GetMapping("/ice-servers")
    public ResponseEntity<?> iceServers(
            @RequestHeader(value = "Authorization", required = false) String authorization,
            @RequestHeader(value = "X-Agent-Computer-Id", required = false) String agentComputerId,
            @RequestHeader(value = "X-Agent-Token", required = false) String agentToken) {

        if (!isAuthenticated(authorization, agentComputerId, agentToken)) {
            return ResponseEntity.status(HttpStatus.UNAUTHORIZED)
                    .body(Map.of("error", "Unauthorized"));
        }

        List<Map<String, Object>> servers = coturnTurnService.iceServers();

        return ResponseEntity.ok(Map.of("iceServers", servers));
    }

    private boolean isAuthenticated(String authorization, String agentComputerId, String agentToken) {
        if (agentComputerId != null && agentToken != null) {
            try {
                return computerService.validateAgentCredentials(
                        UUID.fromString(agentComputerId), agentToken);
            } catch (IllegalArgumentException e) {
                return false;
            }
        }
        if (authorization != null && authorization.startsWith("Bearer ")) {
            try {
                String subject = tokenService.getSubject(authorization.substring("Bearer ".length()));
                return subject != null && userRepository.findByEmail(subject).isPresent();
            } catch (Exception e) {
                return false;
            }
        }
        return false;
    }

}
