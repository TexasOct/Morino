//! Read attachment batches off the UI thread and publish once to the originating draft.
use std::{cell::RefCell, rc::Rc};

use nsh_core::{
    element::{blocking, pick_paths},
    file_dialog::OpenDialog,
    prelude::*,
};
use octarium_api::{
    WorkspaceKey,
    workspace::drafts::{WorkspaceDraftAttachment, WorkspaceDraftContent, validate_content},
};
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_kit::{design::FeedbackLevel, occlusion::Occlusion};
use octarium_ui_surface::plugin::{HostBridge, HostCommand};

use super::super::worker::SessionBinding;
use super::local;
use crate::{
    composer::{
        protocol::AttachmentPaste,
        view::{DraftAttachment, attachment_paste_sources},
    },
    controller::{AttachmentSource, MAX_COMPOSER_ATTACHMENTS, load_workspace_attachment},
};
type Locale = ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>;

pub(super) struct Actions {
    pub entries: Signal<Vec<DraftAttachment>>,
    pub importing: Signal<bool>,
    pub pick: Rc<dyn Fn()>,
    pub remove: Rc<dyn Fn(u64)>,
    pub disabled: Memo<bool>,
    pub paste: Rc<dyn Fn(AttachmentPaste)>,
}
pub(super) fn actions(
    state: Rc<SessionBinding>,
    host: &HostBridge,
    key: Option<WorkspaceKey>,
    local: Option<Rc<local::LocalDraft>>,
    original: Vec<DraftAttachment>,
    body: Signal<String>,
) -> Actions {
    let copy = host.snapshot.locale;
    let next = signal(
        original
            .iter()
            .map(|entry| entry.occurrence)
            .max()
            .unwrap_or_default(),
    );
    let entries = signal(original);
    let importing = signal(false);
    let busy = local
        .as_ref()
        .map(|d| d.sending)
        .unwrap_or(state.drafts.busy);
    let scope = state.scope;
    let occlusion = use_context::<Occlusion>();
    let target = key.clone();
    let disabled = computed(move || {
        importing.get()
            || busy.get()
            || occlusion.is_some_and(Occlusion::blocked)
            || (target.is_some() && scope.with(|s| s.workspace != target))
    });
    let publish = Rc::new(move |items: Vec<DraftAttachment>| {
        if let Some(local) = &local {
            local.attachments(&items);
            entries.set(items);
            return;
        }
        let Some(key) = &key else { return };
        let mut docs = state.drafts.documents.borrow_mut();
        let doc = docs.entry(key.clone()).or_default();
        doc.entries = items.clone();
        doc.revision += 1;
        drop(docs);
        state.drafts.editing.set(true);
        entries.set(items);
    });
    let remove = {
        let publish = publish.clone();
        Rc::new(move |id| {
            if disabled.get_untracked() {
                return;
            }
            let mut items = entries.get_untracked();
            items.retain(|item| item.occurrence != id);
            publish(items);
        })
    };
    let host = host.clone();
    let owner = Owner::current();
    let start = Rc::new(move |sources: Sources| {
        if disabled.get_untracked() {
            return;
        }
        let origin = scope.get_untracked();
        let host = host.clone();
        let publish = publish.clone();
        let count = entries.with_untracked(Vec::len);
        importing.set(true);
        owner.run(|| {
            spawn(async move {
                let sources = sources.resolve().await;
                if scope.try_get() != Some(origin.clone()) {
                    importing.try_set(false);
                    return;
                }
                let result = import(count, sources).await;
                if !importing.try_set(false)
                    || scope.try_get() != Some(origin)
                    || busy.get_untracked()
                {
                    return;
                }
                match result.and_then(|added| {
                    fit(body.get_untracked(), entries.get_untracked(), added, next)
                }) {
                    Ok(Some(items)) => publish(items),
                    Ok(None) => {}
                    Err(message) => host.dispatch(HostCommand::ShowToast {
                        message,
                        level: FeedbackLevel::Error,
                    }),
                }
            })
        });
    });
    let picker = start.clone();
    Actions {
        entries,
        importing,
        disabled,
        remove,
        pick: Rc::new(move || picker(Sources::Picker(copy))),
        paste: Rc::new(move |paste| start(Sources::Clipboard(Box::new(paste)))),
    }
}
fn fit(
    text: String,
    mut items: Vec<DraftAttachment>,
    added: Vec<WorkspaceDraftAttachment>,
    next: Signal<u64>,
) -> Result<Option<Vec<DraftAttachment>>, UiText> {
    if added.is_empty() {
        return Ok(None);
    }
    let mut draft = WorkspaceDraftContent::default();
    draft.payload.text = text;
    draft.payload.attachments = items.iter().map(|i| i.attachment.clone()).collect();
    draft.payload.attachments.extend(added);
    validate_content(&draft).map_err(|_| too_large())?;
    let mut occurrence = next.get_untracked();
    for attachment in draft.payload.attachments.into_iter().skip(items.len()) {
        occurrence += 1;
        items.push(DraftAttachment {
            occurrence,
            attachment,
        });
    }
    next.set(occurrence);
    Ok(Some(items))
}
enum Sources {
    Picker(Locale),
    Clipboard(Box<AttachmentPaste>),
}

