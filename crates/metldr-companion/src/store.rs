use crate::Result;
#[cfg(test)]
use crate::model::{Store, View};
use std::{
    fs::{self, File, OpenOptions},
    path::PathBuf,
};

pub(super) fn new_id() -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)?;
    Ok(format!("{:032x}", u128::from_le_bytes(bytes)))
}

pub(super) struct Disk {
    pub(super) directory: PathBuf,
    _lock: std::sync::Arc<File>,
}
impl Disk {
    pub(super) fn lease(&self) -> std::sync::Arc<File> {
        std::sync::Arc::clone(&self._lock)
    }

    pub(super) fn lock(directory: PathBuf) -> Result<Self> {
        fs::create_dir_all(&directory)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
        }
        let mut options = OpenOptions::new();
        options.create(true).read(true).write(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let lock = options.open(directory.join("writer.lock"))?;
        lock.try_lock()?;
        let disk = Self {
            directory,
            _lock: std::sync::Arc::new(lock),
        };
        Ok(disk)
    }

    #[cfg(test)]
    pub(super) fn open(directory: PathBuf) -> Result<(Self, Store)> {
        let disk = Self::lock(directory)?;
        let state = Store {
            schema: crate::STORE_VERSION,
            view: View {
                sequence: 0,
                store: new_id()?,
                source: None,
                runs: Vec::new(),
            },
            next: 1,
            starts: Default::default(),
            launches: Default::default(),
            harness_workflows: Default::default(),
            browser_actions: Default::default(),
            providers: Default::default(),
            agent_settings: Default::default(),
        };
        Ok((disk, state))
    }

    #[cfg(test)]
    pub(super) fn save(&self, state: &Store) -> Result<()> {
        let bytes = serde_json::to_vec(state)?;
        if bytes.len() > crate::STORE_MAX {
            return Err("saved store capacity reached".into());
        }
        fs::write(self.directory.join("snapshot.json"), bytes)?;
        Ok(())
    }
}
