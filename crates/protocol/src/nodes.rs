//! Execution nodes added without a manager address. Beacon carries TLS
//! between the node and its manager, ending on the manager's node certificate,
//! which the node pins from its install command.

/// The pin of a DER certificate: its SHA-256 digest in lowercase hex.
pub fn certificate_pin(der: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, der)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn valid_pin(pin: &str) -> bool {
    pin.len() == 64
        && pin
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_are_lowercase_sha256_hex() {
        let pin = certificate_pin(b"certificate");
        assert!(valid_pin(&pin));
        assert!(!valid_pin(&pin.to_ascii_uppercase()));
        assert!(!valid_pin(&pin[1..]));
    }
}
