//! One bounded, replaceable client-preview document. No workspace access.
use std::{io::Read, path::PathBuf};

use octarium_api::{BackendError, ErrorCode};

use super::private_directory::Directory;

pub struct PrivateBlobStore {
    root: PathBuf,
    limit: usize,
}

impl PrivateBlobStore {
    pub fn new(root: PathBuf, limit: usize) -> Self {
        Self { root, limit }
    }

    // This directory is dedicated to this document. Keep filenames fixed and
    // do not let client keys enter the filesystem namespace.
    const STEM: &str = "previews";

    fn read(&self, directory: &Directory) -> Result<Option<Vec<u8>>, BackendError> {
        let Some(file) = directory.read(Self::STEM)? else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        file.take((self.limit as u64).saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| BackendError::new(ErrorCode::ReadFailed, error.to_string()))?;
        Ok((bytes.len() <= self.limit).then_some(bytes))
    }

    pub fn load(&self) -> Result<Option<Vec<u8>>, BackendError> {
        let directory = Directory::open(&self.root)?;
        directory.verify_path(&self.root)?;
        self.read(&directory)
    }

    /// Merge concurrent client writers under the same lock used to replace
    /// the blob. Readers see either complete generation, never a partial file.
    pub fn replace(
        &self,
        update: impl FnOnce(Option<&[u8]>) -> Vec<u8>,
    ) -> Result<(), BackendError> {
        let directory = Directory::open(&self.root)?;
        let _lease = directory.lock(Self::STEM, true)?;
        directory.verify_path(&self.root)?;
        let current = self.read(&directory)?;
        let next = update(current.as_deref());
        if next.len() > self.limit {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "client preview document too large",
            ));
        }
        directory.verify_path(&self.root)?;
        directory.write(Self::STEM, &next)
    }
}
