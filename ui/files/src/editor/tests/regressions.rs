use std::sync::atomic::AtomicUsize;

use octarium_api::identity::FileKey;
use octarium_domain::files::{DraftAdapterError, DraftSourceState, FileDraft};

use super::*;

fn restored(scope: &FilesScope) -> FileDraft {
    FileDraft {
        workspace_id: scope.workspace.workspace.clone(),
        session_id: None,
        file_id: WorkspaceFileId::new("deleted.rs").unwrap(),
        revision: 7,
        text: "recover me 中文".into(),
        baseline_text: Some("base".into()),
        baseline_fingerprint: Some(fingerprint(1)),
        line_ending: octarium_domain::files::LineEnding::CrLf,
        source_state: DraftSourceState::Deleted,
    }
}
#[test]
fn restart_restores_deleted_source_without_file_tree_or_session_selection() {
    let scope = scope();
    let drafts = Arc::new(Drafts::default());
    let draft = restored(&scope);
    drafts.0.lock().unwrap().insert(
        FileKey {
            workspace: scope.workspace.clone(),
            file: draft.file_id.clone(),
        },
        draft,
    );
    let editor = Editor::spawn(
        scope,
        Arc::new(|_| panic!("draft restore must not read source files")),
        drafts,
        Arc::new(AtomicU64::new(1)),
    )
    .unwrap();
    let view = wait(&editor, |view| {
        view.documents
            .first()
            .is_some_and(|document| document.editable)
    });
    assert_eq!(view.documents[0].text, "recover me 中文");
    assert!(view.documents[0].deleted);
}
#[test]
fn dropping_frontend_immediately_after_admitted_edit_preserves_last_mailbox_value() {
    let scope = scope();
    let drafts = Arc::new(Drafts::default());
    let editor = Editor::spawn(
        scope,
        execute(),
        drafts.clone(),
        Arc::new(AtomicU64::new(1)),
    )
    .unwrap();
    let scope = editor.view().scope.unwrap_or_else(super::scope);
    // The actor may not have published its scope yet; use its captured key.
    let scope = FilesScope {
        workspace: editor.workspace().clone(),
        ..scope
    };
    editor
        .open(scope.clone(), WorkspaceFileId::new("file.rs").unwrap())
        .unwrap();
    let doc = wait(&editor, |view| {
        view.documents.first().is_some_and(|row| row.editable)
    })
    .documents[0]
        .clone();
    editor
        .edit(
            doc.file.clone(),
            doc.incarnation,
            "last admitted edit".into(),
        )
        .unwrap();
    drop(editor);
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        if drafts
            .0
            .lock()
            .unwrap()
            .values()
            .any(|draft| draft.text == "last admitted edit")
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        thread::sleep(Duration::from_millis(4));
    }
}
struct GatedDrafts {
    base: Drafts,
    calls: AtomicUsize,
    started: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
}
impl FilesClientPersistence for GatedDrafts {
    fn load_file(&self, key: &FileKey) -> Result<Option<FileDraft>, DraftAdapterError> {
        self.base.load_file(key)
    }
    fn store_file(&self, key: &FileKey, draft: FileDraft) -> Result<u64, DraftAdapterError> {
        self.base.store_file(key, draft)
    }
    fn remove_file(&self, key: &FileKey, revision: u64) -> Result<(), DraftAdapterError> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            self.started.send(()).unwrap();
            self.release.lock().unwrap().recv().unwrap();
        }
        self.base.remove_file(key, revision)
    }
}
#[test]
fn late_native_edit_returns_close_retirement_to_a_decision() {
    let scope = scope();
    let (started, observed) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let drafts = Arc::new(GatedDrafts {
        base: Drafts::default(),
        calls: AtomicUsize::new(0),
        started,
        release: Mutex::new(released),
    });
    let (_sink, complete) = draft_sink();
    let mut document = Document::new(
        scope.workspace.clone(),
        WorkspaceFileId::new("late.rs").unwrap(),
        1,
        drafts,
        complete,
    )
    .unwrap();
    let Operation::Load { request, .. } = document.load().unwrap() else {
        panic!()
    };
    document.outcome(Ok(Reply::Loaded(
        request.generation,
        Ok(loaded(document.file.clone())),
    )));
    observed.recv_timeout(Duration::from_secs(2)).unwrap();
    document.action(EditorAction::Close);
    assert!(document.close_retiring());
    document.edit("late native edit".into(), 9);
    assert!(!document.close_retiring());
    assert!(document.view().close_requested);
    assert!(!document.closed);
    release.send(()).unwrap();
}
#[test]
fn cancel_retirement_repersists_dirty_buffer_after_already_admitted_removal() {
    let scope = scope();
    let (started, observed) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let drafts = Arc::new(GatedDrafts {
        base: Drafts::default(),
        calls: AtomicUsize::new(0),
        started,
        release: Mutex::new(released),
    });
    let (sink, complete) = draft_sink();
    let mut document = Document::new(
        scope.workspace.clone(),
        WorkspaceFileId::new("file.rs").unwrap(),
        1,
        drafts.clone(),
        complete,
    )
    .unwrap();
    let Operation::Load { request, .. } = document.load().unwrap() else {
        panic!()
    };
    document.outcome(Ok(Reply::Loaded(
        request.generation,
        Ok(loaded(document.file.clone())),
    )));
    observed.recv_timeout(Duration::from_secs(2)).unwrap(); // earlier clean retirement is still blocked
    document.edit("still owned".into(), 9);
    document.action(EditorAction::Close);
    document.action(EditorAction::DiscardAndClose);
    document.action(EditorAction::CancelClose);
    release.send(()).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        document.pump(&sink);
        if drafts
            .base
            .0
            .lock()
            .unwrap()
            .values()
            .any(|draft| draft.text == "still owned")
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        thread::sleep(Duration::from_millis(4));
    }
    assert!(!document.closed);
    assert!(document.view().editable);
}
