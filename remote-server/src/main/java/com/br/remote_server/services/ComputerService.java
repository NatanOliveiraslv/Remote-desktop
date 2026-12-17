package com.br.remote_server.services;

import java.io.IOException;
import java.time.Instant;
import java.util.UUID;

import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.data.domain.Page;
import org.springframework.data.domain.Pageable;
import org.springframework.stereotype.Service;

import com.br.remote_server.models.Computer;
import com.br.remote_server.models.User;
import com.br.remote_server.repositorys.ComputerRepository;
import com.br.remote_server.repositorys.FileTransferAuditRepository;
import com.br.remote_server.repositorys.RemoteSessionRepository;
import com.br.remote_server.websocket.registry.ComputerConnectionRegistry;

import org.springframework.transaction.annotation.Transactional;
import org.springframework.web.socket.CloseStatus;
import org.springframework.web.socket.WebSocketSession;

import com.br.remote_server.dtos.computers.ComputerCreatedResponseDTO;
import com.br.remote_server.dtos.computers.ComputerRenameRequestDTO;
import com.br.remote_server.dtos.computers.ComputerRequestDTO;
import com.br.remote_server.dtos.computers.ComputerResponseDTO;
import com.br.remote_server.exceptions.ObjectNotFound;
import com.br.remote_server.infra.security.AgentTokenService;

@Service
public class ComputerService {

    @Autowired
    private ComputerRepository computerRepository;
    @Autowired
    private ComputerConnectionRegistry connectionRegistry;
    @Autowired
    private AgentTokenService agentTokenService;
    @Autowired
    private RemoteSessionRepository remoteSessionRepository;
    @Autowired
    private FileTransferAuditRepository fileTransferAuditRepository;

    @Transactional
    public ComputerCreatedResponseDTO createComputer(ComputerRequestDTO request, User user) {
        String rawToken = agentTokenService.generateToken();
        String tokenHash = agentTokenService.hashToken(rawToken);

        Computer computer = new Computer(request, user, tokenHash);
        computerRepository.save(computer);

        return new ComputerCreatedResponseDTO(computer, rawToken);
    }

    @Transactional(readOnly = true)
    public Page<ComputerResponseDTO> listComputer(User user, Pageable pageable) {
        return computerRepository
                .findByOwnerUserId(user.getId(), pageable)
                .map(computer -> new ComputerResponseDTO(computer, connectionRegistry.isOnline(computer.getId())));
    }

    @Transactional(readOnly = true)
    public boolean existsById(UUID id) {
        return computerRepository.existsById(id);
    }

    @Transactional(readOnly = true)
    public boolean canAccess(UUID computerId, UUID userId) {
        return computerRepository.existsByIdAndOwnerUserId(computerId, userId);
    }

    @Transactional(readOnly = true)
    public boolean validateAgentCredentials(UUID computerId, String rawToken) {
        // Busca só o hash — sem expor outros dados
        return computerRepository.findAgentTokenHashById(computerId)
                .map(storedHash -> agentTokenService.verifyToken(rawToken, storedHash))
                .orElse(false); // ID não existe
    }

    @Transactional
    public void updateLastSeenAt(UUID computerId) {
        computerRepository.findById(computerId).ifPresent(computer -> {
            computer.setLastSeenAt(Instant.now());
        });
    }

    @Transactional
    public ComputerCreatedResponseDTO rotateAgentToken(UUID computerId, User user) throws IOException {
        Computer computer = computerRepository.findByIdAndOwnerUserId(computerId, user.getId())
                .orElseThrow(() -> new ObjectNotFound("Computer not found"));

        WebSocketSession activeSession = connectionRegistry.get(computerId);
        if (activeSession != null && activeSession.isOpen()) {
            activeSession.close(CloseStatus.POLICY_VIOLATION);
            connectionRegistry.remove(computerId, activeSession);
        }

        String rawToken = agentTokenService.generateToken();
        String tokenHash = agentTokenService.hashToken(rawToken);
        computer.setAgentTokenHash(tokenHash);
        return new ComputerCreatedResponseDTO(computer, rawToken);
    }

    /** Renames a computer. Only the owner can rename; others get not-found. */
    @Transactional
    public ComputerResponseDTO renameComputer(UUID computerId, User user,
                                              ComputerRenameRequestDTO request) {
        Computer computer = computerRepository.findByIdAndOwnerUserId(computerId, user.getId())
                .orElseThrow(() -> new ObjectNotFound("Computer not found"));
        computer.setNameComputer(request.nameComputer().trim());
        return new ComputerResponseDTO(computer, connectionRegistry.isOnline(computerId));
    }

    /**
     * Removes a computer registration. Only the owner can remove; the row
     * deletion revokes the agent token, and any live agent connection is
     * dropped immediately.
     */
    @Transactional
    public void deleteComputer(UUID computerId, User user) throws IOException {
        Computer computer = computerRepository.findByIdAndOwnerUserId(computerId, user.getId())
                .orElseThrow(() -> new ObjectNotFound("Computer not found"));

        WebSocketSession activeSession = connectionRegistry.get(computerId);
        if (activeSession != null) {
            connectionRegistry.remove(computerId, activeSession);
            if (activeSession.isOpen()) {
                activeSession.close(CloseStatus.POLICY_VIOLATION);
            }
        }

        // Transfer audit and session history reference the computer (FK),
        // so they go first, audit before sessions (it references both).
        fileTransferAuditRepository.deleteByComputerId(computerId);
        remoteSessionRepository.deleteByComputerId(computerId);
        computerRepository.delete(computer);
    }

    @Transactional
    public void updateUnattendedStatus(UUID computerId, boolean unattendedEnabled) {
        computerRepository.findById(computerId).ifPresent(computer -> computer.setUnattendedEnabled(unattendedEnabled));
    }

}