impl Sources {
    async fn resolve(self) -> Result<Vec<AttachmentSource>, UiText> {
        match self {
            Self::Picker(copy) => Ok(pick_paths(OpenDialog::files().multiple(true).button_label(
                copy.with(|i| i.borrow_mut().tr(MessageId::ComposerAttachmentAdd, &[])),
            ))
            .await
            .map_err(UiText::from)?
            .unwrap_or_default()
            .into_iter()
            .map(AttachmentSource::Path)
            .collect()),
            Self::Clipboard(paste) => attachment_paste_sources(*paste),
        }
    }
}

async fn import(
    count: usize,
    sources: Result<Vec<AttachmentSource>, UiText>,
) -> Result<Vec<WorkspaceDraftAttachment>, UiText> {
    let sources = sources?;
    if sources.is_empty() {
        return Ok(Vec::new());
    }
    if count.saturating_add(sources.len()) > MAX_COMPOSER_ATTACHMENTS {
        return Err(too_large());
    }
    blocking(move || {
        let mut draft = WorkspaceDraftContent::default();
        for source in sources {
            draft
                .payload
                .attachments
                .push(load_workspace_attachment(source)?);
            // Bound retained bytes while reading, not just at the end of the batch.
            validate_content(&draft).map_err(|_| too_large())?;
        }
        Ok(draft.payload.attachments)
    })
    .await
    .unwrap_or_else(|_| Err(UiText::message(MessageId::ComposerAttachmentReaderStopped)))
}

fn too_large() -> UiText {
    UiText::message(MessageId::WorkspaceDraftSendAttachmentsTooLarge)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::reactive::Runtime;

    fn file() -> WorkspaceDraftAttachment {
        WorkspaceDraftAttachment::TextFile {
            name: "notes.txt".into(),
            text: "example".into(),
        }
    }

    #[test]
    fn duplicate_files_have_separate_ids_and_invalid_batches_leave_the_counter_unchanged() {
        let runtime = Runtime::default();
        let _enter = runtime.enter();
        let next = signal(0);
        let mut entries = fit(String::new(), vec![], vec![file(), file()], next)
            .unwrap()
            .unwrap();
        assert_eq!(entries[0].occurrence, 1);
        assert_eq!(entries[1].occurrence, 2);
        entries.remove(0);
        assert!(
            fit(
                "x".repeat(4 * 1024 * 1024),
                entries.clone(),
                vec![file()],
                next
            )
            .is_err()
        );
        assert_eq!(next.get(), 2);
        let items = fit(String::new(), entries, vec![file()], next)
            .unwrap()
            .unwrap();
        assert_eq!(
            items.iter().map(|i| i.occurrence).collect::<Vec<_>>(),
            [2, 3]
        );
    }
}
