use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use chrono::Local;
use rusqlite::{Connection, backup::Backup};

use crate::{Database, Result};

pub fn backup_database(db: &Database, destination: impl AsRef<Path>) -> Result<PathBuf> {
    let directory = destination.as_ref();
    fs::create_dir_all(directory)?;
    let filename = format!(
        "pos-backup-{}.sqlite3",
        Local::now().format("%Y%m%d-%H%M%S-%f")
    );
    let path = directory.join(filename);
    let mut backup_connection = Connection::open(&path)?;
    let backup = Backup::new(&db.conn, &mut backup_connection)?;
    backup.run_to_completion(100, Duration::from_millis(100), None)?;
    Ok(path)
}
