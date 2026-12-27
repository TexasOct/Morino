//! Const conversion of ASCII PascalCase identifiers to Fluent keys.

const fn boundary(bytes: &[u8], index: usize) -> bool {
    index > 0
        && bytes[index].is_ascii_uppercase()
        && (bytes[index - 1].is_ascii_lowercase()
            || bytes[index - 1].is_ascii_digit()
            || (bytes[index - 1].is_ascii_uppercase()
                && index + 1 < bytes.len()
                && bytes[index + 1].is_ascii_lowercase()))
}

pub const fn len(name: &str) -> usize {
    let bytes = name.as_bytes();
    assert!(!bytes.is_empty(), "message identifier must be nonempty");
    assert!(
        bytes[0].is_ascii_uppercase(),
        "message identifier must start uppercase"
    );
    let mut length = bytes.len();
    let mut index = 0;
    while index < bytes.len() {
        assert!(
            bytes[index].is_ascii_alphanumeric(),
            "message identifier must be ASCII alphanumeric"
        );
        if boundary(bytes, index) {
            length += 1;
        }
        index += 1;
    }
    length
}

pub const fn bytes<const N: usize>(name: &str) -> [u8; N] {
    assert!(len(name) == N, "message key length mismatch");
    let bytes = name.as_bytes();
    let mut result = [0; N];
    let mut index = 0;
    let mut output = 0;
    while index < bytes.len() {
        if boundary(bytes, index) {
            result[output] = b'-';
            output += 1;
        }
        result[output] = bytes[index].to_ascii_lowercase();
        output += 1;
        index += 1;
    }
    result
}
