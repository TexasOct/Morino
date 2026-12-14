//! No weaker path-based fallback on platforms without the journal lock/IO policy.
use std::{fs::File, path::Path};

use super::{BackendError, ErrorCode, storage};
#[derive(Debug)]
pub struct Directory;
fn unavailable<T>() -> Result<T, BackendError> {
    Err(storage(
        ErrorCode::Unsupported,
        "durable file operation journal is unavailable on this platform",
    ))
}
impl Directory {
    pub fn open(_: &Path) -> Result<Self, BackendError> {
        unavailable()
    }
    pub fn verify_path(&self, _: &Path) -> Result<(), BackendError> {
        unavailable()
    }
    pub fn lock(&self, _: &str, _: bool) -> Result<Option<File>, BackendError> {
        unavailable()
    }
    pub fn read(&self, _: &str) -> Result<Option<File>, BackendError> {
        unavailable()
    }
    pub fn sync(&self, _: &File) -> Result<(), BackendError> {
        unavailable()
    }
    pub fn write(&self, _: &str, _: &[u8]) -> Result<(), BackendError> {
        unavailable()
    }
}
