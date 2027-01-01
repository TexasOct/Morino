//! Host-agnostic multi-host notification aggregation, delivery policy, and click routing.

pub(crate) mod model;
pub(crate) mod policy;
pub(crate) mod push;
pub(crate) mod router;

#[cfg(test)]
mod tests;
