package com.br.remote_server.repositorys;

import java.util.UUID;

import org.springframework.data.jpa.repository.JpaRepository;
import org.springframework.stereotype.Repository;

import com.br.remote_server.models.FileTransferAudit;

@Repository 
public interface FileTransferAuditRepository extends JpaRepository<FileTransferAudit, UUID> {

    /** Removes the transfer audit of a computer being deleted (FK). */
    long deleteByComputerId(UUID computerId);
}
