//! Best-effort process-start display metadata, never backend identity.
//! gethostname(3) may omit its NUL on truncation; never publish that prefix.

use octarium_protocol::ServerIdentity;
pub(super) fn hostname() -> Option<String> {
    let mut bytes = [0_u8; 256];
    // SAFETY: the buffer is writable for exactly the supplied byte length.
    let result = unsafe { libc::gethostname(bytes.as_mut_ptr().cast(), bytes.len()) };
    decode_hostname(result, &bytes)
}

fn decode_hostname(result: libc::c_int, bytes: &[u8]) -> Option<String> {
    if result != 0 {
        return None;
    }
    let end = bytes.iter().position(|byte| *byte == 0)?;
    let name = std::str::from_utf8(&bytes[..end]).ok()?.to_owned();
    ServerIdentity::validate_hostname(&name).ok()?;
    Some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostname_discovery_never_publishes_a_failed_or_truncated_prefix() {
        assert_eq!(decode_hostname(-1, b"host\0"), None);
        assert_eq!(decode_hostname(0, b"host"), None);
        assert_eq!(decode_hostname(0, b"\0"), None);
        assert_eq!(decode_hostname(0, b"host\n\0"), None);
        assert_eq!(decode_hostname(0, b" host\0"), None);
        assert_eq!(decode_hostname(0, &[255, 0]), None);
    }

    #[test]
    fn hostname_discovery_keeps_complete_utf8_and_exact_byte_bounds() {
        assert_eq!(
            decode_hostname(0, "工作机\0".as_bytes()),
            Some("工作机".into())
        );
        let mut limit = vec![b'a'; 255];
        limit.push(0);
        assert_eq!(decode_hostname(0, &limit), Some("a".repeat(255)));
        limit.insert(0, b'a');
        assert_eq!(decode_hostname(0, &limit), None);
    }
}
