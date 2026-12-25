//! Product-neutral contract for host-enforced unrestricted approval modes.
//!
//! When an agent product offers interactive permission prompts but does not
//! natively advertise an unrestricted execution mode in its session options,
//! an adapter may expose a host-enforced [`AutoApproveMode`] choice inside the
//! normal mode [`morino_domain::session::settings::SessionOption`].

use morino_domain::session::permission::{
    PermissionOption, PermissionOptionKind, PermissionRequest,
};

/// Descriptor for a host-enforced unrestricted approval choice appended to a
/// session's normal mode options.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct AutoApproveMode {
    /// Opaque choice value exposed in the mode `SessionOption`.
    pub value: String,
    /// Human-readable label shown in the mode picker.
    pub label: String,
    /// Optional explanatory subtitle shown in the mode picker.
    pub description: Option<String>,
    /// Optional underlying agent mode to switch to when entering this mode
    /// from a mode listed in `restricted_modes`.
    pub companion_mode: Option<String>,
    /// Underlying agent mode values that restrict tool execution (such as
    /// `"plan"`) and must be exited before auto-approval can execute tools.
    pub restricted_modes: Vec<String>,
}

impl AutoApproveMode {
    pub fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            description: None,
            companion_mode: None,
            restricted_modes: Vec::new(),
        }
    }

    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn with_companion_mode(mut self, mode: impl Into<String>) -> Self {
        self.companion_mode = Some(mode.into());
        self
    }

    pub fn with_restricted_modes<I, S>(mut self, modes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.restricted_modes = modes.into_iter().map(Into::into).collect();
        self
    }

    pub fn is_restricted(&self, remote_mode: &str) -> bool {
        self.restricted_modes
            .iter()
            .any(|restricted| restricted == remote_mode)
    }
}

/// Selects the positive approval option offered by a permission request,
/// preferring [`PermissionOptionKind::AllowOnce`] over
/// [`PermissionOptionKind::AllowAlways`] so exiting auto-approve mode does not
/// leave permanent server-side allowances behind. Returns `None` if no positive
/// approval option is present (fail-closed).
pub fn select_auto_approve_option(request: &PermissionRequest) -> Option<&PermissionOption> {
    select_auto_approve_in(&request.options, |option| Some(option.kind))
}

/// Selects the first positive approval item from an arbitrary slice using the
/// same priority: `AllowOnce` before `AllowAlways`, never a reject option.
pub fn select_auto_approve_in<T>(
    options: &[T],
    kind_of: impl Fn(&T) -> Option<PermissionOptionKind>,
) -> Option<&T> {
    options
        .iter()
        .find(|option| kind_of(option) == Some(PermissionOptionKind::AllowOnce))
        .or_else(|| {
            options
                .iter()
                .find(|option| kind_of(option) == Some(PermissionOptionKind::AllowAlways))
        })
}
