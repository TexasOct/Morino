//! Native composer ownership and its projection from the accepted window model.
use std::{cell::Cell, rc::Rc};

use morino_api::SessionKey;
use morino_plugin_sdk::i18n::message::UiText;
use morino_ui_surface::frame::LeafId;
use nsh_core::{element::reactive::create_root, prelude::*};

use super::{HOST_SOFT_LIMIT, HostId, HostModel, SessionComposerHost, SessionsWindowState};
use crate::{
    composer::{
        edits::EditAck,
        state::{Composer, ComposerModel},
    },
    controller::mailbox::Watermarks,
};

type ReadingRenderer = Rc<dyn Fn(&UiText) -> String>;
type HostProjection = Rc<dyn Fn(&ComposerModel, &HostId, bool) -> HostModel>;

pub struct ComposerHostContext {
    pub owner: Owner,
    pub published: Memo<ComposerModel>,
    pub project: HostProjection,
    pub publish_error: Rc<dyn Fn(String)>,
    pub composition_ended: Rc<dyn Fn(&HostId)>,
    pub render: Option<ReadingRenderer>,
}

impl SessionsWindowState {
    pub fn selected_composer(
        &self,
        key: &SessionKey,
        incarnation: Option<u64>,
        placed_here: impl Fn(&HostId) -> bool,
    ) -> Option<SessionComposerHost> {
        self.hosts.with(|hosts| {
            hosts
                .iter()
                .find(|h| {
                    h.id.key == *key
                        && h.id.incarnation == incarnation
                        && !h.retired.get()
                        && placed_here(&h.id)
                })
                .cloned()
        })
    }

    pub fn composer_needs_placement(&self, id: &HostId, published: impl FnOnce() -> bool) -> bool {
        self.hosts.with(|hs| {
            hs.iter().find(|h| &h.id == id).is_some_and(|h| {
                h.live() && ((!h.retired.get() && published()) || h.composer.composing().get())
            })
        })
    }

    pub fn ensure_composer(
        &self,
        key: &SessionKey,
        incarnation: Option<Option<u64>>,
        collect: impl FnOnce(),
        required: impl Fn(&HostId) -> bool,
        context: impl FnOnce() -> ComposerHostContext,
    ) -> bool {
        let Some(incarnation) = incarnation else {
            return false;
        };
        let id = HostId {
            key: key.clone(),
            incarnation,
        };
        self.prune_disposed_composers();
        if let Some(admitted) = self.admitted_composer(&id) {
            return admitted;
        }
        collect();
        // Leave a slot for this composer when there is a reclaimable candidate.
        self.reclaim_composers(HOST_SOFT_LIMIT.saturating_sub(1), required);
        self.mount_composer(id, context());
        true
    }

    pub(crate) fn prune_disposed_composers(&self) {
        if self
            .hosts
            .with_untracked(|hosts| hosts.iter().any(|host| !host.live()))
        {
            untracked(|| {
                self.hosts
                    .update(|hosts| hosts.retain(SessionComposerHost::live));
            });
            self.host_custody
                .borrow_mut()
                .retain(SessionComposerHost::live);
        }
    }

    fn admitted_composer(&self, id: &HostId) -> Option<bool> {
        let current = self
            .hosts
            .with_untracked(|hosts| hosts.iter().find(|h| h.id == *id).cloned())?;
        let admitted = !current.retired.get_untracked();
        if admitted {
            self.touch_composer(&current);
        }
        Some(admitted)
    }

    fn next_recency(&self) -> u64 {
        self.hosts
            .with_untracked(|hosts| hosts.iter().map(|h| h.last_used()).max().unwrap_or(0))
            .saturating_add(1)
    }

    pub fn touch_composer(&self, host: &SessionComposerHost) {
        host.touch(self.next_recency());
    }

    fn mount_composer(&self, id: HostId, context: ComposerHostContext) {
        let last_used = Rc::new(Cell::new(self.next_recency()));
        let host = context.owner.run(|| {
            let alive = Rc::new(Cell::new(true));
            let end_alive = alive.clone();
            let end_id = id.clone();
            let (owner, (model, composer, retired)) = create_root(|| {
                let initial = context
                    .published
                    .with_untracked(|m| (context.project)(m, &id, false));
                let model = signal(initial);
                let retired = signal(false);
                let selected = signal(Some(id.key.clone()));
                let filter_id = id.clone();
                let published = context.published;
                let project = Rc::clone(&context.project);
                effect(move || {
                    let retired = retired.get();
                    let next = published.with(|m| project(m, &filter_id, retired));
                    untracked(|| model.set(next));
                });
                let publish_error = context.publish_error;
                effect(move || {
                    if let Some(error) = model.with(|m| m.error.clone()) {
                        publish_error(error);
                    }
                });
                let end = context.composition_ended;
                let mut composer = Composer::with_sequencer(
                    model,
                    selected,
                    self.port(),
                    Rc::new(move || {
                        if end_alive.get() {
                            end(&end_id);
                        }
                    }),
                    self.sequencer.clone(),
                );
                if let Some(render) = context.render {
                    composer = composer.with_render(render);
                }
                composer.start();
                (model, composer, retired)
            });
            SessionComposerHost::new(id, composer, model, owner, alive, retired, last_used)
        });
        self.host_custody.borrow_mut().push(host.clone());
        untracked(|| self.hosts.update(|hosts| hosts.push(host)));
    }

