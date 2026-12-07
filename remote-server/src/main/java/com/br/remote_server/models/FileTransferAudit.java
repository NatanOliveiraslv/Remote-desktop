package com.br.remote_server.models;

import com.br.remote_server.enums.FileTransferDirection;
import com.br.remote_server.enums.FileTransferStatus;
import jakarta.persistence.*;
import lombok.*;
import org.springframework.data.annotation.CreatedDate;
import org.springframework.data.jpa.domain.support.AuditingEntityListener;

import java.time.Instant;
import java.util.UUID;

@Entity(name = "FileTransferAudit")
@Table(name = "file_transfer_audit")
@Getter 
@Setter 
@Builder 
@AllArgsConstructor 
@NoArgsConstructor 
@EqualsAndHashCode(onlyExplicitlyIncluded = true)
@EntityListeners(AuditingEntityListener.class)
public class FileTransferAudit {

    @Id
    @EqualsAndHashCode.Include
    @Column(nullable = false, unique = true)
    private UUID id; // mesmo transferId usado no protocolo

    @ManyToOne(optional = false)
    @JoinColumn(name = "remote_session_id", nullable = false)
    private RemoteSession remoteSession;

    @ManyToOne(optional = false)
    @JoinColumn(name = "user_id", nullable = false)
    private User user;

    @ManyToOne(optional = false)
    @JoinColumn(name = "computer_id", nullable = false)
    private Computer computer;

    @Enumerated(EnumType.STRING)
    @Column(nullable = false)
    private FileTransferDirection direction;

    @Column(name = "file_name", nullable = false, length = 255)
    private String fileName;

    @Column(name = "file_size_bytes", nullable = false)
    private Long fileSizeBytes;

    @Column(name = "sha256_hash", length = 64)
    private String sha256Hash;

    @Enumerated(EnumType.STRING)
    @Column(nullable = false)
    private FileTransferStatus status;

    @Column(name = "created_at", nullable = false, updatable = false)
    @CreatedDate
    private Instant createdAt;

    @Column(name = "completed_at")
    private Instant completedAt;
    
}
