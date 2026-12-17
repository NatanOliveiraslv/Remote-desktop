package com.br.remote_server.services;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.when;

import java.io.IOException;
import java.util.Optional;
import java.util.UUID;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.InjectMocks;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.web.socket.CloseStatus;
import org.springframework.web.socket.WebSocketSession;

import com.br.remote_server.dtos.computers.ComputerRenameRequestDTO;
import com.br.remote_server.dtos.computers.ComputerResponseDTO;
import com.br.remote_server.exceptions.ObjectNotFound;
import com.br.remote_server.infra.security.AgentTokenService;
import com.br.remote_server.models.Computer;
import com.br.remote_server.models.User;
import com.br.remote_server.repositorys.ComputerRepository;
import com.br.remote_server.repositorys.FileTransferAuditRepository;
import com.br.remote_server.repositorys.RemoteSessionRepository;
import com.br.remote_server.websocket.registry.ComputerConnectionRegistry;

/**
 * Issue #21 (server): rename and delete are owner-only; deleting drops the
 * live agent connection and removes the registration (revoking its token).
 */
@ExtendWith(MockitoExtension.class)
class ComputerServiceManagementTest {

    @Mock
    private ComputerRepository computerRepository;
    @Mock
    private ComputerConnectionRegistry connectionRegistry;
    @Mock
    private AgentTokenService agentTokenService;
    @Mock
    private RemoteSessionRepository remoteSessionRepository;
    @Mock
    private FileTransferAuditRepository fileTransferAuditRepository;

    @InjectMocks
    private ComputerService computerService;

    private final UUID computerId = UUID.randomUUID();
    private final UUID ownerId = UUID.randomUUID();

    private User owner() {
        User user = mock(User.class);
        when(user.getId()).thenReturn(ownerId);
        return user;
    }

    private Computer computer() {
        Computer computer = new Computer();
        computer.setId(computerId);
        computer.setNameComputer("PC antigo");
        computer.setOperatingSystem("Windows 10");
        computer.setAgentVersion("1.0.0");
        return computer;
    }

    @Test
    void renameUpdatesNameForOwner() {
        Computer computer = computer();
        when(computerRepository.findByIdAndOwnerUserId(computerId, ownerId))
                .thenReturn(Optional.of(computer));
        when(connectionRegistry.isOnline(computerId)).thenReturn(true);

        ComputerResponseDTO response = computerService.renameComputer(
                computerId, owner(), new ComputerRenameRequestDTO("  PC do quarto  "));

        assertEquals("PC do quarto", computer.getNameComputer());
        assertEquals("PC do quarto", response.nameComputer());
        assertEquals(true, response.online());
    }

    @Test
    void renameRejectsNonOwner() {
        when(computerRepository.findByIdAndOwnerUserId(computerId, ownerId))
                .thenReturn(Optional.empty());

        assertThrows(ObjectNotFound.class, () -> computerService.renameComputer(
                computerId, owner(), new ComputerRenameRequestDTO("Novo nome")));
    }

    @Test
    void deleteDropsConnectionAndRemovesRegistration() throws IOException {
        Computer computer = computer();
        WebSocketSession session = mock(WebSocketSession.class);
        when(computerRepository.findByIdAndOwnerUserId(computerId, ownerId))
                .thenReturn(Optional.of(computer));
        when(connectionRegistry.get(computerId)).thenReturn(session);
        when(session.isOpen()).thenReturn(true);

        computerService.deleteComputer(computerId, owner());

        verify(connectionRegistry).remove(computerId, session);
        verify(session).close(CloseStatus.POLICY_VIOLATION);
        verify(fileTransferAuditRepository).deleteByComputerId(computerId);
        verify(remoteSessionRepository).deleteByComputerId(computerId);
        verify(computerRepository).delete(computer);
    }

    @Test
    void deleteRejectsNonOwnerAndKeepsRegistration() {
        when(computerRepository.findByIdAndOwnerUserId(computerId, ownerId))
                .thenReturn(Optional.empty());

        assertThrows(ObjectNotFound.class,
                () -> computerService.deleteComputer(computerId, owner()));
        verify(computerRepository, never()).delete(org.mockito.ArgumentMatchers.any());
    }
}
