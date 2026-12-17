//! Client-owned local persistence adapters.
//!
//! General workspace/presentation persistence lives in `octarium-ui-store` and
//! `octarium-ui-settings`; this layer owns only the client preference seed/open
//! policy, the bounded V2 surface frame layout store, and local shell
//! presentation state.

pub(crate) mod layout;
pub(crate) mod preferences;
pub(crate) mod shell;
