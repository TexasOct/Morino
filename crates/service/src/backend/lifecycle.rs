//! Session opening, close preparation, release and worker retirement.

pub(in crate::backend) mod admission;
mod close_ownership;
mod idle;
mod opening;
mod preparation;
mod release;
mod retirement;

#[cfg(test)]
pub(in crate::backend) use close_ownership::SESSION_CLOSE_PREPARATION_TTL;
pub(in crate::backend) use close_ownership::{is_session_close, revoked};
pub(in crate::backend) use opening::{
    ColdReadingState, OpeningState, retain_query_outcome, session_error,
};
pub(in crate::backend) use preparation::PreparationAdmission;
pub(in crate::backend) use release::{ReleaseState, SessionCapture};
pub(in crate::backend) use retirement::{Admission, closed, lock_error};
