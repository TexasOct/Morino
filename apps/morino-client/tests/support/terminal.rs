//! Real terminal body/Grid backed by an in-memory PTY, without an AppKit window.
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Mutex},
};

use morino_api::{BackendId, WorkspaceKey};
use morino_client::platform::native::NativeView;
use morino_domain::workspace::{WorkspaceId, WorkspaceTerminalId};
use morino_ui_terminal::{
    controller::{TerminalController, TerminalScope, TerminalState},
    pty::{Pty, PtyOpen, PtyRead, PtyStatus},
    runtime::TerminalSize,
    view::{self, TerminalLeaf},
};
use nsh_core::{
    ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId,
    element::{AnyValue, Children, PropError, PropSpec, Slot, TsTypes},
    prelude::*,
};
use objc2::rc::Retained;
use objc2_app_kit::NSView;
use serde_json::Value;

#[derive(Default)]
pub(super) struct Lane {
    pub(super) output: Mutex<Vec<u8>>,
    pub(super) writes: Mutex<Vec<Vec<u8>>>,
}
struct MemoryPty(Arc<Lane>);
impl Pty for MemoryPty {
    fn id(&self) -> u64 {
        42
    }
    fn mapped_cursor(&self) -> u64 {
        0
    }
    fn read(&self, cursor: u64) -> Result<PtyRead, String> {
        let bytes: Vec<_> = self.0.output.lock().unwrap().drain(..).collect();
        Ok(PtyRead {
            next: cursor + bytes.len() as u64,
            bytes,
            gap: false,
            replay_prelude: vec![],
            status: PtyStatus::Running,
            program_status: None,
            agent: None,
            focus_owned: true,
            size: None,
        })
    }
    fn write(&self, bytes: &[u8]) -> Result<(), String> {
        self.0.writes.lock().unwrap().push(bytes.to_vec());
        Ok(())
    }
    fn resize(&self, _: TerminalSize) -> Result<(), String> {
        Ok(())
    }
    fn close(&self) -> Result<(), String> {
        panic!("fixture must never close a process")
    }
}
struct Open(Arc<Lane>);
impl PtyOpen for Open {
    fn open_terminal(
        &self,
        _: TerminalSize,
        _: &WorkspaceTerminalId,
    ) -> Result<Box<dyn Pty>, String> {
        Ok(Box::new(MemoryPty(self.0.clone())))
    }
    fn attach(&self, _: u64) -> Result<Box<dyn Pty>, String> {
        panic!("fixture never reattaches")
    }
}
#[derive(Clone)]
struct Props {
    controller: TerminalController,
    lane: Arc<Lane>,
}
impl PartialEq for Props {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.lane, &other.lane)
    }
}
impl nsh_core::element::Props for Props {
    fn spec(_: &mut TsTypes) -> Vec<PropSpec> {
        vec![]
    }
    fn initial() -> Self {
        Self {
            controller: TerminalController::start().unwrap(),
            lane: Arc::default(),
        }
    }
    fn set(&mut self, name: &str, _: Option<AnyValue>) -> Result<bool, PropError> {
        Err(PropError(format!("Rust-only prop {name}")))
    }
    fn set_slot(&mut self, _: &str, _: Option<Slot>) -> bool {
        false
    }
    fn set_children(&mut self, _: Children) -> bool {
        false
    }
}
struct Root;
impl Component for Root {
    type Props = Props;
    type Event = NoEvent;
    fn view(props: Props, _: Scope<NoEvent>) -> impl IntoElement {
        let scope = TerminalScope::new(
            WorkspaceKey {
                backend: BackendId::parse("local").unwrap(),
                workspace: WorkspaceId::new(),
            },
            std::env::temp_dir(),
            WorkspaceTerminalId::new(),
        );
        let opener = Arc::new(Open(props.lane));
        props
            .controller
            .launch(17, scope.clone(), opener.clone())
            .unwrap();
        view::terminal_body(
            TerminalLeaf::new(props.controller, scope, opener),
            None,
            Rc::new(|_| String::new()),
        )
    }
}
pub(super) struct TerminalFixture {
    core: Core<ApproxTextEngine>,
    host: Box<dyn NativeView>,
    pub(super) grid: Retained<NSView>,
    events: Rc<RefCell<Vec<(String, Value)>>>,
    pub(super) history: Vec<Value>,
    id: Option<NodeId>,
    pub(super) frame: Option<Value>,
    geometry: bool,
    pub(super) controller: TerminalController,
    pub(super) lane: Arc<Lane>,
}
impl Drop for TerminalFixture {
    fn drop(&mut self) {
        self.controller.dispose();
    }
}
impl TerminalFixture {
    pub(super) fn new(width: f32, height: f32) -> Self {
        let controller = TerminalController::start().unwrap();
        let lane = Arc::new(Lane::default());
        let c = controller.clone();
        let l = lane.clone();
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(nsh_core::Points(width), nsh_core::Points(height)),
        );
        core.mount_root(&nsh_core::element::Root::new::<Root>(move || Props {
            controller: c.clone(),
            lane: l.clone(),
        }));
        let events: Rc<RefCell<Vec<(String, Value)>>> = Rc::default();
        let sink = events.clone();
        let host = morino_client::platform::native::terminal::native_host(move |name, value| {
            sink.borrow_mut().push((name.into(), value))
        });
        let grid = host.view();
        Self {
            core,
            host,
            grid,
            events,
            history: vec![],
            id: None,
            frame: None,
            geometry: false,
            controller,
            lane,
        }
    }
    pub(super) fn ready(&self) -> bool {
        self.geometry
            && self.frame.is_some()
            && self
                .controller
                .latest()
                .is_some_and(|v| v.state == TerminalState::Running)
    }
    pub(super) fn pump(&mut self) {
        self.core.run_component_tasks();
        if let Some(batch) = self.core.commit() {
            for item in batch.items {
                match item {
                    MountItem::Component { id, name } if name.as_ref() == view::COMPONENT => {
                        self.id = Some(id)
                    }
                    MountItem::ComponentProps { id, props } if Some(id) == self.id => {
                        for (name, value) in props {
                            if name.as_ref() == view::FRAME_PROP {
                                self.frame = value.clone();
                            }
                            if name.as_ref() == "geometry" {
                                self.geometry =
                                    value.as_ref().is_some_and(|v| v["state"] == "Confirmed");
                            }
                            self.host.set_prop(&name, value.as_ref());
                        }
                    }
                    _ => {}
                }
            }
        }
        let events: Vec<_> = self.events.borrow_mut().drain(..).collect();
        for (name, data) in events {
            self.history.push(data.clone());
            assert!(self.core.component_event(
                self.id.unwrap(),
                EventKind::NativeEvent,
                &EventPayload::Native {
                    name: name.into(),
                    data
                }
            ));
        }
    }
}
