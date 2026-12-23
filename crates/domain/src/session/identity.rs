use std::{
    fmt::{Display, Formatter},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub String);

impl SessionId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn new_provisional() -> Self {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        // ASLR gives each process a distinct address even when started in the same nanosecond.
        let salt = &SEQUENCE as *const AtomicU64 as usize;
        Self(format!("octarium-{salt:x}-{timestamp:x}-{sequence:x}"))
    }
}

impl Display for SessionId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::SessionId;

    #[test]
    fn provisional_session_ids_do_not_collide_during_rapid_creation() {
        let mut ids = HashSet::new();
        for _ in 0..10_000 {
            assert!(ids.insert(SessionId::new_provisional()));
        }
    }
}
