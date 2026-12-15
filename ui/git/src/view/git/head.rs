//! What HEAD is, in one glance: branch, short id, upstream and divergence.
//! Pure projections of facts the reader already observed; nothing here reads Git.
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nsh_core::prelude::*;
use octarium_api::git::GitHead;
use octarium_i18n::format::SystemTimeZone;
use octarium_i18n::message::MessageId;

use super::{GitCopy, GitView, tr};

const SHORT_OID: usize = 8;

/// The live overview wins; the last observation stands in until it arrives.
pub(super) fn head_of(view: &GitView) -> Option<&GitHead> {
    view.displayed_status()
        .map(|status| &status.head)
        .or_else(|| view.snapshot.as_ref().map(|s| &s.value.status.head))
}

pub(super) fn short_oid(oid: &str) -> String {
    oid.chars().take(SHORT_OID).collect()
}

pub(super) fn title(model: Prop<GitView>, copy: GitCopy) -> String {
    model.with(|m| {
        head_of(m).map_or_else(String::new, |head| {
            head.branch
                .clone()
                .unwrap_or_else(|| tr(copy, MessageId::GitDetached))
        })
    })
}

/// `a1b2c3d4 · origin/main · ↑2 ↓1`, or `a1b2c3d4 · Local only` without an upstream.
pub(super) fn detail(model: Prop<GitView>, copy: GitCopy) -> String {
    model.with(|m| {
        let Some(head) = head_of(m) else {
            return String::new();
        };
        let mut parts = Vec::new();
        match &head.oid {
            Some(oid) => parts.push(short_oid(oid)),
            None => parts.push(tr(copy, MessageId::GitUnborn)),
        }
        match &head.upstream {
            Some(upstream) => {
                parts.push(upstream.clone());
                let mut divergence = Vec::new();
                if let Some(ahead) = head.ahead.filter(|n| *n > 0) {
                    divergence.push(format!("↑{ahead}"));
                }
                if let Some(behind) = head.behind.filter(|n| *n > 0) {
                    divergence.push(format!("↓{behind}"));
                }
                if !divergence.is_empty() {
                    parts.push(divergence.join(" "));
                }
            }
            None => parts.push(tr(copy, MessageId::GitLocalOnly)),
        }
        parts.join(" · ")
    })
}

pub(super) fn is_head(model: Prop<GitView>, oid: &str) -> bool {
    model.with(|m| head_of(m).and_then(|head| head.oid.as_deref()) == Some(oid))
}

/// `a1b2c3d4 · texas · 2 hours ago`.
pub(super) fn commit_meta(copy: GitCopy, oid: &str, author: &str, committed_at: i64) -> String {
    format!(
        "{} · {author} · {}",
        short_oid(oid),
        commit_time(copy, committed_at)
    )
}

pub(super) fn commit_time(copy: GitCopy, committed_at: i64) -> String {
    let offset = Duration::from_secs(committed_at.unsigned_abs());
    let instant = if committed_at < 0 {
        UNIX_EPOCH.checked_sub(offset)
    } else {
        UNIX_EPOCH.checked_add(offset)
    };
    instant.map_or_else(
        || tr(copy, MessageId::TimeUnavailable),
        |instant| {
            copy.with(|i18n| {
                i18n.borrow_mut()
                    .relative_time(instant, SystemTime::now(), &SystemTimeZone)
            })
        },
    )
}

pub(super) fn clean(model: Prop<GitView>) -> bool {
    model.with(|m| {
        m.displayed_status()
            .is_some_and(octarium_api::git::GitStatus::is_clean)
    })
}
