//! Bounded recovery from one adapter-certified pinned history view. Page
//! order alone is not continuity: only adapter-certified predecessor links may
//! bridge a detached tail.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use octarium_api::{ErrorCode, MessageKey, Query, QueryResult, RequestHandle, SessionHistoryPage};
use octarium_domain::session::history::{EntryMeta, SessionEntry, SessionEntryKind};

use super::MAX_WINDOW_ENTRIES;

const TIME_BUDGET: Duration = Duration::from_secs(5);
const MAX_PAGES: usize = 8;
const MAX_RETURNED_BYTES: u64 = 32 * 1024 * 1024;
const MAX_SCANNED_BYTES: u64 = 64 * 1024 * 1024;

pub(super) fn can_reopen(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::Busy | ErrorCode::QueueFull | ErrorCode::HistoryResetRequired
    )
}

#[derive(Default)]
pub(super) enum Recovery {
    #[default]
    Idle,
    Reading {
        attempt: Box<Attempt>,
        receipt: Option<RequestHandle<QueryResult>>,
    },
    Verified {
        revision: u64,
        upper: MessageKey,
        entries: Vec<SessionEntry>,
    },
    Unavailable,
}

pub(super) struct Attempt {
    pub generation: u64,
    pub revision: u64,
    pub expires: Instant,
    pub retries_left: u8,
    pub retry_at: Instant,
    pub upper: MessageKey,
    lower: EntryMeta,
    view: Option<String>,
    next: Option<String>,
    cursors: HashSet<String>,
    pages: Vec<Vec<(SessionEntry, bool)>>,
    count: usize,
    page_count: usize,
    returned: u64,
    scanned: u64,
}

impl Attempt {
    pub fn new(
        generation: u64,
        revision: u64,
        now: Instant,
        upper: MessageKey,
        lower: EntryMeta,
    ) -> Self {
        Self {
            generation,
            revision,
            expires: now + TIME_BUDGET,
            retries_left: 1,
            retry_at: now,
            upper,
            lower,
            view: None,
            next: None,
            cursors: HashSet::new(),
            pages: Vec::new(),
            count: 0,
            page_count: 0,
            returned: 0,
            scanned: 0,
        }
    }

    /// Reopen the exact bookmark at most once. Never carry pages or cursors
    /// into a different view; charge both attempts to the same work budgets.
    pub fn reopen(&mut self, due: Instant) -> bool {
        if self.retries_left == 0 || due >= self.expires {
            return false;
        }
        self.retries_left -= 1;
        self.retry_at = due;
        self.view = None;
        self.next = None;
        self.cursors.clear();
        self.pages.clear();
        true
    }

    pub fn query(&self) -> Query {
        match &self.next {
            Some(cursor) => Query::SessionHistoryPage {
                session: self.upper.session.clone(),
                before: Some(cursor.clone()),
                anchor: None,
                strict_anchor: false,
            },
            None => Query::SessionHistoryAround {
                target: self.upper.clone(),
            },
        }
    }

    /// Stage one page; a partial range is never visible to the projector.
    pub fn receive(
        &mut self,
        page: &SessionHistoryPage,
    ) -> Result<Option<(MessageKey, Vec<SessionEntry>)>, ()> {
        self.page_count += 1;
        self.count = self.count.saturating_add(page.entries.len());
        self.returned = self.returned.saturating_add(page.source_bytes);
        self.scanned = self.scanned.saturating_add(page.scanned_bytes);
        let continuity = page
            .continuity
            .as_ref()
            .filter(|continuity| continuity.is_valid_for(page.entries.len()))
            .ok_or(())?;
        if self.page_count > MAX_PAGES
            || self.count > MAX_WINDOW_ENTRIES
            || self.returned > MAX_RETURNED_BYTES
            || self.scanned > MAX_SCANNED_BYTES
            || page.entries.is_empty()
            || page.view.is_empty()
            || self.view.as_ref().is_some_and(|view| *view != page.view)
        {
            return Err(());
        }
        let staged = if self.view.is_none() {
            let upper = unique_position(&page.entries, &self.upper.entry_id)?.ok_or(())?;
            self.view = Some(page.view.clone());
            page.entries[..=upper]
                .iter()
                .enumerate()
                .map(|(index, entry)| (entry.clone(), continuity.is_certified(index)))
                .collect()
        } else {
            page.entries
                .iter()
                .enumerate()
                .map(|(index, entry)| (entry.clone(), continuity.is_certified(index)))
                .collect()
        };
        self.pages.push(staged);
        let entries: Vec<_> = self.pages.iter().rev().flatten().collect();
        if let Some(bridge) = prove(&entries, &self.lower, &self.upper.entry_id)? {
            return Ok(Some((self.upper.clone(), bridge)));
        }
        let cursor = page
            .next_older
            .clone()
            .filter(|cursor| !cursor.is_empty())
            .ok_or(())?;
        if self.page_count >= MAX_PAGES || !self.cursors.insert(cursor.clone()) {
            return Err(());
        }
        self.next = Some(cursor);
        Ok(None)
    }
}

fn unique_position(entries: &[SessionEntry], id: &str) -> Result<Option<usize>, ()> {
    let mut positions = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.meta.id.as_deref() == Some(id));
    let first = positions.next().map(|(position, _)| position);
    if positions.next().is_some() {
        return Err(());
    }
    Ok(first)
}

fn prove(
    entries: &[&(SessionEntry, bool)],
    lower: &EntryMeta,
    upper: &str,
) -> Result<Option<Vec<SessionEntry>>, ()> {
    let lower_id = lower.id.as_deref().ok_or(())?;
    let mut positions = HashMap::new();
    for (index, (entry, _)) in entries.iter().enumerate() {
        if let Some(id) = entry.meta.id.as_deref()
            && positions.insert(id, index).is_some()
        {
            return Err(());
        }
    }
    let upper = *positions.get(upper).ok_or(())?;
    let mut index = upper;
    let mut reversed = Vec::new();
    loop {
        let (entry, certified) = entries[index];
        if !certified
            || matches!(
                entry.kind,
                SessionEntryKind::Unknown { .. } | SessionEntryKind::SessionHeader
            )
        {
            return Err(());
        }
        let id = entry
            .meta
            .id
            .as_deref()
            .filter(|id| !id.is_empty())
            .ok_or(())?;
        if id == lower_id {
            if index == upper || entry.meta.parent_id != lower.parent_id {
                return Err(());
            }
            reversed.reverse();
            return Ok(Some(reversed));
        }
        let parent = entry
            .meta
            .parent_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .ok_or(())?;
        reversed.push(entry.clone());
        let Some(&before) = positions.get(parent) else {
            return Ok(None);
        };
        if before >= index {
            return Err(());
        }
        index = before;
    }
}
