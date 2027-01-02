use std::{
    io::{Cursor, Read, Seek, SeekFrom, Write},
    sync::Arc,
};

use morino_agent_protocol::{
    AgentCatalog, HistoryIndexLimits, HistoryOpenLimits, HistoryPageError, HistoryPageLimits,
    NativeSessionIdentity, NativeSessionRef,
};
use serde_json::{Value, json};

use super::*;
use crate::agent::catalog::PiCatalog;

fn record(index: usize) -> Value {
    json!({"type":"message","id":format!("e{index}"),"parentId":index.checked_sub(1).map(|i|format!("e{i}")),"message":{"role":"user","content":format!("记录 {index} 🦀")}})
}
fn write_file(records: &[Value], crlf: bool) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    let newline = if crlf { "\r\n" } else { "\n" };
    let mut body = format!(
        "{}{newline}",
        json!({"type":"session","version":3,"id":"s","cwd":"/workspace"})
    );
    for value in records {
        body.push_str(&format!("{value}{newline}"));
    }
    std::fs::write(&path, body).unwrap();
    (dir, path)
}
fn open(path: &Path) -> SavedHistoryPages {
    SavedHistoryPages::open(path, &SessionId::new("s"), Path::new("/workspace")).unwrap()
}
fn ids(page: &HistoryPage) -> Vec<&str> {
    page.entries
        .iter()
        .map(|e| e.meta.id.as_deref().unwrap())
        .collect()
}

#[test]
fn pages_cover_every_record_without_duplicates_and_preserve_raw_and_parents() {
    for crlf in [false, true] {
        let mut records = (0..19).map(record).collect::<Vec<_>>();
        records[4] = json!({"type":"custom","id":"e4","parentId":"e1","data":{"hidden":true}});
        records[12] = json!({"type":"future","id":"e12","parentId":"e4","raw":["未知",false]});
        let (_dir, path) = write_file(&records, crlf);
        let original = std::fs::read(&path).unwrap();
        let mut reader = open(&path);
        let mut cursor = None;
        let mut result = Vec::new();
        loop {
            let page = reader
                .read(cursor.as_ref(), PageLimits { max_entries: 3 })
                .unwrap();
            assert!(page.entries.len() <= 3);
            assert!(page.scanned_bytes >= page.source_bytes);
            result.splice(0..0, page.entries.into_iter().map(|e| e.meta.raw.clone()));
            cursor = page.next_older;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(result, records);
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }
}

#[test]
fn unindexed_bookmark_and_continuation_prove_native_links() {
    let mut records: Vec<_> = (0..8).map(record).collect();
    records[2] = json!({"type":"future","id":"e2","parentId":"e1"});
    let (_dir, path) = write_file(&records, false);
    let mut reader = open_port(
        &path,
        &SessionId::new("s"),
        Path::new("/workspace"),
        HistoryOpenLimits::default(),
        None,
    )
    .unwrap();
    let limits = HistoryPageLimits::new(3).unwrap();
    // The target doesn't fit in the ordinary page before the upper boundary.
    let page = reader.read_bookmark("e4", Some("e7"), limits).unwrap();
    assert_eq!(page.entries.last().unwrap().meta.id.as_deref(), Some("e4"));
    let proof = page.continuity.as_ref().expect("native link evidence");
    assert!(!proof.is_certified(0), "unknown records cannot prove links");
    assert!(proof.is_certified(1) && proof.is_certified(2));
    let older = reader.read(page.next_older.as_ref(), limits).unwrap();
    assert_eq!(older.entries.last().unwrap().meta.id.as_deref(), Some("e1"));
    assert!(older.continuity.as_ref().unwrap().is_certified(1));
    assert!(matches!(
        reader.read_bookmark("e7", Some("e6"), limits),
        Err(HistoryPageError::AnchorNotFound)
    ));
}

#[test]
fn empty_file_header_only_and_blank_lines_have_explicit_results() {
    let (_dir, path) = write_file(&[], false);
    let mut reader = open(&path);
    let page = reader.read(None, PageLimits::default()).unwrap();
    assert!(page.entries.is_empty());
    assert!(page.next_older.is_none());
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"\n \t\r\n")
        .unwrap();
    let mut reader = open(&path);
    let page = reader.read(None, PageLimits::default()).unwrap();
    assert!(page.entries.is_empty());
    assert!(page.next_older.is_none());
    std::fs::write(&path, []).unwrap();
    assert!(matches!(
        SavedHistoryPages::open(&path, &SessionId::new("s"), Path::new("/workspace")),
        Err(PageError::InvalidHeader)
    ));
}