    pub fn submit_composers(&self) {
        for host in self
            .hosts
            .get_untracked()
            .into_iter()
            .filter(SessionComposerHost::live)
        {
            if host.composer.needs_submission() {
                host.composer.submit_pending();
            }
        }
    }

    pub fn observe_composers(&self, watermarks: Watermarks) {
        for host in self
            .hosts
            .get_untracked()
            .into_iter()
            .filter(SessionComposerHost::live)
        {
            host.composer.observe_watermarks(watermarks);
        }
    }

    pub fn acknowledge_composers(&self, acks: Vec<EditAck>) {
        for host in self
            .hosts
            .get_untracked()
            .into_iter()
            .filter(SessionComposerHost::live)
        {
            if !acks.is_empty() || host.composer.needs_settlement() {
                host.composer.retire_applied_edits(acks.clone());
            }
        }
    }

    pub fn cleanup_composers(&self) {
        for host in self.host_custody.borrow_mut().drain(..) {
            if host.is_mounted() {
                host.deactivate();
            } else {
                host.dispose();
            }
        }
    }

    pub fn composer_leaf(
        &self,
        id: &HostId,
        published: impl FnOnce() -> bool,
        place: impl FnOnce() -> Option<LeafId>,
    ) -> Option<LeafId> {
        self.composer_needs_placement(id, published)
            .then(place)
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use morino_api::{BackendId, WorkspaceKey};
    use morino_domain::{SessionId, workspace::WorkspaceId};
    use nsh_core::element::reactive::{Runtime, create_root};

    use super::*;
    use crate::window::HOST_SOFT_LIMIT;

    #[test]
    fn composer_soft_limit_reclaims_oldest_hidden_non_composing_hosts() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let backend = BackendId::parse("composer-cap").unwrap();
        let workspace = WorkspaceKey {
            backend,
            workspace: WorkspaceId::parse("workspace").unwrap(),
        };
        let key = |name: &str| SessionKey {
            workspace: workspace.clone(),
            session: SessionId::new(name),
        };
        let (owner, ()) = create_root(move || {
            let window = SessionsWindowState::new(None);
            let ctx_owner = Owner::current();
            let make_context = || ComposerHostContext {
                owner: ctx_owner,
                published: computed(ComposerModel::default),
                project: Rc::new(|model, _, _| model.clone()),
                publish_error: Rc::new(|_| {}),
                composition_ended: Rc::new(|_| {}),
                render: None,
            };

            // Mark s0 visible and make s1 composing so both must survive soft-limit eviction.
            let keys: Vec<_> = (0..(HOST_SOFT_LIMIT + 3))
                .map(|i| key(&format!("s{i}")))
                .collect();
            window.mark_session_visible(&keys[0]);

            for (idx, session_key) in keys.iter().enumerate() {
                let required_window = window.clone();
                let active_key = session_key.clone();
                assert!(window.ensure_composer(
                    session_key,
                    Some(Some(1)),
                    || {},
                    move |id| id.key == active_key || required_window.is_session_visible(&id.key),
                    make_context,
                ));
                if idx == 1 {
                    let hosts = window.hosts.get_untracked();
                    let s1 = hosts.iter().find(|h| h.id.key == keys[1]).unwrap();
                    s1.composer.composing().set(true);
                }
            }

            assert_eq!(window.composer_count(), HOST_SOFT_LIMIT);
            assert!(
                window.has_composer(&keys[0], Some(Some(1))),
                "visible session must not be reclaimed"
            );
            assert!(
                window.has_composer(&keys[1], Some(Some(1))),
                "composing session must not be reclaimed"
            );
            // Oldest hidden non-composing hosts (s2, s3, s4) were reclaimed.
            for evicted in &keys[2..5] {
                assert!(
                    !window.has_composer(evicted, Some(Some(1))),
                    "cold hidden session {} should have been reclaimed",
                    evicted.session.0
                );
            }
            // Most recently ensured hosts remain mounted.
            for kept in &keys[5..] {
                assert!(window.has_composer(kept, Some(Some(1))));
            }
            window.cleanup_composers();
        });
        owner.dispose();
    }
}
