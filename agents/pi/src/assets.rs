//! Embedded Pi-only ECMAScript modules. Repository tools consume
//! the same canonical files; installed/runtime asset basenames remain stable.

pub(crate) const OFFLINE_SETTINGS: &str = include_str!("../assets/offline-settings.mjs");

pub(crate) const BRIDGE_ENTRY: &str = "app-bridge.mjs";

/// One inventory drives both materialization and cleanup of the process lease.
/// Extensions resolve only owned sibling modules, never a producer's internals.
pub(crate) const BRIDGE: &[(&str, &[u8])] = &[
    ("liveness.mjs", include_bytes!("../assets/liveness.mjs")),
    (
        "morino-tools.mjs",
        include_bytes!("../assets/morino-tools.mjs"),
    ),
    (
        "subagents_bridge.mjs",
        include_bytes!("../assets/subagents_bridge.mjs"),
    ),
    (
        "subagents-registration.mjs",
        include_bytes!("../assets/subagents-registration.mjs"),
    ),
    (
        "observer-parent.mjs",
        include_bytes!("../assets/observer-parent.mjs"),
    ),
    (
        "observer-child.mjs",
        include_bytes!("../assets/observer-child.mjs"),
    ),
    (BRIDGE_ENTRY, include_bytes!("../assets/app-bridge.mjs")),
];
