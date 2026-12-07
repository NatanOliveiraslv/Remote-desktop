package com.br.remote_server.infra.security;

import org.junit.jupiter.api.Test;

import static org.junit.jupiter.api.Assertions.*;

class FileTransferValidatorTest {

    private final FileTransferValidator validator = new FileTransferValidator();

    @Test
    void rejectsMaliciousFileNames() {
        assertFalse(validator.isValidFileName(null));
        assertFalse(validator.isValidFileName(""));
        assertFalse(validator.isValidFileName("   "));
        assertFalse(validator.isValidFileName("."));
        assertFalse(validator.isValidFileName(".."));
        assertFalse(validator.isValidFileName("../secret.txt"));
        assertFalse(validator.isValidFileName("..\\..\\Windows\\System32\\cmd.exe"));
        assertFalse(validator.isValidFileName("subdir/file.txt"));
        assertFalse(validator.isValidFileName("subdir\\file.txt"));
        assertFalse(validator.isValidFileName("image.png\0.exe"));
        assertFalse(validator.isValidFileName("line\nbreak.txt"));
        assertFalse(validator.isValidFileName("a".repeat(FileTransferValidator.MAX_FILENAME_LENGTH + 1)));
    }

    @Test
    void acceptsValidFileNamesIncludingAnyExtension() {
        assertTrue(validator.isValidFileName("documento.pdf"));
        assertTrue(validator.isValidFileName("relatório final 2026.xlsx"));
        assertTrue(validator.isValidFileName("instalador.exe"));
        assertTrue(validator.isValidFileName("backup.tar.gz"));
    }

    @Test
    void validatesFileSizeAndChunkBounds() {
        assertFalse(validator.isValidFileSize(0));
        assertFalse(validator.isValidFileSize(-100));
        assertTrue(validator.isValidFileSize(1));
        assertTrue(validator.isValidFileSize(5_000_000_000L)); // 5 GB permitido

        assertFalse(validator.isValidChunkSize(0));
        assertFalse(validator.isValidChunkSize(-1));
        assertFalse(validator.isValidChunkSize(FileTransferValidator.MAX_CHUNK_SIZE_BYTES + 1));
        assertTrue(validator.isValidChunkSize(1));
        assertTrue(validator.isValidChunkSize(FileTransferValidator.MAX_CHUNK_SIZE_BYTES));
    }
}