#[test]
fn cursor_cannot_cross_reader_and_changed_sources_require_new_tail() {
    let (_dir, path) = write_file(&(0..5).map(record).collect::<Vec<_>>(), false);
    let mut reader = open(&path);
    let cursor = reader
        .read(None, PageLimits { max_entries: 1 })
        .unwrap()
        .next_older
        .unwrap();
    assert!(matches!(
        open(&path).read(Some(&cursor), PageLimits::default()),
        Err(PageError::ForeignCursor)
    ));
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(format!("{}\n", record(5)).as_bytes())
        .unwrap();
    assert!(matches!(
        reader.read(Some(&cursor), PageLimits::default()),
        Err(PageError::SourceChanged)
    ));
    let mut reader = open(&path);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(100)
        .unwrap();
    assert!(matches!(
        reader.read(None, PageLimits::default()),
        Err(PageError::SourceChanged)
    ));
}

#[test]
fn replacement_same_size_rewrite_and_wrong_scope_are_refused() {
    let (dir, path) = write_file(&[record(0)], false);
    assert!(matches!(
        SavedHistoryPages::open(&path, &SessionId::new("other"), Path::new("/workspace")),
        Err(PageError::InvalidHeader)
    ));
    assert!(matches!(
        SavedHistoryPages::open(&path, &SessionId::new("s"), Path::new("/foreign")),
        Err(PageError::InvalidHeader)
    ));
    let mut reader = open(&path);
    let replacement = dir.path().join("replacement");
    std::fs::write(&replacement, std::fs::read(&path).unwrap()).unwrap();
    std::fs::rename(replacement, &path).unwrap();
    assert!(matches!(
        reader.read(None, PageLimits::default()),
        Err(PageError::SourceChanged)
    ));
    let mut reader = open(&path);
    let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    // Change actual bytes without changing file length or identity.
    file.seek(SeekFrom::Start(0)).unwrap();
    file.write_all(b" ").unwrap();
    file.sync_all().unwrap();
    assert!(matches!(
        reader.read(None, PageLimits::default()),
        Err(PageError::SourceChanged)
    ));
}

#[test]
fn invalid_header_legacy_and_unbounded_inputs_are_not_migrated() {
    let (_dir, path) = write_file(&[], false);
    for (header, legacy) in [
        (
            json!({"type":"session","id":"s","cwd":"/workspace","version":2}),
            true,
        ),
        (json!(["session", "s", "/workspace", 3]), false),
    ] {
        let body = format!("{header}\n");
        std::fs::write(&path, &body).unwrap();
        let result = SavedHistoryPages::open(&path, &SessionId::new("s"), Path::new("/workspace"));
        if legacy {
            assert!(matches!(result, Err(PageError::UnsupportedVersion)));
        } else {
            assert!(matches!(result, Err(PageError::InvalidHeader)));
        }
        assert_eq!(std::fs::read(&path).unwrap(), body.as_bytes());
    }
    std::fs::write(&path, vec![b' '; HEADER_LIMIT + 5]).unwrap();
    assert!(matches!(
        SavedHistoryPages::open(&path, &SessionId::new("s"), Path::new("/workspace")),
        Err(PageError::InvalidHeader)
    ));
}

