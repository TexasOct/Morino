//! Headless, NSH-free client core: daemon IPC (`ipc`), client-owned
//! presentation and draft storage (`store`), and worker runtime (`runtime`).

pub mod ipc;
pub mod runtime;
pub mod store;
