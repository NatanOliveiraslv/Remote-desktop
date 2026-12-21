package com.br.remote_server.infra.security;

import org.springframework.stereotype.Component;

@Component
public class FileTransferValidator {
    
    public static final int MAX_CHUNK_SIZE_BYTES = 256 * 1024; // 256 KB por chunk
    public static final int MAX_FILENAME_LENGTH = 255;

    public boolean isValidFileName(String fileName) {
        if (fileName == null || fileName.isBlank() || fileName.length() > MAX_FILENAME_LENGTH) {
            return false;
        }

        // Impede null bytes, barras e path traversal (../ ou ..\)
        if (fileName.indexOf('\0') >= 0 
                || fileName.contains("/") 
                || fileName.contains("\\") 
                || fileName.contains("..")) {
            return false;
        }
        // Impede nomes especiais "." ou ".." ou caracteres de controle
        if (fileName.equals(".") || fileName.equals("..")) {
            return false;
        }
        for (int i = 0; i < fileName.length(); i++) {
            if (Character.isISOControl(fileName.charAt(i))) {
                return false;
            }
        }
        return true;
    }

    public boolean isValidFileSize(long fileSize) {
        return fileSize > 0;
    }

    public boolean isValidChunkSize(int chunkLength) {
        return chunkLength > 0 && chunkLength <= MAX_CHUNK_SIZE_BYTES;
    }
    
}