struct Counted {
    data: Cursor<Vec<u8>>,
    read: usize,
}
impl Read for Counted {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let len = self.data.read(buf)?;
        self.read += len;
        Ok(len)
    }
}
impl Seek for Counted {
    fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
        self.data.seek(from)
    }
}
#[test]
fn huge_untouched_prefix_is_not_parsed_until_its_entry_is_requested() {
    let mut body = vec![b'x'; 16 * 1024 * 1024]; // deliberately invalid JSON
    body.push(b'\n');
    body.extend(format!("{}\n", record(0)).as_bytes());
    let end = body.len() as u64;
    let mut source = Counted {
        data: Cursor::new(body),
        read: 0,
    };
    let owner = Arc::new(());
    let page = Reverse::new(&mut source, 0, end, usize::MAX)
        .page(1, usize::MAX, &owner)
        .unwrap();
    assert_eq!(ids(&page), ["e0"]);
    assert_eq!(source.read, BLOCK);
    assert_eq!(page.scanned_bytes, source.read);
    let error = Reverse::new(&mut source, 0, page.next_older.unwrap().before, usize::MAX)
        .page(PageLimits::default().max_entries, usize::MAX, &owner)
        .unwrap_err();
    assert!(matches!(error, PageError::InvalidRecord));
}

#[test]
fn utf8_crosses_blocks_and_final_record_need_not_have_newline() {
    let mut value = record(0);
    value["message"]["content"] = Value::String("中文🦀".repeat(1000));
    let (_dir, path) = write_file(&[value.clone()], false);
    let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    let len = file.seek(SeekFrom::End(0)).unwrap();
    file.set_len(len - 1).unwrap();
    let page = open(&path).read(None, PageLimits::default()).unwrap();
    assert_eq!(page.entries[0].meta.raw, value);
    assert!(page.next_older.is_none());
    assert!(page.scanned_bytes > BLOCK);
}

#[test]
fn catalog_byte_budget_shortens_a_page_at_an_exact_record_boundary() {
    let records = [record(0), record(1), record(2)];
    for crlf in [false, true] {
        let (_dir, path) = write_file(&records, crlf);
        let bytes = records[2].to_string().len() + if crlf { 2 } else { 1 };
        let catalog = PiCatalog::default();
        let identity =
            NativeSessionIdentity::new(SessionId::new("s"), NativeSessionRef::file(path));
        let mut reader = catalog
            .open_history_pages(
                Path::new("/workspace"),
                &identity,
                HistoryOpenLimits::default(),
            )
            .unwrap();
        let limits = HistoryPageLimits::default()
            .with_byte_budget(bytes, BLOCK)
            .unwrap();
        let mut cursor = None;
        for expected in records.iter().rev() {
            let page = reader.read(cursor.as_ref(), limits).unwrap();
            assert_eq!(page.source_bytes, bytes);
            assert!(page.scanned_bytes <= BLOCK);
            assert_eq!(page.entries.len(), 1);
            assert_eq!(page.entries[0].meta.raw, *expected);
            cursor = page.next_older;
        }
        assert!(cursor.is_none());
        let smaller = limits.with_byte_budget(bytes - 1, BLOCK).unwrap();
        assert!(matches!(
            reader.read(None, smaller),
            Err(HistoryPageError::OversizedEntry)
        ));
        assert_eq!(
            reader.read(None, limits).unwrap().entries[0].meta.raw,
            records[2]
        );
    }
}

#[test]
fn exclusive_anchor_lookup_and_older_page_spend_one_physical_scan_budget() {
    let mut small = record(0);
    small["message"]["content"] = json!("a".repeat(BLOCK));
    let mut large = record(2);
    large["message"]["content"] = json!("b".repeat(BLOCK));
    let body = format!("{small}\n{}\n{large}\n", record(1));
    let end = body.len() as u64;
    let mut source = Counted {
        data: Cursor::new(body.into_bytes()),
        read: 0,
    };
    let owner = Arc::new(());
    // Find the anchor, but run out of bytes before reading a complete older line.
    let cap = end as usize - 1;
    let mut scan = Reverse::new(&mut source, 0, end, cap);
    scan.seek_entry("e1", false).unwrap();
    assert!(matches!(
        scan.page(2, 2 * BLOCK, &owner),
        Err(PageError::ScanLimit)
    ));
    assert_eq!(source.read, cap);

    source.read = 0;
    let mut scan = Reverse::new(&mut source, 0, end, end as usize);
    scan.seek_entry("e1", false).unwrap();
    let page = scan.page(2, 2 * BLOCK, &owner).unwrap();
    assert_eq!(page.entries[0].meta.raw, small);
    assert!(page.next_older.is_none());
    assert_eq!(page.scanned_bytes, source.read);
    assert_eq!(source.read as u64, end);
}

