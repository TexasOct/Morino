//! The workspace capability a feature may reach the window through.

use std::{path::PathBuf, rc::Rc};

/// A request to make a directory available as a project.
///
/// A feature that creates a working tree produces a path; whether that path
/// becomes a registered project, and how the window navigates to it, belongs to
/// the window. Defining the capability here keeps that decision out of the
/// feature that happens to know a path.
#[derive(Clone)]
pub struct WorkspaceOpen(pub Rc<dyn Fn(PathBuf) -> Result<(), String>>);

impl WorkspaceOpen {
    /// Ask the window to make `path` available as a project.
    pub fn request(&self, path: PathBuf) -> Result<(), String> {
        (self.0)(path)
    }
}
