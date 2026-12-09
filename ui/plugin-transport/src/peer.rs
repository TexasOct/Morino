//! The questions a host asks a plugin, and what a plugin may answer.

use octarium_ui_plugin_wire::{BodyRequest, Document, ExternalPayload, KindId, PluginManifest};

/// Why a peer could not answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PeerError {
    /// The peer refused to answer at all.
    Unavailable(String),
    /// The answer arrived but did not decode.
    Malformed(String),
    /// The peer took too long. The host has already stopped waiting.
    Timeout,
    /// The peer answered with something this host will not render.
    Refused(String),
}

/// The other end of the contract.
///
/// Every method takes owned data and answers with it, so an implementation may
/// live in another process without the host learning how.
pub trait Peer {
    /// What this peer publishes. Read once, before it is asked anything else.
    fn manifest(&self) -> &PluginManifest;

    /// One tab's title and accessibility text.
    fn presentation(&self, _kind: &KindId, _key: &str) -> Result<Option<Presentation>, PeerError> {
        Ok(None)
    }

    /// The body the host renders for one tab.
    fn body(&self, _request: &BodyRequest) -> Result<Document, PeerError> {
        Err(PeerError::Unavailable("this plugin draws no body".into()))
    }

    /// The envelope a tab is restored from.
    fn restore(&self, _kind: &KindId, _key: &str) -> Result<Option<ExternalPayload>, PeerError> {
        Ok(None)
    }

    /// Called once per frame, so a peer may flush what it collected.
    fn frame(&self, _facts: &octarium_ui_plugin_wire::HostFacts<'_>) {}
}

/// What a tab strip shows for a plugin's tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Presentation {
    pub title: String,
    /// The text a screen reader announces for the tab.
    pub accessibility: String,
}
