use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use mio_core::media::MediaKey;
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{Store, WatchRecord, check_blob_name, folder_string};

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

const MIGRATIONS: &[&str] = &[
    "
    CREATE TABLE watch (
        key TEXT PRIMARY KEY NOT NULL,
        title TEXT NOT NULL,
        position REAL NOT NULL,
        duration REAL NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE INDEX watch_updated_at ON watch (updated_at DESC);
    CREATE TABLE folder (
        path TEXT PRIMARY KEY NOT NULL,
        position INTEGER NOT NULL
    );
    CREATE TABLE setting (
        name TEXT PRIMARY KEY NOT NULL,
        value TEXT NOT NULL
    );
",
    "
    CREATE TABLE blob (
        name TEXT PRIMARY KEY NOT NULL,
        bytes BLOB NOT NULL
    );
",
];

pub struct SqliteStore {
    conn: Mutex<Connection>,
}

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()))
            .with_context(|| format!("reading {}", path.display()))?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        migrate(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let version = conn.query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))? as usize;
    if version > MIGRATIONS.len() {
        bail!(
            "database schema version {version} is newer than supported {}",
            MIGRATIONS.len()
        );
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(version) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", index as u32 + 1)?;
        tx.commit()?;
    }
    Ok(())
}

fn watch_from_row(row: &Row<'_>) -> rusqlite::Result<WatchRecord> {
    Ok(WatchRecord {
        key: MediaKey(row.get(0)?),
        title: row.get(1)?,
        position: row.get(2)?,
        duration: row.get(3)?,
        updated_at: row.get(4)?,
    })
}

impl Store for SqliteStore {
    fn is_persistent(&self) -> bool {
        true
    }

    fn watch(&self, key: &MediaKey) -> Result<Option<WatchRecord>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT key, title, position, duration, updated_at FROM watch WHERE key = ?1",
                params![key.0],
                watch_from_row,
            )
            .optional()?)
    }

    fn save_watch(&self, record: &WatchRecord) -> Result<()> {
        self.conn().execute(
            "INSERT INTO watch (key, title, position, duration, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(key) DO UPDATE SET
                title = excluded.title,
                position = excluded.position,
                duration = excluded.duration,
                updated_at = excluded.updated_at",
            params![
                record.key.0,
                record.title,
                record.position,
                record.duration,
                record.updated_at
            ],
        )?;
        Ok(())
    }

    fn history(&self, limit: usize) -> Result<Vec<WatchRecord>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT key, title, position, duration, updated_at FROM watch
             ORDER BY updated_at DESC, key ASC LIMIT ?1",
        )?;
        let records = stmt
            .query_map(params![limit], watch_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(records)
    }

    fn forget_watch(&self, key: &MediaKey) -> Result<()> {
        self.conn()
            .execute("DELETE FROM watch WHERE key = ?1", params![key.0])?;
        Ok(())
    }

    fn folders(&self) -> Result<Vec<PathBuf>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached("SELECT path FROM folder ORDER BY position ASC")?;
        let folders = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .map(|path| path.map(PathBuf::from))
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(folders)
    }

    fn add_folder(&self, path: PathBuf) -> Result<()> {
        self.conn().execute(
            "INSERT OR IGNORE INTO folder (path, position)
             SELECT ?1, COALESCE(MAX(position), 0) + 1 FROM folder",
            params![folder_string(&path)],
        )?;
        Ok(())
    }

    fn remove_folder(&self, path: &Path) -> Result<()> {
        self.conn().execute(
            "DELETE FROM folder WHERE path = ?1",
            params![folder_string(path)],
        )?;
        Ok(())
    }

    fn setting(&self, name: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT value FROM setting WHERE name = ?1",
                params![name],
                |row| row.get(0),
            )
            .optional()?)
    }

    fn set_setting(&self, name: &str, value: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO setting (name, value) VALUES (?1, ?2)
             ON CONFLICT(name) DO UPDATE SET value = excluded.value",
            params![name, value],
        )?;
        Ok(())
    }

    fn remove_setting(&self, name: &str) -> Result<()> {
        self.conn()
            .execute("DELETE FROM setting WHERE name = ?1", params![name])?;
        Ok(())
    }

    fn blob(&self, name: &str) -> Result<Option<Vec<u8>>> {
        check_blob_name(name)?;
        Ok(self
            .conn()
            .query_row(
                "SELECT bytes FROM blob WHERE name = ?1",
                params![name],
                |row| row.get(0),
            )
            .optional()?)
    }

    fn set_blob(&self, name: &str, bytes: &[u8]) -> Result<()> {
        check_blob_name(name)?;
        self.conn().execute(
            "INSERT INTO blob (name, bytes) VALUES (?1, ?2) ON CONFLICT(name) DO UPDATE SET bytes = excluded.bytes",
            params![name, bytes],
        )?;
        Ok(())
    }

    fn settings_with_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT name, value FROM setting WHERE substr(name, 1, length(?1)) = ?1 ORDER BY name",
        )?;
        let rows = stmt.query_map(params![prefix], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::process;

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("mio-store-{name}-{}", process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn record(key: &str, updated_at: i64) -> WatchRecord {
        WatchRecord {
            key: MediaKey(key.into()),
            title: "Title".into(),
            position: 42.5,
            duration: 1400.0,
            updated_at,
        }
    }

    #[test]
    fn survives_reopen() {
        let dir = TempDir::new("reopen");
        let path = dir.0.join("nested").join("deeper").join("mio.db");
        let saved = record("/a/ep1.mkv", 7);
        {
            let store = SqliteStore::open(&path).unwrap();
            store.save_watch(&saved).unwrap();
            store.add_folder(PathBuf::from("/media/one")).unwrap();
            store.add_folder(PathBuf::from("/media/two")).unwrap();
            store.set_setting("volume", "55").unwrap();
        }
        let store = SqliteStore::open(&path).unwrap();
        assert_eq!(store.watch(&saved.key).unwrap(), Some(saved));
        assert_eq!(
            store.folders().unwrap(),
            vec![PathBuf::from("/media/one"), PathBuf::from("/media/two")]
        );
        assert_eq!(store.setting("volume").unwrap().as_deref(), Some("55"));
        store.add_folder(PathBuf::from("/media/three")).unwrap();
        assert_eq!(store.folders().unwrap().len(), 3);
    }

    #[test]
    fn schema_version_is_set() {
        let store = SqliteStore::open_in_memory().unwrap();
        let version: u32 = store
            .conn()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version as usize, MIGRATIONS.len());
    }

    #[test]
    fn newer_schema_is_rejected() {
        let dir = TempDir::new("newer");
        let path = dir.0.join("mio.db");
        drop(SqliteStore::open(&path).unwrap());
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "user_version", MIGRATIONS.len() as u32 + 1)
            .unwrap();
        drop(conn);
        assert!(SqliteStore::open(&path).is_err());
    }

    #[test]
    fn corrupt_file_is_an_error() {
        let dir = TempDir::new("corrupt");
        let path = dir.0.join("mio.db");
        fs::write(
            &path,
            b"this is definitely not a sqlite database, just text".repeat(100),
        )
        .unwrap();
        assert!(SqliteStore::open(&path).is_err());
    }

    #[test]
    fn directory_path_is_an_error() {
        let dir = TempDir::new("isdir");
        assert!(SqliteStore::open(&dir.0).is_err());
    }
}
