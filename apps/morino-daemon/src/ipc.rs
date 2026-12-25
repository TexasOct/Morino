//! Authenticated daemon IPC: local token auth, business control lane,
//! named operation dispatch, domain observation streams and PTY binary output.
pub(crate) mod auth;
pub(crate) mod control;
pub(crate) mod dispatch;
pub(crate) mod outcome;
pub(crate) mod pty_lane;
pub(crate) mod streams;
pub(crate) mod unix;
