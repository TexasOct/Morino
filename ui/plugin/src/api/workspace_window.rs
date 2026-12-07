//! Workspace window frame, snapshot, and cleanup callbacks.

/// Phase for [`WorkspaceWindowPlugin::on_publish`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishPhase {
    Before,
    After,
}

pub trait WorkspaceWindowPlugin<C, S> {
    fn id(&self) -> &'static str {
        std::any::type_name::<Self>()
    }

    fn on_pre_frame(&self, _cx: &C) {}

    fn on_before_snapshot(&self, _cx: &C) {}

    fn on_snapshot(&self, _cx: &C, _snapshot: &mut S) {}

    fn on_publish(&self, _cx: &C, _model: &mut S, _phase: PublishPhase) {}

    fn on_frame(&self, _cx: &C, _accepted_snapshot: bool) {}

    fn on_cleanup(&self, _cx: &C) {}
}
