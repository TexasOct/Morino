//! Product identity behind one ACP registration.
//!
//! ACP is product-neutral: the same client drives every server that speaks it.
//! A product owns only the native facts the neutral port does not carry — the
//! namespace of its opaque session locators, the store that process authority
//! is captured against, and the provenance stamped on discovered models and
//! commands. Launch defaults, display names and capabilities stay with the
//! registration that composes this descriptor.

use morino_agent_protocol::AutoApproveMode;

/// Static product descriptor for a host-enforced unrestricted approval mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoApproveSpec {
    pub value: &'static str,
    pub label: &'static str,
    pub description: Option<&'static str>,
    pub companion_mode: Option<&'static str>,
    pub restricted_modes: &'static [&'static str],
}

impl AutoApproveSpec {
    pub const fn new(value: &'static str, label: &'static str) -> Self {
        Self {
            value,
            label,
            description: None,
            companion_mode: None,
            restricted_modes: &[],
        }
    }

    pub const fn with_description(mut self, description: &'static str) -> Self {
        self.description = Some(description);
        self
    }

    pub const fn with_companion_mode(mut self, mode: &'static str) -> Self {
        self.companion_mode = Some(mode);
        self
    }

    pub const fn with_restricted_modes(mut self, modes: &'static [&'static str]) -> Self {
        self.restricted_modes = modes;
        self
    }

    pub fn into_mode(self) -> AutoApproveMode {
        let mut mode = AutoApproveMode::new(self.value, self.label)
            .with_restricted_modes(self.restricted_modes.iter().copied());
        if let Some(description) = self.description {
            mode = mode.with_description(description);
        }
        if let Some(companion) = self.companion_mode {
            mode = mode.with_companion_mode(companion);
        }
        mode
    }
}

/// One ACP-backed product as seen by discovery, storage and provenance.
#[derive(Clone, Copy, Debug)]
pub struct Product {
    key: &'static str,
    /// Product store below `$HOME`, e.g. `.codex`.
    home: &'static str,
    /// Documented variable that relocates `home`, when the product has one.
    home_variable: Option<&'static str>,
    /// Ambient variables whose values are part of captured process authority.
    /// Must name the executable search path, `HOME`, and any relocation
    /// variable so a later environment change cannot silently select another
    /// product store. The search path contributes its *resolved* command, not
    /// its own value: reinstalling a toolchain must not orphan stored locators.
    authority_environment: &'static [&'static str],
    /// Optional host-enforced unrestricted approval choice appended to the
    /// session's normal mode selector.
    auto_approve: Option<AutoApproveSpec>,
    /// True when the agent natively accepts another `session/prompt` while a
    /// turn is already running to steer that turn.
    prompt_steering: bool,
}

impl Product {
    pub const fn new(
        key: &'static str,
        home: &'static str,
        home_variable: Option<&'static str>,
        authority_environment: &'static [&'static str],
    ) -> Self {
        Self {
            key,
            home,
            home_variable,
            authority_environment,
            auto_approve: None,
            prompt_steering: false,
        }
    }

    pub const fn with_auto_approve(mut self, spec: AutoApproveSpec) -> Self {
        self.auto_approve = Some(spec);
        self
    }

    pub const fn with_prompt_steering(mut self) -> Self {
        self.prompt_steering = true;
        self
    }

    /// Native namespace and provenance identity. Registration must use the
    /// same value as its agent key.
    pub const fn key(&self) -> &'static str {
        self.key
    }

    pub const fn auto_approve_spec(&self) -> Option<AutoApproveSpec> {
        self.auto_approve
    }

    pub fn auto_approve_mode(&self) -> Option<AutoApproveMode> {
        self.auto_approve.map(AutoApproveSpec::into_mode)
    }

    pub const fn prompt_steering(&self) -> bool {
        self.prompt_steering
    }

    pub(super) const fn home(&self) -> &'static str {
        self.home
    }

    pub(super) const fn home_variable(&self) -> Option<&'static str> {
        self.home_variable
    }

    pub(super) const fn authority_environment(&self) -> &'static [&'static str] {
        self.authority_environment
    }
}
