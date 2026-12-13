use super::*;
use crate::surface::tests::{host, key};
use nsh_core::{
    ApproxTextEngine, Core, EventKind, EventPayload, MountItem, PayloadValue, element::Root,
};

thread_local! {
    static ROOT: RefCell<PathBuf> = RefCell::default();
    static CALLS: Cell<usize> = const { Cell::new(0) };
}

#[component]
fn RemoteForm() -> impl IntoElement {
    let host = host();
    let hosts = computed(|| {
        let registry = ServiceId {
            backend: key().workspace.backend,
            epoch: 77,
        };
        vec![DraftHost {
            label: "Remote".into(),
            projects: Vec::new(),
            registry: registry.clone(),
            registration: Some(RegistrationHost {
                request: 18,
                registry,
                local: false,
            }),
        }]
    });
    let local = LocalDraft::open(ROOT.with_borrow(Clone::clone), hosts);
    host.services()
        .register(Rc::new(DraftRegistration(Rc::new(move |source, path| {
            assert_eq!(source.request, 18);
            assert_eq!(source.registry.epoch, 77);
            assert!(!source.local);
            assert_eq!(path, PathBuf::from("/remote/项目"));
            CALLS.set(CALLS.get() + 1);
            Ok(Box::new(move || {
                Ok(Some(ProjectId::from_persisted_path(&path).unwrap()))
            }))
        }))));
    let controls = local.settings(&host);
    let registration = local.registration(&host, controls);
    effect(move || {
        if local.ready.get() {
            untracked(|| (registration.add.select)());
        }
    });
    registration.form
}

#[tokio::test]
async fn remote_project_requires_absolute_committed_input_and_selects_the_receipted_id() {
    let root = tempfile::tempdir().unwrap();
    ROOT.set(root.path().to_path_buf());
    CALLS.set(0);
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(900.), Points(700.)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<RemoteForm>(|| ()));
    let mut input = None;
    for _ in 0..100 {
        core.run_component_tasks();
        if let Some(batch) = core.commit() {
            for item in batch.items {
                if let MountItem::Create {
                    id,
                    kind: nsh_core::ViewKind::Input,
                } = item
                {
                    input = Some(id);
                }
            }
        }
        if input.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let id = input.expect("remote path field");
    for (count, value, composing) in [
        (1, "relative", false),
        (2, "/remote/项目", true),
        (3, "/remote/项目", false),
    ] {
        let text = EventPayload::Text {
            text: value.into(),
            count,
        };
        core.input_changed(id, value, count);
        assert!(core.component_event(id, EventKind::ChangeText, &text));
        assert!(core.component_event(
            id,
            EventKind::CompositionChange,
            &EventPayload::Map(vec![("composing", PayloadValue::Bool(composing))])
        ));
        assert!(core.component_event(id, EventKind::SubmitEditing, &text));
        core.run_component_tasks();
        let _ = core.commit();
        if count < 3 {
            assert_eq!(CALLS.get(), 0);
        }
    }
    let store = WorkspaceDraftStore::open(root.path()).unwrap();
    for _ in 0..100 {
        core.run_component_tasks();
        let _ = core.commit();
        if let Some(project) = store
            .load(store.primary_window())
            .unwrap()
            .await
            .unwrap()
            .and_then(|d| d.content.project_selection)
        {
            assert_eq!(
                project.project.as_path(),
                std::path::Path::new("/remote/项目")
            );
            assert_eq!(CALLS.get(), 1);
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("project selection was not saved");
}
