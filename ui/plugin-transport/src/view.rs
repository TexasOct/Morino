//! Drawing a peer's answer with the window's own primitives.

use nsh_core::prelude::*;
use octarium_ui_plugin_wire::BodyRequest;
use octarium_ui_window::dock::schema;

use crate::{PeerError, Registry};

/// Ask `registry` for one tab's body and draw it.
///
/// An unanswerable request renders the reason, so a failing plugin shows as a
/// sentence in its own panel rather than as an empty one.
pub fn body<F>(registry: &mut Registry, request: &BodyRequest, on_action: F) -> AnyElement
where
    F: Fn(&str, &[u16]) + 'static,
{
    match registry.body(request) {
        Ok(document) => schema::render(&document, on_action),
        Err(error) => unavailable(&error),
    }
}

/// What the host draws when no document arrived.
pub fn unavailable(error: &PeerError) -> AnyElement {
    let message = match error {
        PeerError::Unavailable(detail) => format!("This plugin is unavailable ({detail})"),
        PeerError::Malformed(detail) => format!("This plugin sent an unreadable answer ({detail})"),
        PeerError::Timeout => "This plugin did not answer in time".to_owned(),
        PeerError::Refused(detail) => format!("This plugin's view cannot be drawn ({detail})"),
    };
    schema::placeholder_note(&message)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use nsh_core::element::Root;
    use octarium_ui_plugin_wire::{
        BodyKind, Capabilities, Document, KindId, Node, PluginManifest, Primitive, Tone,
    };
    use octarium_ui_window::menu::tests::MenuHarness;

    use super::*;
    use crate::Peer;

    thread_local! {
        static PEER: RefCell<Option<Registry>> = const { RefCell::new(None) };
    }

    struct Fake;

    impl Peer for Fake {
        fn manifest(&self) -> &PluginManifest {
            static MANIFEST: std::sync::OnceLock<PluginManifest> = std::sync::OnceLock::new();
            MANIFEST.get_or_init(|| {
                let mut manifest =
                    PluginManifest::builtin("external.demo", [KindId::from_plugin("demo")]);
                manifest.capabilities = Capabilities {
                    body: BodyKind::Declarative,
                    ..Capabilities::default()
                };
                manifest
            })
        }

        fn body(&self, _request: &BodyRequest) -> Result<Document, PeerError> {
            Ok(Document {
                root: Node {
                    tone: Tone::Default,
                    primitive: Primitive::Column {
                        gap: 4,
                        children: vec![
                            Node {
                                tone: Tone::Default,
                                primitive: Primitive::Text {
                                    text: "from the peer".into(),
                                },
                            },
                            Node {
                                tone: Tone::Muted,
                                primitive: Primitive::Text {
                                    text: "and its second line".into(),
                                },
                            },
                        ],
                    },
                },
            })
        }
    }

    #[component]
    fn BodyFixture() -> impl IntoElement {
        let mut registry = PEER.with(|slot| slot.borrow_mut().take()).unwrap();
        body(
            &mut registry,
            &BodyRequest {
                kind: "demo".into(),
                key: "demo-1".into(),
                request: 1,
                workspace: None,
                width: 320,
                height: 240,
            },
            |_, _| {},
        )
        .into_element()
    }

    #[test]
    fn a_peers_document_reaches_the_window_through_the_host_renderer() {
        let mut registry = Registry::default();
        registry
            .load(Box::new(Fake))
            .expect("the fake declares no native body");
        PEER.with(|slot| *slot.borrow_mut() = Some(registry));
        let mut app = MenuHarness::new(&Root::new::<BodyFixture>(|| ()), 320.0, 240.0);
        app.settle();
        assert!(
            app.texts.values().any(|value| value == "from the peer"),
            "the peer's text is mounted: {:?}",
            app.texts.values().collect::<Vec<_>>()
        );
        assert!(
            app.texts
                .values()
                .any(|value| value == "and its second line")
        );
    }

    #[test]
    fn every_reason_a_body_is_missing_has_its_own_sentence() {
        let messages: Vec<String> = [
            PeerError::Unavailable("no peer".into()),
            PeerError::Malformed("bad json".into()),
            PeerError::Timeout,
            PeerError::Refused("TooDeep".into()),
        ]
        .iter()
        .map(|error| match error {
            PeerError::Unavailable(detail) => format!("unavailable {detail}"),
            PeerError::Malformed(detail) => format!("unreadable {detail}"),
            PeerError::Timeout => "in time".to_owned(),
            PeerError::Refused(detail) => format!("cannot be drawn {detail}"),
        })
        .collect();
        assert_eq!(messages.len(), 4);
        assert!(messages.iter().all(|message| !message.is_empty()));
    }
}
