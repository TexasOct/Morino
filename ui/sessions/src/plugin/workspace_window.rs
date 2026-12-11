//! The Sessions window plugin: one tab capability set and one frame observer.
//!
//! The plugin owns its state under [`WindowInstall::owner`](octarium_ui_plugin::compose::WindowInstall::owner)
//! and receives the runtime handle by injection. It never looks state up in a
//! window table.

use std::rc::Rc;

use octarium_ui_plugin::compose::{WindowFactory, WindowInstall};
use octarium_ui_window::plugin::{FrameCx, FrameObserver, FrameOutcome, FramePhase, WindowPlugin};

use super::{SessionsHandle, SessionsPublication};
use crate::window::{SessionsWindowState, kind::SessionsTabs};

/// The Sessions frame observer: lands the worker's publication in the
/// plugin-owned store.
pub struct SessionsFrame {
    pub state: Rc<SessionsWindowState>,
    pub handle: Option<SessionsHandle>,
}

impl SessionsFrame {
    fn land(
        &self,
        publication: octarium_ui_runtime::scope::Scoped<SessionsPublication>,
        request: u64,
        preserve_error: bool,
    ) -> FrameOutcome {
        if publication.scope.request != 0 && publication.scope.request != request {
            return FrameOutcome::IDLE;
        }
        self.state
            .store
            .update(|store| store.apply(publication.value, preserve_error));
        FrameOutcome::PUBLISHED
    }
}

impl FrameObserver for SessionsFrame {
    fn frame(&self, cx: &FrameCx<'_>, phase: FramePhase) -> FrameOutcome {
        let Some(handle) = &self.handle else {
            return FrameOutcome::IDLE;
        };
        match phase {
            FramePhase::Snapshot => self.land(handle.take_for_snapshot(), cx.host.request, true),
            FramePhase::Poll if !cx.host.accepted_snapshot => {
                let Some(scoped) = handle.try_take() else {
                    return FrameOutcome::IDLE;
                };
                self.land(scoped, cx.host.request, false)
            }
            FramePhase::Cleanup => {
                self.state.cleanup_composers();
                FrameOutcome::IDLE
            }
            _ => FrameOutcome::IDLE,
        }
    }
}

/// Build the Sessions window half around an optional runtime handle.
///
/// The handle is `None` when the connection failed; the plugin still builds
/// the tab, the store and the frame observer in their offline form.
/// Ask the Sessions plugin for its window state.
///
/// The plugin owns the state; the window and other features read the same
/// `Rc` through the bus instead of keeping a second copy.
#[derive(Clone, Copy, Debug)]
pub struct SessionsStateRequest;

pub fn window(handle: Option<SessionsHandle>) -> WindowFactory {
    Box::new(move |install: &WindowInstall<'_>| {
        let state = Rc::new(SessionsWindowState::new_in(install.owner, handle.as_ref()));
        let answer = state.clone();
        install
            .bus
            .request::<SessionsStateRequest, Rc<SessionsWindowState>>(Rc::new(move |_| {
                answer.clone()
            }));
        Ok(WindowPlugin::new()
            .tab(SessionsTabs {
                state: state.clone(),
            })
            .frame(SessionsFrame {
                state,
                handle: handle.clone(),
            }))
    })
}

/// The manifest kind Sessions contributes.
pub fn kinds() -> Vec<octarium_ui_plugin_wire::KindId> {
    vec![crate::window::identity::KIND_ID]
}

#[cfg(test)]
mod tests {
    use nsh_core::element::reactive::{Owner, Runtime};
    use octarium_ui_plugin_wire::HostFacts;
    use octarium_ui_window::window::EventBus;

    use super::*;

    #[test]
    fn the_window_plugin_owns_one_tab_and_one_frame_observer_offline() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let owner = Owner::current();
        let bus = Rc::new(EventBus::default());
        struct NoCommands;
        impl octarium_ui_window::plugin::WindowCommands for NoCommands {
            fn select(&self, _: &octarium_ui_window::plugin::TabItem) {}
            fn place(
                &self,
                _: octarium_ui_window::plugin::TabItem,
                _: Option<octarium_ui_window::dock::tiling::LeafId>,
            ) {
            }
            fn toggle_maximized(&self, _: octarium_ui_window::dock::tiling::LeafId) {}
            fn request_close(&self, _: &octarium_ui_window::plugin::TabItem) {}
            fn restore_host(&self, _: &octarium_ui_window::plugin::TabItem) {}
        }
        let commands: std::rc::Rc<dyn octarium_ui_window::plugin::WindowCommands> =
            std::rc::Rc::new(NoCommands);
        let contribution = (window(None))(&WindowInstall {
            owner: &owner,
            bus: &bus,
            commands: &commands,
        })
        .expect("window builds");
        assert_eq!(contribution.tabs.len(), 1);
        assert_eq!(contribution.tabs[0].id(), crate::window::identity::KIND_ID);
        assert!(contribution.frame.is_some());
        let frame = FrameCx {
            host: HostFacts {
                request: 1,
                service: None,
                selected: None,
                connected: false,
                observing: false,
                accepted_snapshot: false,
            },
            bus: &bus,
            commands: &commands,
        };
        assert_eq!(
            contribution.frame.unwrap().frame(&frame, FramePhase::Poll),
            FrameOutcome::IDLE
        );
        owner.dispose();
    }
}
