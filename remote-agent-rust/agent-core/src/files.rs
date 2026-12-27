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

/// Frame de chunk com offset (negociado via `chunkOffset` no
/// REQUEST/ACCEPT): 16 bytes de UUID + 8 bytes big-endian com a
/// posição dos dados no arquivo + dados. O offset torna a
/// transferência idempotente: chunk repetido após reconexão (mesmo
/// transferId, stream retomado) é ignorado em vez de duplicar bytes
/// e corromper o arquivo, e lacuna é detectada na hora.
pub fn split_chunk_frame_with_offset(frame: &[u8]) -> Option<([u8; 16], u64, &[u8])> {
    if frame.len() < 24 {
        return None;
    }
    let mut id = [0u8; 16];
    id.copy_from_slice(&frame[..16]);
    let mut offset = [0u8; 8];
    offset.copy_from_slice(&frame[16..24]);
    Some((id, u64::from_be_bytes(offset), &frame[24..]))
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

/// Tamanho do chunk binário e ritmo de envio. Chunk de 256 KB com
/// pausa curta entre envios: a vazão real é limitada pelo canal/
/// rede (backpressure), não por ritmo fixo baixo como antes
/// (64 KB a cada 22 ms ≈ 2,9 MB/s).
pub const CHUNK_SIZE_BYTES: usize = 256 * 1024;
pub const CHUNK_PACE_MS: u64 = 5;

/// Monta o frame binário de um chunk: [16 bytes UUID][dados].
pub fn chunk_frame(transfer_id: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(16 + data.len());
    frame.extend_from_slice(transfer_id);
    frame.extend_from_slice(data);
    frame
}

/// Monta o frame binário de um chunk com offset:
/// [16 bytes UUID][8 bytes offset big-endian][dados].
pub fn chunk_frame_with_offset(transfer_id: &[u8; 16], offset: u64, data: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(24 + data.len());
    frame.extend_from_slice(transfer_id);
    frame.extend_from_slice(&offset.to_be_bytes());
    frame.extend_from_slice(data);
    frame
}

/// SHA-256 incremental para o envio: o hash é calculado chunk a
/// chunk durante o stream e segue no FILE_TRANSFER_COMPLETE, sem
/// ler/hashar o arquivo inteiro antes do pedido de transferência.
pub struct FileHasher {
    inner: Sha256,
}

impl Default for FileHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl FileHasher {
    pub fn new() -> Self {
        Self {
            inner: Sha256::new(),
        }
    }

    pub fn update(&mut self, data: &[u8]) {
        self.inner.update(data);
    }

    pub fn finalize_hex(self) -> String {
        self.inner
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

/// SHA-256 em hexadecimal minúsculo (formato do protocolo).
pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Validação de nome igual à do agent Java: sem separadores, sem `..`,
/// sem controles, até 255 caracteres. (Mais estrita que `safe_file_name`,
/// que só extrai o nome base.)
pub fn is_valid_file_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.chars().count() <= 255
        && name != "."
        && !name.contains("..")
        && !name.contains(['/', '\\', '\0'])
        && !name.chars().any(|c| c.is_control())
}

/// Mensagens de controle do canal de arquivos (JSON, mesmo protocolo
/// do Java/client — o client web não muda).
#[derive(Debug, Clone, PartialEq)]
pub enum FileMessage {
    ChannelReady,
    Request {
        transfer_id: String,
        file_name: String,
        file_size: u64,
        sha256: String,
        /// Remetente sabe mandar chunks com offset (retomada
        /// idempotente após reconexão, mesmo transferId).
        chunk_offset: bool,
    },
    Accept {
        transfer_id: String,
        /// Bytes que o receptor já tem (retomada sem reenviar o
        /// arquivo inteiro nem pedir consentimento de novo).
        received_bytes: u64,
        chunk_offset: bool,
    },
    Reject {
        transfer_id: String,
        reason: Option<String>,
    },
    Cancel {
        transfer_id: String,
    },
    Complete {
        transfer_id: String,
        /// Hash final calculado durante o stream (vazio em peers
        /// antigos, que mandavam o hash já no REQUEST).
        sha256: String,
    },
    Error {
        message: String,
    },
    Unknown,
}

pub fn parse_file_message(json: &str) -> Option<FileMessage> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let transfer_id = value
        .get("transferId")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    Some(match value.get("type").and_then(|v| v.as_str())? {
        "FILE_CHANNEL_READY" => FileMessage::ChannelReady,
        "FILE_TRANSFER_REQUEST" => FileMessage::Request {
            transfer_id,
            file_name: value
                .get("fileName")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            file_size: value.get("fileSize").and_then(|v| v.as_u64()).unwrap_or(0),
            sha256: value
                .get("sha256")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            chunk_offset: value
                .get("chunkOffset")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        },
        "FILE_TRANSFER_ACCEPT" => FileMessage::Accept {
            transfer_id,
            received_bytes: value
                .get("receivedBytes")
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
            chunk_offset: value
                .get("chunkOffset")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        },
        "FILE_TRANSFER_REJECT" => FileMessage::Reject {
            transfer_id,
            reason: value
                .get("reason")
                .and_then(|v| v.as_str())
                .map(str::to_string),
        },
        "FILE_TRANSFER_CANCEL" => FileMessage::Cancel { transfer_id },
        "FILE_TRANSFER_COMPLETE" => FileMessage::Complete {
            transfer_id,
            sha256: value
                .get("sha256")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
        },
        "ERROR" => FileMessage::Error {
            message: value
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
        },
        _ => FileMessage::Unknown,
    })
}

/// Serializa uma mensagem de controle que o agent envia no canal.
pub fn file_message_json(fields: &[(&str, serde_json::Value)]) -> String {
    let mut map = serde_json::Map::new();
    for (key, value) in fields {
        map.insert(key.to_string(), value.clone());
    }
    serde_json::Value::Object(map).to_string()
}

/// Recebe um arquivo gravando em `.part` no destino (como o Java, sem
/// segurar o arquivo inteiro na memória) e só promove ao nome final
/// depois de conferir tamanho + SHA-256.
pub struct IncomingFileWriter {
    pub file_name: String,
    pub expected_size: u64,
    expected_sha256: String,
    temp_path: std::path::PathBuf,
    destination_dir: std::path::PathBuf,
    out: Option<std::io::BufWriter<std::fs::File>>,
    hasher: Sha256,
    received: u64,
}

impl IncomingFileWriter {
    pub fn new(
        transfer_id: &str,
        file_name: &str,
        expected_size: u64,
        expected_sha256: &str,
        destination_dir: &std::path::Path,
    ) -> std::io::Result<Self> {
        if !is_valid_file_name(file_name) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "nome de arquivo inseguro",
            ));
        }
        std::fs::create_dir_all(destination_dir)?;
        let temp_path = destination_dir.join(format!(".{transfer_id}.part"));
        let file = std::fs::File::create(&temp_path)?;
        Ok(Self {
            file_name: file_name.to_string(),
            expected_size,
            expected_sha256: expected_sha256.trim().to_ascii_lowercase(),
            temp_path,
            destination_dir: destination_dir.to_path_buf(),
            out: Some(std::io::BufWriter::new(file)),
            hasher: Sha256::new(),
            received: 0,
        })
    }

    pub fn received(&self) -> u64 {
        self.received
    }

    pub fn progress_percent(&self) -> u8 {
        if self.expected_size == 0 {
            return 100;
        }
        ((self.received * 100) / self.expected_size).min(100) as u8
    }

    pub fn write_chunk(&mut self, chunk: &[u8]) -> std::io::Result<()> {
        self.write_chunk_at(self.received, chunk).map(|_| ())
    }

    /// Grava um chunk sabendo a posição dele no arquivo
    /// (idempotência da retomada após reconexão):
    /// - chunk inteiro já recebido (repetido): ignora, retorna
    ///   `Ok(false)`;
    /// - chunk parcialmente repetido: grava só o sufixo novo;
    /// - chunk à frente do que já chegou (lacuna): erro
    ///   `InvalidData` com "lacuna" na mensagem — quem chama pede
    ///   a retomada a partir de `received()` em vez de cancelar.
    /// Retorna `Ok(true)` se algum byte novo foi gravado.
    pub fn write_chunk_at(&mut self, offset: u64, chunk: &[u8]) -> std::io::Result<bool> {
        use std::io::Write;
        let end = offset + chunk.len() as u64;
        if end <= self.received {
            return Ok(false);
        }
        if offset > self.received {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "lacuna na transferência: chunk em {offset}, recebidos {}",
                    self.received
                ),
            ));
        }
        if end > self.expected_size {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "bytes recebidos excedem o tamanho declarado",
            ));
        }
        let skip = (self.received - offset) as usize;
        let fresh = &chunk[skip..];
        let out = self.out.as_mut().expect("writer aberto");
        out.write_all(fresh)?;
        self.hasher.update(fresh);
        self.received += fresh.len() as u64;
        Ok(true)
    }

    /// Confere tamanho + SHA-256 e move o `.part` pro nome final
    /// (sem sobrescrever: "nome (1).ext", como o Java). O hash
    /// esperado pode ter vindo no REQUEST (peer antigo) ou chegar
    /// agora no COMPLETE (`final_sha256`, calculado durante o
    /// stream); sem nenhum dos dois, a verificação falha.
    pub fn finish_and_verify(self) -> Result<std::path::PathBuf, String> {
        self.finish_and_verify_with("")
    }

    pub fn finish_and_verify_with(
        mut self,
        final_sha256: &str,
    ) -> Result<std::path::PathBuf, String> {
        let final_sha256 = final_sha256.trim().to_ascii_lowercase();
        if !final_sha256.is_empty() {
            self.expected_sha256 = final_sha256;
        }
        use std::io::Write;
        if let Some(mut out) = self.out.take() {
            out.flush().map_err(|e| e.to_string())?;
        }
        if self.received != self.expected_size {
            let _ = std::fs::remove_file(&self.temp_path);
            return Err(format!(
                "arquivo incompleto: {} de {} bytes",
                self.received, self.expected_size
            ));
        }
        let actual: String = self
            .hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if self.expected_sha256.is_empty() {
            let _ = std::fs::remove_file(&self.temp_path);
            return Err("SHA-256 não informado".to_string());
        }
        if actual != self.expected_sha256 {
            let _ = std::fs::remove_file(&self.temp_path);
            return Err("SHA-256 não confere".to_string());
        }
        let final_path = unique_path(&self.destination_dir, &self.file_name);
        std::fs::rename(&self.temp_path, &final_path).map_err(|e| e.to_string())?;
        Ok(final_path)
    }

    /// Descarta o parcial (cancelamento/erro).
    pub fn cleanup_failed(mut self) {
        self.out.take();
        let _ = std::fs::remove_file(&self.temp_path);
    }
}