#[test]
fn oversized_older_record_can_be_retried_without_consuming_its_neighbors() {
    let mut huge = record(1);
    huge["message"]["content"] = json!("x".repeat(3 * BLOCK));
    let records = [record(0), huge, record(2)];
    let mut source = Counted {
        data: Cursor::new(format!("{}\n{}\n{}\n", records[0], records[1], records[2]).into_bytes()),
        read: 0,
    };
    let end = source.data.get_ref().len() as u64;
    let owner = Arc::new(());
    let page = Reverse::new(&mut source, 0, end, 2 * BLOCK)
        .page(10, BLOCK, &owner)
        .unwrap();
    assert_eq!(ids(&page), ["e2"]);
    assert!(source.read <= 2 * BLOCK);
    let cursor = page.next_older.unwrap();
    assert!(matches!(
        Reverse::new(&mut source, 0, cursor.before, 2 * BLOCK).page(10, BLOCK, &owner),
        Err(PageError::OversizedEntry)
    ));
    let older = Reverse::new(&mut source, 0, cursor.before, 4 * BLOCK)
        .page(10, 4 * BLOCK, &owner)
        .unwrap();
    assert_eq!(ids(&older), ["e0", "e1"]);
    assert_eq!(older.entries[1].meta.raw, records[1]);
    assert!(older.next_older.is_none());
}

#[test]
fn large_older_record_uses_one_entry_and_does_not_hide_neighbors() {
    let mut huge = record(1);
    huge["message"]["content"] = Value::String("x".repeat(3 * 1024 * 1024));
    let (_dir, path) = write_file(&[record(0), huge.clone(), record(2)], false);
    let mut reader = open(&path);
    let limits = PageLimits { max_entries: 1 };
    let page = reader.read(None, limits).unwrap();
    assert_eq!(ids(&page), ["e2"]);
    let older = reader.read(page.next_older.as_ref(), limits).unwrap();
    assert_eq!(ids(&older), ["e1"]);
    assert_eq!(older.entries[0].meta.raw, huge);
    let root = reader.read(older.next_older.as_ref(), limits).unwrap();
    assert_eq!(ids(&root), ["e0"]);
    assert!(root.next_older.is_none());
}

#[test]
fn duplicate_ids_in_a_page_are_rejected() {
    let (_dir, path) = write_file(&[record(0), record(0)], false);
    assert!(matches!(
        open(&path).read(None, PageLimits::default()),
        Err(PageError::InvalidRecord)
    ));
}

#[test]
fn malformed_record_and_invalid_limits_fail_without_empty_success() {
    let (_dir, path) = write_file(&[json!({"type":"future","id":7,"parentId":null})], false);
    let mut reader = open(&path);
    assert!(matches!(
        reader.read(None, PageLimits::default()),
        Err(PageError::InvalidRecord)
    ));
    assert!(matches!(
        reader.read(None, PageLimits { max_entries: 0 }),
        Err(PageError::InvalidLimits)
    ));
    let (_dir, path) = write_file(&[record(0)], false);
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"{unfinished")
        .unwrap();
    assert!(matches!(
        open(&path).read(None, PageLimits::default()),
        Err(PageError::InvalidRecord)
    ));
}

