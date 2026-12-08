//! Owned informational display facts. No producer schema or control authority.

#[cfg(test)]
mod tests;
#[allow(
    unused_imports,
    reason = "wire DTO aliases used by wire structs and tests"
)]
pub(crate) use octarium_domain::session::message::{
    MessageNotice as WireMessageNotice, MessageNoticeFact as WireMessageNoticeFact,
    MessageNoticeKind as WireMessageNoticeKind, MessageNoticeOutcome as WireMessageNoticeOutcome,
    SupervisorNotice as WireSupervisorNotice, SupervisorNoticeReason as WireSupervisorNoticeReason,
};
