//! The workspace capability a feature may reach the frame through.

use std::{path::PathBuf, rc::Rc};

/// A request to make a directory available as a project.
///
/// A feature that creates a working tree produces a path; whether that path
/// becomes a registered project, and how the frame navigates to it, belongs to
/// the frame. Defining the capability here keeps that decision out of the
/// feature that happens to know a path.
#[derive(Clone)]
pub struct WorkspaceOpen(pub Rc<dyn Fn(PathBuf) -> Result<(), String>>);

impl WorkspaceOpen {
    pub fn new(open: impl Fn(PathBuf) -> Result<(), String> + 'static) -> Self {
        Self(Rc::new(open))
    }

    /// Ask the frame to make `path` available as a project.
    pub fn request(&self, path: PathBuf) -> Result<(), String> {
        (self.0)(path)
    }
}
