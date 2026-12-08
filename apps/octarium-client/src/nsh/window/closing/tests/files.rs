//! In-memory source/draft adapters exercise the unchanged real Editor actor and
//! the window's typed FileClose decision path. No filesystem or backend process.
use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use octarium_ui_files::editor::EditorAction;

use octarium_ui_files::editor::Editor;

use octarium_api::{WorkspaceKey, files::FilesClientPersistence, identity::FileKey};
use octarium_domain::{
    files::{
        DraftAdapterError, EditableText, FileDraft, FileFingerprint, FileOperationError,
        FileSaveRequest, LineEnding,
    },
    workspace::WorkspaceFileId,
};
use octarium_ui_files::{browser::FilesScope, editor::source::SourceFiles};

use crate::nsh::window::closing::tests::*;

#[derive(Default)]
struct Drafts(Mutex<HashMap<FileKey, FileDraft>>);
impl FilesClientPersistence for Drafts {
    fn load_workspace(
        &self,
        workspace: &WorkspaceKey,
    ) -> Result<(Vec<FileDraft>, Vec<String>), DraftAdapterError> {
        Ok((
            self.0
                .lock()
                .unwrap()
                .iter()
                .filter(|(k, _)| &k.workspace == workspace)
                .map(|(_, v)| v.clone())
                .collect(),
            vec![],
        ))
    }
    fn load_file(&self, key: &FileKey) -> Result<Option<FileDraft>, DraftAdapterError> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn store_file(&self, key: &FileKey, draft: FileDraft) -> Result<u64, DraftAdapterError> {
        let revision = draft.revision;
        self.0.lock().unwrap().insert(key.clone(), draft);
        Ok(revision)
    }
    fn remove_file(&self, key: &FileKey, through: u64) -> Result<(), DraftAdapterError> {
        let mut drafts = self.0.lock().unwrap();
        if drafts.get(key).is_some_and(|d| d.revision <= through) {
            drafts.remove(key);
        }
        Ok(())
    }
}
#[derive(Default)]
struct Source {
    saves: AtomicU64,
}
fn fingerprint() -> FileFingerprint {
    FileFingerprint {
        size: 4,
        modified_nanos: None,
        identity: None,
        content_digest: [1; 32],
    }
}
impl SourceFiles for Source {
    fn resolve(&self, file: WorkspaceFileId) -> Result<WorkspaceFileId, String> {
        Ok(file)
    }
    fn load(&self, file: &WorkspaceFileId) -> Result<EditableText, FileOperationError> {
        Ok(EditableText {
            file_id: file.clone(),
            text: "base".into(),
            fingerprint: fingerprint(),
            line_ending: LineEnding::Lf,
            logical_lines: 1,
        })
    }
    fn save(&self, _: FileSaveRequest) -> Result<FileFingerprint, FileOperationError> {
        self.saves.fetch_add(1, Ordering::Relaxed);
        Ok(fingerprint())
    }
    fn stat(&self, _: &WorkspaceFileId) -> Result<FileFingerprint, FileOperationError> {
        Ok(fingerprint())
    }
}
fn wait(mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !predicate() {
        assert!(Instant::now() < deadline, "in-memory file actor timed out");
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn decision(action: EditorAction) {
    run(move || {
        let transport = Transport::new(1);
        let (state, harness) = setup(&transport);
        let scope = FilesScope {
            workspace: key().workspace,
            request: 1,
            incarnation: 1,
        };
        let source = Arc::new(Source::default());
        let editor = Editor::start(
            scope.clone(),
            source.clone(),
            Arc::new(Drafts::default()),
            Arc::new(AtomicU64::new(1)),
        )
        .unwrap();
        let file = WorkspaceFileId::new("fixture.rs").unwrap();
        editor.open(scope, file.clone()).unwrap();
        wait(|| editor.view().documents.first().is_some_and(|d| d.editable));
        let incarnation = editor.view().documents[0].incarnation;
        editor
            .edit(file.clone(), incarnation, "dirty".into())
            .unwrap();
        wait(|| {
            editor
                .view()
                .documents
                .first()
                .is_some_and(|d| d.text == "dirty")
        });
        harness.add_editor(editor.clone());
        let pane = Pane::new(&state.for_leaf(0));
        pane.open_file(PaneItem::file(file.clone()));
        pane.close(&PaneItem::file(file.clone()));
        let queue = state.closes.get();
        let id = queue.requests[0].id;
        assert_eq!(queue.requests[0].phase, ClosePhase::Pending);
        assert!(
            queue.foreground(&[]).is_none(),
            "wait for the editor, not a generic prompt"
        );
        wait(|| {
            state.poll_close_jobs();
            state.close_decisions.get_untracked().contains(&id)
        });
        assert_eq!(
            state.closes.with(|q| {
                q.foreground(&state.close_decisions.get_untracked())
                    .map(|r| r.id)
            }),
            Some(id),
        );
        assert!(editor.view().documents.iter().any(|d| d.file == file));
        assert!(pane.items().get().contains(&PaneItem::file(file.clone())));
        state.decide_file_close(id, action);
        if action == EditorAction::CancelClose {
            wait(|| {
                state.poll_close_jobs();
                state.closes.get().requests.is_empty()
            });
            assert!(editor.view().documents.iter().any(|d| d.file == file));
            assert!(pane.items().get().contains(&PaneItem::file(file)));
        } else {
            wait(|| {
                state.poll_close_jobs();
                state.closes.get().requests.is_empty()
            });
            assert!(!editor.view().documents.iter().any(|d| d.file == file));
            assert!(!pane.items().get().contains(&PaneItem::file(file)));
        }
        assert_eq!(
            source.saves.load(Ordering::Relaxed),
            u64::from(action == EditorAction::SaveAndClose)
        );
        assert!(
            transport.commands.lock().unwrap().is_empty(),
            "file decision must not close another session"
        );
    });
}
#[test]
fn actual_file_save_decision_settles_only_after_original_editor_close() {
    decision(EditorAction::SaveAndClose);
}
#[test]
fn actual_file_discard_decision_settles_original_document() {
    decision(EditorAction::DiscardAndClose);
}
#[test]
fn actual_file_keep_open_decision_retains_document_and_tab() {
    decision(EditorAction::CancelClose);
}
