//! Client-owned local persistence adapters.
//!
//! General workspace/presentation persistence lives in `octarium-ui-store` and
//! `octarium-ui-settings`; this layer owns only the client preference seed/open
//! policy and the bounded V2 surface frame layout store.

pub(crate) mod layout;
pub(crate) mod preferences;
