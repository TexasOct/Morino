//! What one plugin declares to the host.
//!
//! A compiled-in feature and an external plugin produce the same manifest: the
//! host reads the kind list, the contract revision and the capabilities without
//! knowing which transport will answer them.

use serde::{Deserialize, Serialize};

use crate::{PLUGIN_SCHEMA_VERSION, ids::KindId};

/// One plugin's declared contract.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifest {
    /// Stable plugin identity, so a double registration is detected.
    pub plugin: String,
    /// Contract revision this plugin speaks.
    pub schema: u32,
    /// Kinds the plugin publishes, in the order the host should register them.
    pub kinds: Vec<KindId>,
    #[serde(default)]
    pub capabilities: Capabilities,
}

impl PluginManifest {
    /// A compiled-in feature speaking the current schema.
    pub fn builtin(plugin: &str, kinds: impl IntoIterator<Item = KindId>) -> Self {
        Self {
            plugin: plugin.to_owned(),
            schema: PLUGIN_SCHEMA_VERSION,
            kinds: kinds.into_iter().collect(),
            capabilities: Capabilities::builtin(),
        }
    }

    /// Whether the host speaks this plugin's revision. A peer outside the
    /// supported range is refused instead of guessed at.
    pub fn accepts_schema(&self) -> bool {
        (crate::MIN_PLUGIN_SCHEMA_VERSION..=PLUGIN_SCHEMA_VERSION).contains(&self.schema)
    }
}

/// The window capabilities a plugin may be asked for.
///
/// A host only calls a capability the manifest declared; an external plugin
/// that leaves one off never sees the corresponding message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    /// Participates in the frame lifecycle ([`crate::FramePhase`]).
    pub frame: bool,
    pub presentation: bool,
    pub menu: bool,
    pub selection: bool,
    pub persistence: bool,
    pub close: bool,
    pub drag: bool,
    pub resource: bool,
    #[serde(default)]
    pub body: BodyKind,
}

impl Capabilities {
    /// A compiled-in feature: every window capability and a native body.
    pub const fn builtin() -> Self {
        Self {
            frame: true,
            presentation: true,
            menu: true,
            selection: true,
            persistence: true,
            close: true,
            drag: true,
            resource: true,
            body: BodyKind::Native,
        }
    }
}

/// How a plugin supplies a tab's body.
///
/// A declarative body is a [`crate::Document`]: the six primitives the host
/// renders itself. That is the only body kind an outside plugin may declare;
/// `Native` mounts an element this process built.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyKind {
    /// The tab is a label with no body.
    #[default]
    None,
    /// The plugin mounts a native host, which only a compiled-in feature can.
    Native,
    /// The plugin describes the body and the host renders it.
    Declarative,
}

impl BodyKind {
    /// Whether a plugin outside this process may declare this body.
    pub const fn external(self) -> bool {
        matches!(self, Self::None | Self::Declarative)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MIN_PLUGIN_SCHEMA_VERSION, PLUGIN_SCHEMA_VERSION};

    #[test]
    fn a_builtin_manifest_speaks_every_capability_and_the_current_schema() {
        let manifest = PluginManifest::builtin("octarium.git", [KindId::from_static("git")]);
        assert_eq!(manifest.schema, PLUGIN_SCHEMA_VERSION);
        assert!(manifest.accepts_schema());
        assert_eq!(manifest.kinds, [KindId::from_static("git")]);
        assert_eq!(manifest.capabilities.body, BodyKind::Native);
        assert!(manifest.capabilities.close);
        assert!(manifest.capabilities.frame);
    }

    #[test]
    fn a_manifest_outside_the_supported_range_is_refused() {
        let mut manifest = PluginManifest::builtin("external.demo", [KindId::from_plugin("demo")]);
        manifest.schema = PLUGIN_SCHEMA_VERSION + 1;
        assert!(!manifest.accepts_schema());
        manifest.schema = MIN_PLUGIN_SCHEMA_VERSION;
        assert!(manifest.accepts_schema());
    }

    #[test]
    fn only_none_and_declarative_bodies_belong_to_an_outside_plugin() {
        assert!(BodyKind::None.external());
        assert!(BodyKind::Declarative.external());
        assert!(!BodyKind::Native.external());
    }

    #[test]
    fn an_unknown_body_kind_and_a_missing_capability_block_still_decode() {
        let decoded: PluginManifest =
            serde_json::from_str(r#"{"plugin":"external.demo","schema":1,"kinds":["demo"]}"#)
                .unwrap();
        assert_eq!(decoded.capabilities, Capabilities::default());
        assert_eq!(decoded.capabilities.body, BodyKind::None);
        assert!(!decoded.capabilities.frame);
        assert!(
            serde_json::from_str::<PluginManifest>(
                r#"{"plugin":"external.demo","schema":1,"kinds":[],"capabilities":{"body":"pixel"}}"#
            )
            .is_err(),
            "an unknown body kind fails instead of guessing"
        );
    }
}
