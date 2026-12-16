use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Barrier, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use octarium_api::{
    ErrorCode,
    workspace::drafts::{
        WorkspaceDraftAttachment, WorkspaceDraftModel, WorkspaceDraftPayload,
        WorkspaceDraftSettings,
    },
};

use octarium_agent_protocol::{
    AgentAvailability, AgentCapabilities, AgentCatalog, AgentCatalogError, AgentFactory,
    AgentIdentity, AgentKey, AgentProfile, AgentRegistration, AgentRegistry, AgentRuntimeHost,
    AgentUnavailable, AvailableModel, CapturedHistory, ModelCapabilities, ModelCatalog,
    ModelDefaults, ModelIdentity, NativeSessionRef, SavedOpening, SavedSession, ThinkingLevel,
    UnavailableReason, WorkspaceReservationInputPolicy,
};
use octarium_domain::SessionId;

use octarium_agents::AgentDirectory;

use crate::test_support::{Trace, fixture, registry};

struct Product {
    reads: AtomicUsize,
    unavailable: AtomicBool,
    fail: AtomicBool,
    first_read: Option<(Arc<Barrier>, Arc<Barrier>)>,
    catalog: Mutex<ModelCatalog>,
    key: &'static str,
}
impl AgentProfile for Product {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new(self.key),
            display_name: "Test".into(),
            version: Default::default(),
        }
    }
    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::none()
    }
    fn availability(&self) -> AgentAvailability {
        if self.unavailable.load(Ordering::SeqCst) {
            AgentAvailability::Unavailable(AgentUnavailable {
                reason: UnavailableReason::NotInstalled,
                hint: None,
            })
        } else {
            // An explicit successful catalog read supplies discovery evidence;
            // Unknown by itself never does (native Codex uses this state).
            AgentAvailability::Unknown
        }
    }
    fn workspace_reservation_input_policy(&self) -> Option<WorkspaceReservationInputPolicy> {
        Some(WorkspaceReservationInputPolicy {
            max_text_bytes: Some(64 * 1024),
        })
    }
}
impl AgentFactory for Product {
    fn host(&self) -> Box<dyn AgentRuntimeHost> {
        panic!("preflight must never construct a runtime")
    }
}
impl AgentCatalog for Product {
    fn storage_root(&self, _: &Path) -> Result<PathBuf, AgentCatalogError> {
        panic!("no storage discovery")
    }
    fn saved_sessions(&self, _: &Path, _: &Path) -> Result<Vec<SavedSession>, AgentCatalogError> {
        panic!("no session discovery")
    }
    fn open_saved(
        &self,
        _: &Path,
        _: &SessionId,
        _: &NativeSessionRef,
    ) -> Result<SavedOpening, AgentCatalogError> {
        panic!("no saved opening")
    }
    fn read_captured(
        &self,
        _: &Path,
        _: &SessionId,
        _: &NativeSessionRef,
        _: &[u8],
    ) -> Result<CapturedHistory, AgentCatalogError> {
        panic!("no history read")
    }
    fn model_catalog(&self, _: &Path) -> Result<ModelCatalog, AgentCatalogError> {
        let read = self.reads.fetch_add(1, Ordering::SeqCst);
        if read == 0
            && let Some((entered, release)) = &self.first_read
        {
            entered.wait();
            release.wait();
            return Ok(self.catalog.lock().unwrap().clone());
        }
        if self.fail.load(Ordering::SeqCst) {
            Err(AgentCatalogError::Unsupported)
        } else {
            Ok(self.catalog.lock().unwrap().clone())
        }
    }
}
fn setup(first_read: Option<(Arc<Barrier>, Arc<Barrier>)>) -> (AgentDirectory, Arc<Product>) {
    setup_for("test", first_read)
}

