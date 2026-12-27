//! Published demand and status for the saved-history paging owner.

use morino_api::{ErrorCode, SessionKey};

use crate::controller::mailbox::PagingView;

pub mod projection;

/// Exact reading identity: session, history generation and row scope.
pub type ReadingSource = (SessionKey, Option<u64>, Option<u64>);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryTrigger {
    /// Layout is filling space, not changing the reader's follow intent.
    ViewportFill,
    /// Explicit reader intent pauses following.
    Reader,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryDemand {
    Tail,
    Older,
    Newer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryLoad {
    NotLoaded,
    Ready,
    LoadingTail,
    LoadingOlder,
    LoadingNewer,
    Failed(ErrorCode),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryStatus {
    pub load: HistoryLoad,
    pub stale: bool,
    pub pages: usize,
    pub has_older: bool,
    /// Newer entries are parked below the visible window, or its tail was retired.
    pub has_newer: bool,
    /// Retained encoded page payload only, not decoded heap, caller-held pages or RSS.
    pub cached_bytes: usize,
    /// Content revision; changes when the paging owner installs a page or jumps.
    pub cache_revision: u64,
    /// Opening incarnation; stable across older pages.
    pub reader_revision: u64,
}

impl HistoryStatus {
    pub fn from_paging(paging: Option<PagingView>, reader_revision: u64) -> Self {
        let (load, pages, has_older, has_newer, cache_revision, stale) = match paging {
            None => (HistoryLoad::NotLoaded, 0, false, false, 0, false),
            Some(paging) => {
                let load = match (
                    paging.error,
                    paging.loading,
                    paging.loading_tail,
                    paging.loading_newer,
                    paging.pages,
                ) {
                    (Some(code), _, _, _, _) => HistoryLoad::Failed(code),
                    (None, true, true, _, _) => HistoryLoad::LoadingTail,
                    (None, true, false, true, _) => HistoryLoad::LoadingNewer,
                    (None, true, false, false, _) => HistoryLoad::LoadingOlder,
                    (None, false, _, _, 0) => HistoryLoad::NotLoaded,
                    (None, false, _, _, _) => HistoryLoad::Ready,
                };
                (
                    load,
                    paging.pages,
                    paging.has_older,
                    paging.has_newer,
                    paging.revision,
                    paging.stale,
                )
            }
        };
        Self {
            load,
            stale,
            pages,
            has_older,
            has_newer,
            cached_bytes: 0,
            cache_revision,
            reader_revision,
        }
    }
}
