//! Public headless Git behavior, exercised against isolated real repositories.
#[path = "git_controller/controls.rs"]
mod controls;
#[path = "git_controller/diff.rs"]
mod diff;
#[path = "git_controller/filters.rs"]
mod filters;
#[path = "git_controller/observation.rs"]
mod observation;
#[path = "git_controller/onboarding.rs"]
mod onboarding;
#[path = "git_controller/safety.rs"]
mod safety;
#[path = "git_controller/support.rs"]
mod support;
#[path = "git_controller/worktrees.rs"]
mod worktrees;