fn setup_for(
    key: &'static str,
    first_read: Option<(Arc<Barrier>, Arc<Barrier>)>,
) -> (AgentDirectory, Arc<Product>) {
    let identity = ModelIdentity::new("provider", "model");
    let product = Arc::new(Product {
        reads: AtomicUsize::new(0),
        unavailable: AtomicBool::new(false),
        fail: AtomicBool::new(false),
        first_read,
        key,
        catalog: Mutex::new(ModelCatalog {
            models: vec![AvailableModel {
                provider: identity.provider.clone(),
                id: identity.id.clone(),
                name: "Model".into(),
                reasoning: true,
                metadata: Default::default(),
            }],
            capabilities: vec![ModelCapabilities {
                model: identity.clone(),
                levels: vec![ThinkingLevel::Low, ThinkingLevel::High],
                default_thinking: ThinkingLevel::Low,
                continuation_thinking: ThinkingLevel::Low,
                virtual_model: false,
            }],
            default: ModelDefaults {
                model: Some(identity),
                thinking: Some(ThinkingLevel::Low),
            },
            session_options: Vec::new(),
        }),
    });
    let mut registry = AgentRegistry::new();
    registry
        .register(
            AgentRegistration::new(product.clone(), product.clone()).with_catalog(product.clone()),
        )
        .unwrap();
    (
        AgentDirectory::new(registry, AgentKey::new(key)).unwrap(),
        product,
    )
}
fn payload() -> WorkspaceDraftPayload {
    WorkspaceDraftPayload {
        text: "original".into(),
        attachments: vec![],
    }
}
fn settings() -> WorkspaceDraftSettings {
    WorkspaceDraftSettings {
        model: Some(WorkspaceDraftModel {
            provider: "provider".into(),
            id: "model".into(),
        }),
        thinking: Some("high".into()),
        options: Vec::new(),
    }
}

#[test]
fn cached_preflight_is_no_spawn_project_scoped_and_shared_across_directory_scopes() {
    let f = fixture();
    let (directory, product) = setup(None);
    let preflight = directory.workspace_reservation_preflight(&f.project);
    assert_eq!(
        preflight
            .validate_session("test", &settings(), &payload())
            .unwrap_err()
            .code,
        ErrorCode::Unsupported
    );
    assert_eq!(product.reads.load(Ordering::SeqCst), 0);
    directory
        .project_settings(&f.registry, &f.project, Some("test"))
        .unwrap();
    let scoped = directory.scoped(f.registry.clone(), f.workspace.clone());
    scoped
        .workspace_reservation_preflight(&f.project)
        .validate_session("test", &settings(), &payload())
        .unwrap();
    preflight
        .validate_session("test", &WorkspaceDraftSettings::default(), &payload())
        .unwrap();
    let other =
        octarium_domain::workspace::ProjectId::from_persisted_path(&f.root.join("other")).unwrap();
    assert!(
        directory
            .workspace_reservation_preflight(&other)
            .validate_session("test", &settings(), &payload())
            .is_err()
    );
    assert!(
        preflight
            .validate_session("missing", &settings(), &payload())
            .is_err()
    );
    assert_eq!(product.reads.load(Ordering::SeqCst), 1);
    product.unavailable.store(true, Ordering::SeqCst);
    assert!(
        preflight
            .validate_session("test", &settings(), &payload())
            .is_err()
    );
    assert_eq!(product.reads.load(Ordering::SeqCst), 1);
}

#[test]
fn cached_preflight_matches_provider_model_and_known_thinking_without_discovery() {
    let f = fixture();
    let (directory, product) = setup(None);
    directory
        .project_settings(&f.registry, &f.project, Some("test"))
        .unwrap();
    let preflight = directory.workspace_reservation_preflight(&f.project);
    for changed in [
        WorkspaceDraftSettings {
            model: Some(WorkspaceDraftModel {
                provider: "other".into(),
                id: "model".into(),
            }),
            ..settings()
        },
        WorkspaceDraftSettings {
            thinking: Some("medium".into()),
            ..settings()
        },
        WorkspaceDraftSettings {
            thinking: Some("future-level".into()),
            ..settings()
        },
    ] {
        assert!(
            preflight
                .validate_session("test", &changed, &payload())
                .is_err()
        );
    }
    product.fail.store(true, Ordering::SeqCst);
    directory
        .project_settings(&f.registry, &f.project, Some("test"))
        .unwrap();
    assert!(
        preflight
            .validate_session("test", &settings(), &payload())
            .is_err()
    );
    assert_eq!(product.reads.load(Ordering::SeqCst), 2);
}

