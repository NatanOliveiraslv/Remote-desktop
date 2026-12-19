//! Transferência de arquivos: remontagem de frames binários fragmentados,
//! verificação SHA-256 e nome de arquivo seguro.
//!
//! O bug histórico do agent Java era tratar cada fragmento do WebSocket
//! como um frame completo. Aqui a remontagem é explícita e testada: só
//! entrega o frame quando o fragmento final (`last`) chega.

use sha2::{Digest, Sha256};

/// Acumula fragmentos binários de uma mensagem WebSocket até o final.
#[derive(Debug, Default)]
pub struct BinaryFrameAssembler {
    buffer: Vec<u8>,
}

impl BinaryFrameAssembler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Alimenta um fragmento; retorna o frame completo no fragmento final.
    pub fn feed(&mut self, fragment: &[u8], last: bool) -> Option<Vec<u8>> {
        self.buffer.extend_from_slice(fragment);
        if last {
            Some(std::mem::take(&mut self.buffer))
        } else {
            None
        }
    }

    pub fn reset(&mut self) {
        self.buffer.clear();
    }
}

/// Frame de chunk de arquivo: 16 bytes de UUID da transferência + dados
/// (mesmo formato do protocolo atual).
pub fn split_chunk_frame(frame: &[u8]) -> Option<([u8; 16], &[u8])> {
    if frame.len() < 16 {
        return None;
    }
    let mut id = [0u8; 16];
    id.copy_from_slice(&frame[..16]);
    Some((id, &frame[16..]))
}

/// Recebe os chunks de um arquivo e verifica tamanho + SHA-256 no fim.
#[derive(Debug)]
pub struct IncomingFile {
    pub file_name: String,
    pub expected_size: u64,
    pub expected_sha256: String,
    data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileError {
    /// Chegaram mais bytes do que o declarado.
    SizeExceeded,
    /// Tamanho final diferente do declarado.
    Incomplete { received: u64, expected: u64 },
    /// SHA-256 não confere.
    HashMismatch,
    /// Nome de arquivo inseguro (path traversal etc.).
    UnsafeName,
}

impl IncomingFile {
    pub fn new(
        file_name: &str,
        expected_size: u64,
        expected_sha256: &str,
    ) -> Result<Self, FileError> {
        Ok(Self {
            file_name: safe_file_name(file_name)?,
            expected_size,
            expected_sha256: expected_sha256.to_ascii_lowercase(),
            data: Vec::new(),
        })
    }

    pub fn received(&self) -> u64 {
        self.data.len() as u64
    }

    pub fn progress_percent(&self) -> u8 {
        if self.expected_size == 0 {
            return 100;
        }
        ((self.received() * 100) / self.expected_size).min(100) as u8
    }

    pub fn push_chunk(&mut self, chunk: &[u8]) -> Result<(), FileError> {
        if self.received() + chunk.len() as u64 > self.expected_size {
            return Err(FileError::SizeExceeded);
        }
        self.data.extend_from_slice(chunk);
        Ok(())
    }

    /// Valida tamanho e hash; devolve os bytes prontos para salvar.
    pub fn finish(self) -> Result<Vec<u8>, FileError> {
        if self.received() != self.expected_size {
            return Err(FileError::Incomplete {
                received: self.received(),
                expected: self.expected_size,
            });
        }
        let digest = Sha256::digest(&self.data);
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        if hex != self.expected_sha256 {
            return Err(FileError::HashMismatch);
        }
        Ok(self.data)
    }
}

/// Aceita só o nome base, sem diretórios nem caracteres de caminho.
pub fn safe_file_name(name: &str) -> Result<String, FileError> {
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    if base.is_empty() || base == "." || base == ".." || base.contains('\0') {
        return Err(FileError::UnsafeName);
    }
    Ok(base.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha256_hex(data: &[u8]) -> String {
        Sha256::digest(data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    #[test]
    fn assembler_waits_for_last_fragment() {
        let mut assembler = BinaryFrameAssembler::new();
        assert_eq!(assembler.feed(b"abc", false), None);
        assert_eq!(assembler.feed(b"def", false), None);
        assert_eq!(assembler.feed(b"ghi", true), Some(b"abcdefghi".to_vec()));
        // Próxima mensagem começa limpa.
        assert_eq!(assembler.feed(b"x", true), Some(b"x".to_vec()));
    }

    #[test]
    fn chunk_frame_splits_uuid_header() {
        let mut frame = vec![7u8; 16];
        frame.extend_from_slice(b"dados");
        let (id, data) = split_chunk_frame(&frame).unwrap();
        assert_eq!(id, [7u8; 16]);
        assert_eq!(data, b"dados");
        assert!(split_chunk_frame(&[1, 2, 3]).is_none());
    }

    #[test]
    fn incoming_file_verifies_size_and_hash() {
        let content = b"conteudo do arquivo";
        let mut file =
            IncomingFile::new("teste.txt", content.len() as u64, &sha256_hex(content)).unwrap();
        file.push_chunk(&content[..5]).unwrap();
        assert!(file.progress_percent() < 100);
        file.push_chunk(&content[5..]).unwrap();
        assert_eq!(file.finish().unwrap(), content);
    }

    #[test]
    fn incoming_file_rejects_extra_bytes_and_bad_hash() {
        let mut file = IncomingFile::new("a.bin", 3, &sha256_hex(b"abc")).unwrap();
        assert_eq!(file.push_chunk(b"abcd"), Err(FileError::SizeExceeded));

        let mut file = IncomingFile::new("a.bin", 3, &sha256_hex(b"xyz")).unwrap();
        file.push_chunk(b"abc").unwrap();
        assert_eq!(file.finish(), Err(FileError::HashMismatch));
    }

    #[test]
    fn safe_file_name_blocks_traversal() {
        assert_eq!(safe_file_name("../../etc/passwd").unwrap(), "passwd");
        assert_eq!(safe_file_name("C:\\Windows\\evil.exe").unwrap(), "evil.exe");
        assert_eq!(safe_file_name("relatorio.pdf").unwrap(), "relatorio.pdf");
        assert_eq!(safe_file_name(".."), Err(FileError::UnsafeName));
        assert_eq!(safe_file_name(""), Err(FileError::UnsafeName));
    }
}
