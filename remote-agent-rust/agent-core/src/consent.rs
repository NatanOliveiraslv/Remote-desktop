//! Regras de consentimento e PIN — mesmas do agent Java
//! (`SessionSecurityGuard`): hash SHA-256 hex do PIN, comparação em tempo
//! constante, acesso sem aprovação só com PIN definido e correto.

use sha2::{Digest, Sha256};

/// SHA-256 hex minúsculo do PIN (idêntico ao `hashPin` do Java, para o
/// hash salvo nas configurações continuar válido após a migração).
pub fn hash_pin(raw_pin: &str) -> String {
    let digest = Sha256::digest(raw_pin.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsentDecision {
    /// Aceitar sem perguntar (acesso sem aprovação com PIN correto).
    AcceptUnattended,
    /// Perguntar ao usuário local (diálogo de consentimento).
    AskUser,
    /// Recusar direto (PIN informado incorreto).
    Reject,
}

/// Decide o que fazer com um pedido de conexão.
pub fn decide(
    unattended_enabled: bool,
    stored_pin_hash: Option<&str>,
    provided_pin: Option<&str>,
) -> ConsentDecision {
    if !unattended_enabled {
        return ConsentDecision::AskUser;
    }
    // Sem PIN definido não existe acesso sem aprovação (regra do Natan:
    // ligar o toggle exige definir PIN; se mesmo assim não houver, pergunta).
    let Some(stored) = stored_pin_hash.filter(|h| !h.is_empty()) else {
        return ConsentDecision::AskUser;
    };
    match provided_pin {
        Some(pin) if constant_time_eq(hash_pin(pin).as_bytes(), stored.as_bytes()) => {
            ConsentDecision::AcceptUnattended
        }
        Some(_) => ConsentDecision::Reject,
        None => ConsentDecision::AskUser,
    }
}

/// PIN válido para definir: 4 a 8 dígitos (mesma regra da tela do Java).
pub fn is_valid_pin_format(pin: &str) -> bool {
    (4..=8).contains(&pin.len()) && pin.chars().all(|c| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_pin_is_sha256_hex() {
        // SHA-256 de "1234"
        assert_eq!(
            hash_pin("1234"),
            "03ac674216f3e15c761ee1a5e255f067953623c8b388b4459e13f978d7c846f4"
        );
    }

    #[test]
    fn unattended_with_correct_pin_accepts() {
        let hash = hash_pin("4321");
        assert_eq!(
            decide(true, Some(&hash), Some("4321")),
            ConsentDecision::AcceptUnattended
        );
    }

    #[test]
    fn unattended_with_wrong_pin_rejects() {
        let hash = hash_pin("4321");
        assert_eq!(
            decide(true, Some(&hash), Some("0000")),
            ConsentDecision::Reject
        );
    }

    #[test]
    fn without_unattended_always_asks() {
        let hash = hash_pin("4321");
        assert_eq!(
            decide(false, Some(&hash), Some("4321")),
            ConsentDecision::AskUser
        );
    }

    #[test]
    fn unattended_without_pin_defined_asks() {
        assert_eq!(decide(true, None, Some("4321")), ConsentDecision::AskUser);
        assert_eq!(
            decide(true, Some(""), Some("4321")),
            ConsentDecision::AskUser
        );
    }

    #[test]
    fn pin_format_rules() {
        assert!(is_valid_pin_format("1234"));
        assert!(is_valid_pin_format("12345678"));
        assert!(!is_valid_pin_format("123"));
        assert!(!is_valid_pin_format("123456789"));
        assert!(!is_valid_pin_format("12a4"));
    }
}
