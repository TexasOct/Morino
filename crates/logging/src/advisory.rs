//! Optional bounded coalescing for recurrent advisory warnings, never terminal errors.
use std::{
    collections::{HashMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    time::{Duration, Instant},
};

use crate::{event::EventSpec, identity::LogContext};

const WINDOW: Duration = Duration::from_secs(10);
const MAX_KEYS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Key {
    event: usize,
    context: u64,
}

struct Window {
    spec: &'static EventSpec,
    context: LogContext,
    first: Instant,
    last: Instant,
    suppressed: u64,
}

pub(crate) struct Summary {
    pub(crate) spec: &'static EventSpec,
    pub(crate) context: LogContext,
    pub(crate) first: Instant,
    pub(crate) last: Instant,
    pub(crate) suppressed: u64,
}

#[derive(Default)]
pub(crate) struct Advisories {
    windows: HashMap<Key, Window>,
    pub(crate) overflow: u64,
}

impl Advisories {
    /// Returns true only for the first observation in an active window.
    pub(crate) fn admit(
        &mut self,
        spec: &'static EventSpec,
        context: &LogContext,
        now: Instant,
    ) -> bool {
        let mut hash = DefaultHasher::new();
        context.hash(&mut hash);
        let key = Key {
            event: std::ptr::from_ref(spec) as usize,
            context: hash.finish(),
        };
        if let Some(window) = self.windows.get_mut(&key) {
            window.suppressed += 1;
            window.last = now;
            return false;
        }
        if self.windows.len() >= MAX_KEYS {
            self.overflow += 1;
            return false;
        }
        self.windows.insert(
            key,
            Window {
                spec,
                context: context.clone(),
                first: now,
                last: now,
                suppressed: 0,
            },
        );
        true
    }

    pub(crate) fn drain(&mut self, now: Instant, all: bool) -> Vec<Summary> {
        let keys: Vec<_> = self
            .windows
            .iter()
            .filter(|(_, window)| all || now.saturating_duration_since(window.first) >= WINDOW)
            .map(|(key, _)| *key)
            .collect();
        keys.into_iter()
            .filter_map(|key| {
                let window = self.windows.remove(&key)?;
                (window.suppressed > 0).then_some(Summary {
                    spec: window.spec,
                    context: window.context,
                    first: window.first,
                    last: window.last,
                    suppressed: window.suppressed,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::Advisories;
    use crate::{
        event::{EventSpec, Level},
        identity::{Identities, IdentityKind, LogContext},
    };

    static WARN: EventSpec = EventSpec::new(
        "octarium::runtime",
        Level::Warn,
        "runtime.input.invalid",
        "Invalid input ignored",
        &[],
    )
    .with_advisory_limit();

    #[test]
    fn windows_use_clock_and_overflow_stays_bounded() {
        let mut limiter = Advisories::default();
        let now = Instant::now();
        let context = LogContext::new();
        assert!(limiter.admit(&WARN, &context, now));
        assert!(!limiter.admit(&WARN, &context, now + Duration::from_secs(1)));
        assert!(
            limiter
                .drain(now + Duration::from_secs(9), false)
                .is_empty()
        );
        let summaries = limiter.drain(now + Duration::from_secs(10), false);
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].suppressed, 1);
        assert!(limiter.admit(&WARN, &context, now + Duration::from_secs(11)));
        let ids = Identities::new([7; 32]);
        for index in 0..256 {
            let reference = ids
                .reference(IdentityKind::Session, None, &index.to_string())
                .unwrap();
            limiter.admit(
                &WARN,
                &LogContext::new().with_reference(IdentityKind::Session, reference),
                now,
            );
        }
        assert_eq!(limiter.overflow, 1);
    }
}
