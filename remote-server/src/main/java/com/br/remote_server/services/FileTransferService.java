package com.br.remote_server.services;

import java.time.Instant;
import java.util.UUID;

import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.stereotype.Service;

import com.br.remote_server.enums.FileTransferDirection;
import com.br.remote_server.enums.FileTransferStatus;
import com.br.remote_server.models.FileTransferAudit;
import com.br.remote_server.models.RemoteSession;
import com.br.remote_server.repositorys.FileTransferAuditRepository;
import com.br.remote_server.repositorys.RemoteSessionRepository;

import jakarta.transaction.Transactional;

@Service
public class FileTransferService {
    
    @Autowired
    private FileTransferAuditRepository auditRepository;

    @Autowired
    private RemoteSessionRepository remoteSessionRepository;

    @Transactional
    public void recordRequest(
            UUID transferId,
            UUID remoteSessionId,
            FileTransferDirection direction,
            String fileName,
            long fileSizeBytes,
            String sha256Hash) {

        RemoteSession session = remoteSessionRepository.findById(remoteSessionId).orElseThrow(() -> new IllegalArgumentException("Remote session not found: " + remoteSessionId));

        FileTransferAudit audit = FileTransferAudit.builder()
                .id(transferId)
                .remoteSession(session)
                .user(session.getUserAccessing())
                .computer(session.getComputer())
                .direction(direction)
                .fileName(fileName)
                .fileSizeBytes(fileSizeBytes)
                .sha256Hash(sha256Hash)
                .status(FileTransferStatus.REQUESTED)
                .build();

        auditRepository.save(audit);
    }

    @Transactional
    public void updateStatus(UUID transferId, FileTransferStatus status, String finalSha256Hash) {
        auditRepository.findById(transferId).ifPresent(audit -> {
            audit.setStatus(status);
            if (finalSha256Hash != null && !finalSha256Hash.isBlank()) {
                audit.setSha256Hash(finalSha256Hash);
            }
            if (status == FileTransferStatus.COMPLETED
                    || status == FileTransferStatus.REJECTED
                    || status == FileTransferStatus.CANCELLED
                    || status == FileTransferStatus.FAILED) {
                audit.setCompletedAt(Instant.now());
            }
        });
    }

}
