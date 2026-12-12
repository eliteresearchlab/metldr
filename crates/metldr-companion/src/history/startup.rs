use super::{History, schema::*};
use crate::{Result, store::Disk};
use std::{
    fs::{self, File},
    io,
    path::Path,
};

/// Format 26 starts a new history. Never read or overwrite the previous database or snapshot.
/// Publish only after the new database is complete and synced.
pub(super) fn load(disk: &Disk) -> Result<History> {
    let directory = &disk.directory;
    let installed = directory.join("history-v26.redb");
    if regular(&installed)? {
        return History::open(&installed, disk.lease());
    }
    let temporary = directory.join("history-v26.new");
    if regular(&temporary)? {
        fs::remove_file(&temporary)?;
    }
    let history = History::file(&temporary, true, disk.lease())?;
    let store = crate::store::new_id()?;
    let profile = Profile {
        format: FORMAT,
        selected: format!("{store}:1"),
        store,
        next: 2,
        sequence: 0,
        epoch: 1,
        providers: Default::default(),
        agents: Default::default(),
    };
    let conversation = Conversation {
        id: profile.selected.clone(),
        title: "New conversation".into(),
        source: None,
    };
    initialize(&history.db, &profile, &conversation)?.commit()?;
    drop(history);
    File::open(&temporary)?.sync_all()?;
    fs::rename(&temporary, &installed)?;
    File::open(directory)?.sync_all()?;
    History::open(&installed, disk.lease())
}

fn regular(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => Ok(true),
        Ok(_) => Err("history path is not a regular file".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}
