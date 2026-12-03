//! Canonical resource identity and placement; navigation is not resource close.
use std::collections::HashMap;

use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_domain::workspace::WorkspaceFileId;
use octarium_ui_surface::dock::tiling::LeafId;

use super::item::PaneItem;
use crate::nsh::window::closing::CloseCapture;

impl Placements {
    /// Shared exact-leaf fence for fresh captures and later confirmation.
    pub(crate) fn owns_capture(&self, capture: &CloseCapture) -> bool {
        capture
            .background
            .iter()
            .all(|resource| self.resources.get(resource) == Some(&capture.leaf))
            && capture.resources.iter().all(|(_, identity)| {
                capture.workspace.as_ref().is_some_and(|workspace| {
                    self.resources.get(&ResourcePlacementId {
                        workspace: workspace.clone(),
                        identity: identity.clone(),
                    }) == Some(&capture.leaf)
                })
            })
    }
}

#[derive(Clone, Default, PartialEq)]
pub(crate) struct Destinations {
    pub(crate) items: Vec<PaneItem>,
    pub(crate) selected: Option<PaneItem>,
}

#[derive(Clone, Default, PartialEq)]
pub(crate) struct Placements {
    pub(crate) destinations: HashMap<(WorkspaceKey, LeafId), Destinations>,
    /// Explicit restore provenance, never inferred from a missing native owner.
    pub(crate) unopened_files: std::collections::HashSet<(WorkspaceKey, WorkspaceFileId)>,
    /// Native body id to its canonical resource and owning leaf. The window
    /// never names a body kind: the tab kind registers its body id.
    pub(crate) bodies: HashMap<&'static str, LeafId>,
    /// Independent real resources get independent slots; not a workspace-global
    /// terminal signal. The resource owner mounts each native host exactly once.
    pub(crate) resources: HashMap<ResourcePlacementId, LeafId>,
    pub(crate) canonical: HashMap<&'static str, ResourcePlacementId>,
}
pub(crate) type BrowserUrls = HashMap<
    (WorkspaceKey, octarium_domain::workspace::BrowserTabId),
    octarium_domain::workspace::BrowserUrl,
>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ResourcePlacementId {
    pub(crate) workspace: WorkspaceKey,
    pub(crate) identity: ResourceIdentity,
}
impl ResourceIdentity {
    /// The registered close kind for this identity.
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Session { .. } => "session",
            Self::File { .. } => "file",
            Self::Terminal { .. } => "terminal",
            Self::Dock { kind, .. } => kind,
        }
    }
}

impl ResourcePlacementId {
    /// Successful settlement ignores only observational transcript revision.
    /// Capture and confirmation continue using full exact identity equality.
    pub(crate) fn same_close_owner(&self, other: &Self) -> bool {
        self.workspace == other.workspace
            && match (&self.identity, &other.identity) {
                (
                    ResourceIdentity::Session {
                        authority_request: a,
                        key: ak,
                        service: aservice,
                        incarnation: ai,
                        generation: ag,
                        ..
                    },
                    ResourceIdentity::Session {
                        authority_request: b,
                        key: bk,
                        service: bservice,
                        incarnation: bi,
                        generation: bg,
                        ..
                    },
                ) => a == b && ak == bk && aservice == bservice && ai == bi && ag == bg,
                _ => self.identity == other.identity,
            }
    }
    /// Logical replacement is workspace-local; receipt identity stays exact.
    pub(crate) fn replaces(&self, known: &Self) -> bool {
        self.workspace == known.workspace
            && match (&self.identity, &known.identity) {
                (
                    ResourceIdentity::Session { key: a, .. },
                    ResourceIdentity::Session { key: b, .. },
                ) => a == b,
                (
                    ResourceIdentity::File { file: a, .. },
                    ResourceIdentity::File { file: b, .. },
                ) => a == b,
                _ => self.identity == known.identity,
            }
    }
}
impl Placements {
    pub(crate) fn place_resource(&mut self, resource: ResourcePlacementId, leaf: LeafId) {
        if let ResourceIdentity::File { file, .. } = &resource.identity {
            self.unopened_files
                .remove(&(resource.workspace.clone(), file.clone()));
        }
        // Admission must guard this SAME complete set before any mutation.
        self.resources.retain(|known, _| !resource.replaces(known));
        for known in self.canonical.values_mut() {
            if resource.replaces(known) {
                *known = resource.clone();
            }
        }
        self.resources.insert(resource, leaf);
    }
    #[cfg(test)]
    pub(crate) fn resource_rect(
        &self,
        resource: &ResourcePlacementId,
        projection: &octarium_ui_surface::dock::tiling::Projection,
    ) -> Option<octarium_ui_surface::dock::tiling::Rect> {
        let id = self.resources.get(resource)?;
        projection
            .leaves
            .iter()
            .find(|(leaf, _)| leaf == id)
            .map(|(_, rect)| *rect)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ResourceIdentity {
    Session {
        /// Immutable workspace acquisition request, never the active selection.
        authority_request: u64,
        key: SessionKey,
        service: Option<ServiceId>,
        incarnation: Option<u64>,
        generation: Option<u64>,
        revision: u64,
    },
    File {
        file: WorkspaceFileId,
        incarnation: u64,
    },
    Terminal {
        binding_request: u64,
    },
    /// A kind that renders entirely inside the Dock and owns no backend
    /// resource of the window's own. Its registered merge key is the whole
    /// placement identity: every tab of that kind with one key is one window.
    Dock {
        kind: &'static str,
        key: String,
    },
}
#[cfg(test)]
mod tests;