/// Primeiro nome livre no destino: "arquivo.ext", "arquivo (1).ext", …
pub fn unique_path(dir: &std::path::Path, file_name: &str) -> std::path::PathBuf {
    let candidate = dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }
    let (base, ext) = match file_name.rfind('.') {
        Some(dot) if dot > 0 => (&file_name[..dot], &file_name[dot..]),
        _ => (file_name, ""),
    };
    let mut counter = 1;
    loop {
        let candidate = dir.join(format!("{base} ({counter}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
        counter += 1;
    }
}

#[cfg(test)]
mod transfer_tests {
    use super::*;

    #[test]
    fn chunk_frame_round_trip() {
        let id = [9u8; 16];
        let frame = chunk_frame(&id, b"chunk");
        let (parsed_id, data) = split_chunk_frame(&frame).unwrap();
        assert_eq!(parsed_id, id);
        assert_eq!(data, b"chunk");
    }

    #[test]
    fn valid_file_name_matches_java_rules() {
        assert!(is_valid_file_name("relatorio.pdf"));
        assert!(!is_valid_file_name("../evil.exe"));
        assert!(!is_valid_file_name("pasta/arquivo.txt"));
        assert!(!is_valid_file_name("pasta\\arquivo.txt"));
        assert!(!is_valid_file_name(""));
        assert!(!is_valid_file_name("."));
    }

    #[test]
    fn parses_file_messages() {
        let msg = parse_file_message(
            r#"{"type":"FILE_TRANSFER_REQUEST","transferId":"abc","fileName":"a.zip","fileSize":123,"sha256":"ff"}"#,
        )
        .unwrap();
        assert_eq!(
            msg,
            FileMessage::Request {
                transfer_id: "abc".into(),
                file_name: "a.zip".into(),
                file_size: 123,
                sha256: "ff".into(),
                chunk_offset: false,
            }
        );
        assert_eq!(
            parse_file_message(r#"{"type":"FILE_CHANNEL_READY"}"#),
            Some(FileMessage::ChannelReady)
        );
        assert_eq!(parse_file_message("não é json"), None);
        // Retomada idempotente: chunkOffset no REQUEST e
        // receivedBytes/chunkOffset no ACCEPT.
        assert_eq!(
            parse_file_message(
                r#"{"type":"FILE_TRANSFER_REQUEST","transferId":"abc","fileName":"a.zip","fileSize":123,"sha256":"","chunkOffset":true}"#
            ),
            Some(FileMessage::Request {
                transfer_id: "abc".into(),
                file_name: "a.zip".into(),
                file_size: 123,
                sha256: "".into(),
                chunk_offset: true,
            })
        );
        assert_eq!(
            parse_file_message(
                r#"{"type":"FILE_TRANSFER_ACCEPT","transferId":"abc","receivedBytes":42,"chunkOffset":true}"#
            ),
            Some(FileMessage::Accept {
                transfer_id: "abc".into(),
                received_bytes: 42,
                chunk_offset: true,
            })
        );
    }

    #[test]
    fn chunk_frame_with_offset_round_trip() {
        let id = [9u8; 16];
        let frame = chunk_frame_with_offset(&id, 262_144, b"chunk");
        let (parsed_id, offset, data) = split_chunk_frame_with_offset(&frame).unwrap();
        assert_eq!(parsed_id, id);
        assert_eq!(offset, 262_144);
        assert_eq!(data, b"chunk");
        assert!(split_chunk_frame_with_offset(&frame[..20]).is_none());
    }

    #[test]
    fn writer_write_chunk_at_is_idempotent() {
        let dir = std::env::temp_dir().join(format!("agent-files-test-offset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let content = b"0123456789abcdef";
        let mut writer =
            IncomingFileWriter::new("t6", "doc.txt", content.len() as u64, "", &dir).unwrap();
        assert!(writer.write_chunk_at(0, &content[..8]).unwrap());
        // Chunk repetido após reconexão: ignorado, sem duplicar.
        assert!(!writer.write_chunk_at(0, &content[..8]).unwrap());
        assert_eq!(writer.received(), 8);
        // Parcialmente repetido: grava só o sufixo novo.
        assert!(writer.write_chunk_at(4, &content[4..12]).unwrap());
        assert_eq!(writer.received(), 12);
        // Lacuna: erro identificável, nada gravado.
        let gap = writer.write_chunk_at(14, &content[14..]).unwrap_err();
        assert!(gap.to_string().contains("lacuna"));
        assert_eq!(writer.received(), 12);
        assert!(writer.write_chunk_at(12, &content[12..]).unwrap());
        let saved = writer.finish_and_verify_with(&sha256_hex(content)).unwrap();
        assert_eq!(std::fs::read(&saved).unwrap(), content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writer_saves_verified_file_without_overwriting() {
        let dir = std::env::temp_dir().join(format!("agent-files-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let content = b"conteudo final";
        let mut writer =
            IncomingFileWriter::new("t1", "doc.txt", content.len() as u64, &sha256_hex(content), &dir)
                .unwrap();
        writer.write_chunk(&content[..4]).unwrap();
        writer.write_chunk(&content[4..]).unwrap();
        let saved = writer.finish_and_verify().unwrap();
        assert_eq!(std::fs::read(&saved).unwrap(), content);

        // Segundo arquivo com o mesmo nome não sobrescreve o primeiro.
        let mut writer =
            IncomingFileWriter::new("t2", "doc.txt", content.len() as u64, &sha256_hex(content), &dir)
                .unwrap();
        writer.write_chunk(content).unwrap();
        let saved2 = writer.finish_and_verify().unwrap();
        assert_eq!(saved2.file_name().unwrap(), "doc (1).txt");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writer_verifies_hash_arriving_at_complete() {
        let dir = std::env::temp_dir().join(format!("agent-files-test-late-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let content = b"hash no complete";
        // REQUEST sem hash (peer novo): verificação usa o do COMPLETE.
        let mut writer =
            IncomingFileWriter::new("t4", "doc.txt", content.len() as u64, "", &dir).unwrap();
        writer.write_chunk(content).unwrap();
        let saved = writer.finish_and_verify_with(&sha256_hex(content)).unwrap();
        assert_eq!(std::fs::read(&saved).unwrap(), content);

        // Sem hash nenhum: falha e limpa o parcial.
        let mut writer =
            IncomingFileWriter::new("t5", "doc2.txt", content.len() as u64, "", &dir).unwrap();
        writer.write_chunk(content).unwrap();
        assert!(writer.finish_and_verify().is_err());
        assert!(!dir.join("doc2.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writer_rejects_bad_hash_and_cleans_partial() {
        let dir = std::env::temp_dir().join(format!("agent-files-test-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut writer =
            IncomingFileWriter::new("t3", "doc.txt", 3, &sha256_hex(b"xyz"), &dir).unwrap();
        writer.write_chunk(b"abc").unwrap();
        assert!(writer.finish_and_verify().is_err());
        assert!(!dir.join("doc.txt").exists());
        assert!(!dir.join(".t3.part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