#[test]
fn cached_preflight_uses_exact_file_framing_raw_bytes_and_refuses_unverified_images() {
    let f = fixture();
    let (directory, product) = setup(None);
    directory
        .project_settings(&f.registry, &f.project, Some("test"))
        .unwrap();
    let preflight = directory.workspace_reservation_preflight(&f.project);
    let exact = WorkspaceDraftPayload {
        text: "é".repeat(32 * 1024),
        attachments: vec![],
    };
    preflight
        .validate_session("test", &settings(), &exact)
        .unwrap();
    let mut over = exact.clone();
    over.text.push('x');
    assert_eq!(
        preflight
            .validate_session("test", &settings(), &over)
            .unwrap_err()
            .code,
        ErrorCode::Oversized
    );
    let file = WorkspaceDraftAttachment::TextFile {
        name: "quoted\"name".into(),
        text: "\n".repeat(33 * 1024),
    };
    let framed = WorkspaceDraftPayload {
        text: "caption".into(),
        attachments: vec![file],
    };
    assert_eq!(
        preflight
            .validate_session("test", &settings(), &framed)
            .unwrap_err()
            .code,
        ErrorCode::Oversized
    );
    let image = WorkspaceDraftPayload {
        text: "caption".into(),
        attachments: vec![WorkspaceDraftAttachment::Image {
            mime_type: "image/png".into(),
            data: "YWJj".into(),
            display_name: None,
        }],
    };
    assert_eq!(
        preflight
            .validate_session("test", &settings(), &image)
            .unwrap_err()
            .code,
        ErrorCode::Unsupported
    );
    assert_eq!(product.reads.load(Ordering::SeqCst), 1);
}

#[test]
fn cached_pi_preflight_requires_image_input_on_the_exact_selected_model() {
    let f = fixture();
    let (directory, product) = setup_for("pi", None);
    let mut other = product.catalog.lock().unwrap().models[0].clone();
    other.provider = "other".into();
    other
        .metadata
        .insert("input".into(), serde_json::json!(["text", "image"]));
    product.catalog.lock().unwrap().models.push(other);
    directory
        .project_settings(&f.registry, &f.project, Some("pi"))
        .unwrap();
    let preflight = directory.workspace_reservation_preflight(&f.project);
    let mut image = WorkspaceDraftPayload {
        text: String::new(),
        attachments: vec![WorkspaceDraftAttachment::Image {
            mime_type: "image/png".into(),
            data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a1FUAAAAASUVORK5CYII=".into(),
            display_name: None,
        }],
    };
    assert_eq!(
        preflight
            .validate_session("pi", &settings(), &image)
            .unwrap_err()
            .code,
        ErrorCode::Unsupported
    );
    let mut selected = settings();
    selected.model.as_mut().unwrap().provider = "other".into();
    selected.thinking = None;
    preflight.validate_session("pi", &selected, &image).unwrap();
    let WorkspaceDraftAttachment::Image { data, .. } = &mut image.attachments[0] else {
        unreachable!()
    };
    *data = "not base64".into();
    assert_eq!(
        preflight
            .validate_session("pi", &selected, &image)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn profiles_without_explicit_product_policy_remain_denied_after_discovery() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let directory =
        AgentDirectory::new(registry(&trace, [&[], &[]]), AgentKey::new("first")).unwrap();
    directory
        .project_settings(&f.registry, &f.project, Some("first"))
        .unwrap();
    assert!(
        directory
            .workspace_reservation_preflight(&f.project)
            .validate_session("first", &WorkspaceDraftSettings::default(), &payload())
            .is_err()
    );
    assert_eq!(trace.catalog_reads.load(Ordering::SeqCst), 1);
}

#[test]
fn oversized_catalogs_refuse_without_rediscovery() {
    let f = fixture();
    let (directory, product) = setup(None);
    directory
        .project_settings(&f.registry, &f.project, Some("test"))
        .unwrap();
    let preflight = directory.workspace_reservation_preflight(&f.project);
    let reads = product.reads.load(Ordering::SeqCst);
    product.catalog.lock().unwrap().models = vec![
        AvailableModel {
            provider: "p".into(),
            id: "m".into(),
            name: "ignored".into(),
            reasoning: false,
            metadata: Default::default()
        };
        513
    ];
    directory
        .project_settings(&f.registry, &f.project, Some("test"))
        .unwrap();
    assert!(
        preflight
            .validate_session("test", &settings(), &payload())
            .is_err()
    );
    assert_eq!(product.reads.load(Ordering::SeqCst), reads + 1);
}

#[test]
fn older_catalog_success_cannot_revive_evidence_after_a_newer_failed_refresh() {
    let f = fixture();
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let (directory, product) = setup(Some((entered.clone(), release.clone())));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            directory
                .project_settings(&f.registry, &f.project, Some("test"))
                .unwrap()
        });
        entered.wait();
        product.fail.store(true, Ordering::SeqCst);
        directory
            .project_settings(&f.registry, &f.project, Some("test"))
            .unwrap();
        release.wait();
    });
    assert!(
        directory
            .workspace_reservation_preflight(&f.project)
            .validate_session("test", &settings(), &payload())
            .is_err()
    );
    assert_eq!(product.reads.load(Ordering::SeqCst), 2);
}