#[test]
fn catalog_index_serves_a_saved_window_and_exact_history_from_one_revision() {
    let (_dir, path) = write_file(&(0..5).map(record).collect::<Vec<_>>(), false);
    let catalog = PiCatalog::with_model_reader(Arc::new(|_| {
        panic!("history reads must not need a model catalog")
    }));
    let identity = NativeSessionIdentity::new(SessionId::new("s"), NativeSessionRef::file(&path));
    let mut index = catalog
        .open_history_index(
            Path::new("/workspace"),
            &identity,
            HistoryIndexLimits::new(64 * 1024, 16).unwrap(),
        )
        .unwrap();
    let limits = HistoryPageLimits::new(2).unwrap();
    let window = index
        .saved_window(limits)
        .unwrap()
        .expect("plain messages support a cold window");
    assert_eq!(window.canonical_messages, ["e0", "e1", "e2", "e3", "e4"]);
    assert_eq!(window.leaf_id, "e4");
    assert_eq!(window.omitted_entries, 3);
    assert_eq!(window.omitted_timeline_items, 3);
    let exact = index.read_exact_history(None).unwrap();
    assert_eq!(exact.entries.len(), 5);
    assert_eq!(exact.entries[3..], window.entries);
    assert_eq!(
        index.read_exact_history(Some("e0")).unwrap().entries,
        exact.entries[1..]
    );
    assert_eq!(index.read(None, limits).unwrap().entries, window.entries);
    let replacement = path.with_file_name("replacement.jsonl");
    std::fs::copy(&path, &replacement).unwrap();
    std::fs::rename(&replacement, &path).unwrap();
    assert!(matches!(
        index.saved_window(limits),
        Err(HistoryPageError::ResetRequired)
    ));
    assert!(matches!(
        index.read_exact_history(None),
        Err(HistoryPageError::ResetRequired)
    ));
}

#[test]
fn generic_catalog_port_replays_pages_and_rejects_foreign_or_changed_sources() {
    let (_dir, path) = write_file(&(0..5).map(record).collect::<Vec<_>>(), false);
    let catalog = PiCatalog::with_model_reader(Arc::new(|_| panic!("no model read")));
    let catalog: &dyn AgentCatalog = &catalog;
    let identity = NativeSessionIdentity::new(SessionId::new("s"), NativeSessionRef::file(&path));
    let workspace = Path::new("/workspace");
    assert!(matches!(
        catalog.open_history_pages(workspace, &identity, HistoryOpenLimits::new(8).unwrap()),
        Err(HistoryPageError::ScanLimit)
    ));
    let mut first = catalog
        .open_history_pages(workspace, &identity, HistoryOpenLimits::default())
        .unwrap();
    let mut second = catalog
        .open_history_pages(workspace, &identity, HistoryOpenLimits::default())
        .unwrap();
    let limits = HistoryPageLimits::new(2).unwrap();
    let tail = first.read(None, limits).unwrap();
    assert_eq!(
        tail.entries
            .iter()
            .map(|e| e.meta.id.as_deref().unwrap())
            .collect::<Vec<_>>(),
        ["e3", "e4"]
    );
    let cursor = tail.next_older.unwrap();
    assert!(matches!(
        second.read(Some(&cursor), limits),
        Err(HistoryPageError::ForeignContinuation)
    ));
    let page = first.read(Some(&cursor), limits).unwrap();
    let replay = first.read(Some(&cursor), limits).unwrap();
    assert_eq!(page.entries, replay.entries);
    assert_eq!(
        page.entries
            .iter()
            .map(|e| e.meta.id.as_deref().unwrap())
            .collect::<Vec<_>>(),
        ["e1", "e2"]
    );
    use std::io::Write as _;
    writeln!(
        std::fs::OpenOptions::new().append(true).open(path).unwrap(),
        "{}",
        record(5)
    )
    .unwrap();
    assert!(matches!(
        first.read(None, limits),
        Err(HistoryPageError::ResetRequired)
    ));
}

#[cfg(unix)]
#[test]
fn opening_a_fifo_is_rejected_without_waiting_for_a_writer() {
    use std::os::unix::ffi::OsStrExt as _;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("not-a-session");
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: CString is NUL-terminated and lives through the call; new owned path.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    assert!(matches!(
        SavedHistoryPages::open(&path, &SessionId::new("s"), Path::new("/workspace")),
        Err(PageError::InvalidHeader)
    ));
}

