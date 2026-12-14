//! Unit-test helpers shared by the `message` and `catalog` test trees.

use std::collections::BTreeSet;

pub(crate) fn validate_keys(keys: &[&str]) -> Result<BTreeSet<String>, String> {
    if keys.is_empty() {
        return Err("empty message registry".into());
    }
    let mut unique = BTreeSet::new();
    for key in keys {
        if !key.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            || !key.split('-').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            })
        {
            return Err(format!("invalid semantic registry key: {key:?}"));
        }
        if !unique.insert((*key).to_owned()) {
            return Err(format!("duplicate registry key: {key}"));
        }
    }
    Ok(unique)
}
