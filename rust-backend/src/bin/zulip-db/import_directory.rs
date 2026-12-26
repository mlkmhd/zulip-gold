use std::fs::{self, File};
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use super::{Result, archive, local_files};

pub(super) struct ImportDirectory {
    destination: PathBuf,
    staging: TempDir,
}

impl ImportDirectory {
    pub(super) fn new(root: &Path, realm_id: i32) -> Result<Self> {
        local_files::open_root(root)?;
        let root = root.canonicalize()?;
        Ok(Self {
            destination: root.join(realm_id.to_string()),
            staging: archive::private_directory(&root)?,
        })
    }

    pub(super) fn path(&self) -> &Path {
        self.staging.path()
    }

    pub(super) fn publish(&self) -> Result<()> {
        sync_directories(self.staging.path())?;
        archive::publish_directory(&self.staging, &self.destination)?;
        if let Err(error) = self.sync_parent() {
            self.remove()?;
            return Err(error.into());
        }
        Ok(())
    }

    pub(super) fn remove(&self) -> Result<()> {
        fs::remove_dir_all(&self.destination)?;
        self.sync_parent()?;
        Ok(())
    }

    pub(super) fn destination(&self) -> &Path {
        &self.destination
    }

    fn sync_parent(&self) -> std::io::Result<()> {
        File::open(self.destination.parent().expect("upload root has a parent"))?.sync_all()
    }
}

fn sync_directories(directory: &Path) -> std::io::Result<()> {
    for entry in directory.read_dir()? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            sync_directories(&entry.path())?;
        }
    }
    File::open(directory)?.sync_all()
}
