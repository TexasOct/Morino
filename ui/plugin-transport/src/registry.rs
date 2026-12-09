//! Which peers the host accepted, and how often it may ask them.

use octarium_ui_plugin_wire::{BodyRequest, Document, KindId, PluginManifest};

use crate::peer::{Peer, PeerError, Presentation};

/// Consecutive failures after which a peer is not asked again this session.
pub const MAX_FAILURES: u32 = 3;

/// Why a peer's declaration was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rejected {
    /// The manifest speaks a schema this host does not read.
    Schema { offered: u32 },
    /// Two plugins claim the same name or the same kind.
    Duplicate(String),
    /// The plugin asked for a body only this process can build.
    NativeBody(String),
}

impl std::fmt::Display for Rejected {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Schema { offered } => write!(
                formatter,
                "plugin speaks schema {offered}; this host reads {}..={}",
                octarium_ui_plugin_wire::MIN_PLUGIN_SCHEMA_VERSION,
                octarium_ui_plugin_wire::PLUGIN_SCHEMA_VERSION
            ),
            Self::Duplicate(name) => write!(formatter, "plugin '{name}' is already loaded"),
            Self::NativeBody(name) => {
                write!(formatter, "plugin '{name}' declares a native body")
            }
        }
    }
}

/// A peer the host accepted, and its history.
pub struct ExternalPlugin {
    peer: Box<dyn Peer>,
    manifest: PluginManifest,
    failures: u32,
}

impl ExternalPlugin {
    pub fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }

    /// Whether this peer still answers.
    pub fn available(&self) -> bool {
        self.failures < MAX_FAILURES
    }

    fn note<T>(&mut self, answer: Result<T, PeerError>) -> Result<T, PeerError> {
        match answer {
            Ok(value) => {
                self.failures = 0;
                Ok(value)
            }
            Err(error) => {
                self.failures = self.failures.saturating_add(1);
                Err(error)
            }
        }
    }
}

/// Every peer the host accepted, in load order.
#[derive(Default)]
pub struct Registry {
    plugins: Vec<ExternalPlugin>,
}

impl Registry {
    /// Accept a peer, or say why it was refused.
    ///
    /// A refused peer is dropped here: the host never asks a question it cannot
    /// read the answer to.
    pub fn load(&mut self, peer: Box<dyn Peer>) -> Result<(), Rejected> {
        let manifest = peer.manifest().clone();
        if !manifest.accepts_schema() {
            return Err(Rejected::Schema {
                offered: manifest.schema,
            });
        }
        if !manifest.capabilities.body.external() {
            return Err(Rejected::NativeBody(manifest.plugin.clone()));
        }
        if self
            .plugins
            .iter()
            .any(|loaded| loaded.manifest().plugin == manifest.plugin)
        {
            return Err(Rejected::Duplicate(manifest.plugin));
        }
        for kind in &manifest.kinds {
            if self.plugins.iter().any(|loaded| {
                loaded
                    .manifest()
                    .kinds
                    .iter()
                    .any(|declared| declared == kind)
            }) {
                return Err(Rejected::Duplicate(kind.to_string()));
            }
        }
        self.plugins.push(ExternalPlugin {
            peer,
            manifest,
            failures: 0,
        });
        Ok(())
    }

    /// The peer that publishes `kind`.
    fn peer(&self, kind: &KindId) -> Option<&ExternalPlugin> {
        self.plugins.iter().find(|plugin| {
            plugin.available() && plugin.manifest().kinds.iter().any(|id| id == kind)
        })
    }

    /// Every accepted kind, in load order.
    pub fn kinds(&self) -> impl Iterator<Item = &KindId> {
        self.plugins
            .iter()
            .flat_map(|plugin| plugin.manifest().kinds.iter())
    }

    /// Every accepted manifest, in load order.
    pub fn manifests(&self) -> impl Iterator<Item = &PluginManifest> {
        self.plugins.iter().map(ExternalPlugin::manifest)
    }

    /// A tab's title, when a peer publishes this kind.
    pub fn presentation(&mut self, kind: &KindId, key: &str) -> Option<Presentation> {
        let plugin = self.plugins.iter_mut().find(|plugin| {
            plugin.available() && plugin.manifest().kinds.iter().any(|id| id == kind)
        })?;
        plugin
            .note(plugin.peer.presentation(kind, key))
            .ok()
            .flatten()
    }

    /// A tab's body, or why it could not be drawn.
    ///
    /// The answer is validated here rather than by the renderer: a document that
    /// breaks the contract never reaches the element tree.
    pub fn body(&mut self, request: &BodyRequest) -> Result<Document, PeerError> {
        let kind = KindId::from_plugin(request.kind.clone());
        let plugin = self
            .plugins
            .iter_mut()
            .find(|plugin| {
                plugin.available() && plugin.manifest().kinds.iter().any(|id| id == &kind)
            })
            .ok_or_else(|| PeerError::Unavailable(format!("no plugin publishes {kind}")))?;
        let document = plugin.note(plugin.peer.body(request))?;
        document
            .validate()
            .map_err(|error| PeerError::Refused(format!("{error:?}")))?;
        Ok(document)
    }

    /// Let every available peer run a frame.
    pub fn frame(&mut self, facts: &octarium_ui_plugin_wire::HostFacts<'_>) {
        for plugin in self.plugins.iter().filter(|plugin| plugin.available()) {
            plugin.peer.frame(facts);
        }
    }

