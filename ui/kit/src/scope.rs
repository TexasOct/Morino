//! Unified inherited scope for internal UI components.
//!
//! The window installs one root scope. Every intermediate owner that adds
//! facts (a panel boundary, an overlay, an editor wrapper) extends it with
//! [`UiScope::with`] and provides the child scope through NSH's context graph.
//! Values stay visible however deep a component sits and through lazy
//! regions (`when`, `each`, `dynamic`), whose owners inherit the context when
//! they are created. Internal components read what they need from the scope
//! instead of relying on mount-time thread locals or feature-specific hooks.

use std::{
    any::{Any, TypeId},
    rc::Rc,
};

use nsh_core::prelude::*;

struct Layer {
    parent: Option<Rc<Layer>>,
    entries: Vec<(TypeId, Rc<dyn Any>)>,
}

/// An immutable child-to-parent chain of internal component values.
#[derive(Clone)]
pub struct UiScope(Rc<Layer>);

impl Default for UiScope {
    fn default() -> Self {
        Self(Rc::new(Layer {
            parent: None,
            entries: Vec::new(),
        }))
    }
}

impl UiScope {
    /// A child scope that inherits this one and adds `value`.
    pub fn with<T: Clone + 'static>(&self, value: T) -> Self {
        Self(Rc::new(Layer {
            parent: Some(self.0.clone()),
            entries: vec![(TypeId::of::<T>(), Rc::new(value) as Rc<dyn Any>)],
        }))
    }

    /// The nearest value of type `T`, walking this scope and its ancestors.
    pub fn get<T: Clone + 'static>(&self) -> Option<T> {
        let mut layer = Some(&*self.0);
        while let Some(current) = layer {
            if let Some((_, value)) = current
                .entries
                .iter()
                .rev()
                .find(|(ty, _)| *ty == TypeId::of::<T>())
            {
                return value.downcast_ref::<T>().cloned();
            }
            layer = current.parent.as_deref();
        }
        None
    }
}

#[derive(Clone)]
struct ScopeContext(UiScope);

/// Installs `scope` for the current owner and everything it makes.
pub fn provide_scope(scope: UiScope) {
    provide_context(ScopeContext(scope));
}

/// The scope inherited by the current owner, or an empty root outside one.
pub fn current_scope() -> UiScope {
    use_context::<ScopeContext>()
        .map(|scope| scope.0)
        .unwrap_or_default()
}

/// The nearest value of type `T` inherited by the current owner.
pub fn from_scope<T: Clone + 'static>() -> Option<T> {
    current_scope().get::<T>()
}

/// Extends the inherited scope with `value` on the current owner.
pub fn provide_in_scope<T: Clone + 'static>(value: T) -> UiScope {
    let scope = current_scope().with(value);
    provide_scope(scope.clone());
    scope
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use nsh_core::{ApproxTextEngine, Core, element::Root};

    use super::*;

    #[derive(Clone)]
    struct Marker(&'static str);

    #[derive(Clone)]
    struct WindowFact(&'static str);

    #[test]
    fn a_child_scope_inherits_parent_values_and_overrides_locally() {
        let root = UiScope::default()
            .with(WindowFact("win"))
            .with(Marker("root"));
        let child = root.with(Marker("panel"));
        assert_eq!(child.get::<WindowFact>().map(|v| v.0), Some("win"));
        assert_eq!(child.get::<Marker>().map(|v| v.0), Some("panel"));
        assert_eq!(root.get::<Marker>().map(|v| v.0), Some("root"));
    }

    thread_local! {
        static SEEN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    #[component]
    fn ScopeFixture() -> impl IntoElement {
        provide_scope(UiScope::default().with(WindowFact("win")));
        view().child(when(
            || true,
            || {
                provide_in_scope(Marker("panel"));
                let panel = current_scope()
                    .get::<Marker>()
                    .map_or_else(|| "none".to_owned(), |m| m.0.to_owned());
                let window = current_scope()
                    .get::<WindowFact>()
                    .map_or_else(|| "none".to_owned(), |w| w.0.to_owned());
                SEEN.with(|seen| seen.borrow_mut().push(format!("when:{window}/{panel}")));
                each(
                    || vec!["row".to_owned()],
                    |item| item.clone(),
                    |item, _| {
                        let marker = current_scope()
                            .get::<Marker>()
                            .map_or_else(|| "none".to_owned(), |m| m.0.to_owned());
                        SEEN.with(|seen| {
                            seen.borrow_mut().push(format!(
                                "each:{}:{}",
                                item.get_untracked(),
                                marker
                            ))
                        });
                        view()
                    },
                )
            },
        ))
    }

    #[test]
    fn inherited_scope_reaches_lazy_regions() {
        SEEN.with(|seen| seen.borrow_mut().clear());
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(200.0), Points(120.0)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<ScopeFixture>(|| ()));
        let _ = core.commit();
        core.run_component_tasks();
        let _ = core.commit();
        SEEN.with(|seen| {
            let seen = seen.borrow();
            assert!(
                seen.iter().any(|line| line == "when:win/panel"),
                "when region did not inherit the scope: {seen:?}"
            );
            assert!(
                seen.iter().any(|line| line == "each:row:panel"),
                "each row did not inherit the scope: {seen:?}"
            );
        });
    }
}