#[test]
fn anchored_tail_starts_strictly_before_the_anchor_and_chains_without_gaps() {
    let records = (0..8).map(record).collect::<Vec<_>>();
    let (_dir, path) = write_file(&records, false);
    let mut reader = open(&path);
    let limits = || PageLimits { max_entries: 2 };
    let mut page = reader.read_before_entry("e6", limits()).unwrap();
    let mut result = Vec::new();
    loop {
        assert!(page.entries.len() <= 2);
        result.splice(0..0, page.entries.iter().map(|e| e.meta.raw.clone()));
        let Some(next) = page.next_older else { break };
        page = reader.read(Some(&next), limits()).unwrap();
    }
    assert_eq!(result, records[..6].to_vec());
}

#[test]
fn anchor_lookup_crosses_large_records_and_remains_exclusive() {
    let mut loaded = record(1);
    loaded["message"]["content"] = Value::String("x".repeat(17 * 1024 * 1024));
    let (_dir, path) = write_file(&[record(0), loaded], false);
    let page = open(&path)
        .read_before_entry("e1", PageLimits { max_entries: 1 })
        .unwrap();
    assert_eq!(ids(&page), ["e0"]);
    assert!(page.next_older.is_none());
}

#[test]
fn anchor_at_first_record_yields_an_exhausted_empty_tail() {
    let records = (0..3).map(record).collect::<Vec<_>>();
    let (_dir, path) = write_file(&records, false);
    let page = open(&path)
        .read_before_entry("e0", PageLimits::default())
        .unwrap();
    assert!(page.entries.is_empty());
    assert!(page.next_older.is_none());
}

#[test]
fn unknown_anchor_and_session_header_are_not_found() {
    let records = (0..3).map(record).collect::<Vec<_>>();
    let (_dir, path) = write_file(&records, false);
    let mut reader = open(&path);
    assert!(matches!(
        reader.read_before_entry("missing", PageLimits::default()),
        Err(PageError::AnchorNotFound)
    ));
    assert!(matches!(
        reader.read_before_entry("s", PageLimits::default()),
        Err(PageError::AnchorNotFound)
    ));
    assert!(matches!(
        reader.read_before_entry("", PageLimits::default()),
        Err(PageError::AnchorNotFound)
    ));
}

#[test]
fn anchor_text_inside_another_record_does_not_match() {
    let mut records = (0..8).map(record).collect::<Vec<_>>();
    records[7]["message"]["content"] = Value::String(r#"{"type":"message","id":"e4"}"#.into());
    let (_dir, path) = write_file(&records, false);
    let page = open(&path)
        .read_before_entry("e4", PageLimits::default())
        .unwrap();
    let raw = page
        .entries
        .iter()
        .map(|e| e.meta.raw.clone())
        .collect::<Vec<_>>();
    assert_eq!(raw, records[..4].to_vec());
}

#[test]
fn soft_byte_budget_splits_multi_record_pages_and_allows_single_large_entry() {
    let mut small_a = record(0);
    small_a["message"]["content"] = Value::String("a".repeat(200));
    let mut big = record(1);
    big["message"]["content"] = Value::String("b".repeat(1200));
    let mut small_b = record(2);
    small_b["message"]["content"] = Value::String("c".repeat(200));
    let (_dir, path) = write_file(&[small_a, big, small_b], false);
    let mut reader = open(&path);
    let limits = HistoryPageLimits::new(10)
        .unwrap()
        .with_soft_byte_budget(500, 2000)
        .unwrap();

    // First page gets small_b; big would push it past soft target 500.
    let p1 = reader.read_window(None, None, limits).unwrap();
    assert_eq!(ids(&p1), ["e2"]);
    let c1 = p1.next_older.expect("cursor before big");

    // Second page returns big alone even though big > soft target 500.
    let p2 = reader.read_window(Some(&c1), None, limits).unwrap();
    assert_eq!(ids(&p2), ["e1"]);
    let c2 = p2.next_older.expect("cursor before small_a");

    // Third page returns small_a and ends.
    let p3 = reader.read_window(Some(&c2), None, limits).unwrap();
    assert_eq!(ids(&p3), ["e0"]);
    assert!(p3.next_older.is_none());
}