    /// How many plugins are loaded.
    pub fn len(&self) -> usize {
        self.plugins.len()
    }

    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    /// Whether `kind` is published by a peer that still answers.
    pub fn available(&self, kind: &KindId) -> bool {
        self.peer(kind).is_some()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use octarium_ui_plugin_wire::{
        BodyKind, Capabilities, Document, Node, PLUGIN_SCHEMA_VERSION, Primitive, Tone,
    };

    use super::*;

    struct Fake {
        manifest: PluginManifest,
        answers: RefCell<Vec<Result<Document, PeerError>>>,
        asked: RefCell<Vec<String>>,
    }

    impl Fake {
        fn new(name: &str, kind: &str, answers: Vec<Result<Document, PeerError>>) -> Self {
            let mut manifest = PluginManifest::builtin(name, [KindId::from_plugin(kind)]);
            manifest.capabilities = Capabilities {
                body: BodyKind::Declarative,
                ..Capabilities::default()
            };
            Self {
                manifest,
                answers: RefCell::new(answers),
                asked: RefCell::new(Vec::new()),
            }
        }
    }

    impl Peer for Fake {
        fn manifest(&self) -> &PluginManifest {
            &self.manifest
        }

        fn body(&self, request: &BodyRequest) -> Result<Document, PeerError> {
            self.asked.borrow_mut().push(request.key.clone());
            if self.answers.borrow().is_empty() {
                return Ok(document("filler"));
            }
            self.answers.borrow_mut().remove(0)
        }
    }

    fn document(value: &str) -> Document {
        Document {
            root: Node {
                tone: Tone::Default,
                primitive: Primitive::Text {
                    text: value.to_owned(),
                },
            },
        }
    }

    fn request(kind: &str, key: &str) -> BodyRequest {
        BodyRequest {
            kind: kind.to_owned(),
            key: key.to_owned(),
            request: 1,
            workspace: None,
            width: 320,
            height: 240,
        }
    }

    #[test]
    fn a_peer_speaking_another_schema_is_refused_before_any_question() {
        let mut peer = Fake::new("external.demo", "demo", Vec::new());
        peer.manifest.schema = PLUGIN_SCHEMA_VERSION + 1;
        let mut registry = Registry::default();
        assert_eq!(
            registry.load(Box::new(peer)),
            Err(Rejected::Schema {
                offered: PLUGIN_SCHEMA_VERSION + 1
            })
        );
        assert!(registry.is_empty());
    }

    #[test]
    fn a_peer_asking_for_a_native_body_is_refused() {
        let mut peer = Fake::new("external.demo", "demo", Vec::new());
        peer.manifest.capabilities.body = BodyKind::Native;
        let mut registry = Registry::default();
        assert_eq!(
            registry.load(Box::new(peer)),
            Err(Rejected::NativeBody("external.demo".into()))
        );
    }

    #[test]
    fn a_second_plugin_cannot_claim_a_loaded_kind() {
        let mut registry = Registry::default();
        registry
            .load(Box::new(Fake::new("external.one", "demo", Vec::new())))
            .unwrap();
        assert_eq!(
            registry.load(Box::new(Fake::new("external.two", "demo", Vec::new()))),
            Err(Rejected::Duplicate("demo".into()))
        );
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn a_body_outside_the_contract_never_reaches_the_renderer() {
        let huge = Document {
            root: Node {
                tone: Tone::Default,
                primitive: Primitive::Text {
                    text: "x".repeat(1024),
                },
            },
        };
        let mut registry = Registry::default();
        registry
            .load(Box::new(Fake::new("external.demo", "demo", vec![Ok(huge)])))
            .unwrap();
        assert!(matches!(
            registry.body(&request("demo", "one")),
            Err(PeerError::Refused(_))
        ));
    }

    #[test]
    fn a_peer_that_keeps_failing_stops_being_asked() {
        let mut registry = Registry::default();
        registry
            .load(Box::new(Fake::new(
                "external.demo",
                "demo",
                vec![
                    Err(PeerError::Unavailable("gone".into())),
                    Err(PeerError::Unavailable("gone".into())),
                    Err(PeerError::Unavailable("gone".into())),
                ],
            )))
            .unwrap();
        for _ in 0..MAX_FAILURES {
            assert!(registry.body(&request("demo", "one")).is_err());
        }
        assert!(matches!(
            registry.body(&request("demo", "one")),
            Err(PeerError::Unavailable(message)) if message.contains("no plugin publishes")
        ));
        assert!(registry.kinds().next().is_some(), "the kind stays declared");
    }

    #[test]
    fn an_accepted_answer_resets_the_failure_count() {
        let mut registry = Registry::default();
        registry
            .load(Box::new(Fake::new(
                "external.demo",
                "demo",
                vec![
                    Err(PeerError::Unavailable("gone".into())),
                    Ok(document("ok")),
                ],
            )))
            .unwrap();
        assert!(registry.body(&request("demo", "one")).is_err());
        assert_eq!(registry.body(&request("demo", "one")), Ok(document("ok")));
        assert!(registry.body(&request("demo", "one")).is_ok());
    }

    #[test]
    fn an_unknown_kind_is_not_asked_anything() {
        let mut registry = Registry::default();
        registry
            .load(Box::new(Fake::new("external.demo", "demo", Vec::new())))
            .unwrap();
        assert!(
            registry
                .presentation(&KindId::from_plugin("other"), "one")
                .is_none()
        );
        assert_eq!(registry.kinds().count(), 1);
        assert_eq!(registry.manifests().count(), 1);
    }
}
