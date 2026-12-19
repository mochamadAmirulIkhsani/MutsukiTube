use std::{collections::HashSet, fs, path::PathBuf, sync::Mutex, sync::OnceLock, time::Duration};

use rusqlite::{Connection, Result};

fn initialized_paths() -> &'static Mutex<HashSet<PathBuf>> {
    static INIT: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    INIT.get_or_init(|| Mutex::new(HashSet::new()))
}

pub fn database_path() -> std::io::Result<PathBuf> {
    let mut path = dirs::data_local_dir().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "Local app data directory unavailable",
        )
    })?;

    path.push("MutsukiTube");

    fs::create_dir_all(&path)?;

    path.push("mutsukitube.db");

    Ok(path)
}

pub(crate) fn init_schema(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS watch_history (
            video_id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            channel TEXT NOT NULL,
            thumbnail TEXT NOT NULL,
            duration INTEGER,
            last_opened_at INTEGER NOT NULL,
            open_count INTEGER NOT NULL DEFAULT 1
        );

        CREATE TABLE IF NOT EXISTS app_settings (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL);
        
        CREATE TABLE IF NOT EXISTS favorites (
            video_id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            channel TEXT NOT NULL,
            thumbnail TEXT NOT NULL,
            duration INTEGER,
            added_at INTEGER NOT NULL DEFAULT (unixepoch())
        );

        CREATE TABLE IF NOT EXISTS playlists (
            name TEXT PRIMARY KEY,
            created_at INTEGER NOT NULL DEFAULT (unixepoch())
        );

        CREATE TABLE IF NOT EXISTS playlist_items (
            playlist_name TEXT NOT NULL,
            video_id TEXT NOT NULL,
            title TEXT NOT NULL,
            channel TEXT NOT NULL,
            thumbnail TEXT NOT NULL,
            duration INTEGER,
            added_at INTEGER NOT NULL DEFAULT (unixepoch()),

            PRIMARY KEY (playlist_name, video_id),

            FOREIGN KEY (playlist_name)
                REFERENCES playlists(name)
                ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS subscriptions (
            channel_id TEXT PRIMARY KEY,
            channel_url TEXT NOT NULL,
            channel_title TEXT NOT NULL,
            avatar_url TEXT,
            imported_at INTEGER NOT NULL DEFAULT (unixepoch())
        );

        CREATE INDEX IF NOT EXISTS idx_favorites_added
        ON favorites(added_at DESC);

        CREATE INDEX IF NOT EXISTS idx_playlist_items_added
        ON playlist_items(playlist_name, added_at DESC);

        CREATE INDEX IF NOT EXISTS
            idx_history_last_opened
        ON watch_history(last_opened_at DESC);

        CREATE INDEX IF NOT EXISTS idx_subscriptions_imported
        ON subscriptions(imported_at DESC);
        ",
    )?;

    // Check column existence explicitly so real SQLITE_BUSY/IO errors propagate.
    let mut stmt = connection.prepare("PRAGMA table_info(subscriptions)")?;
    let has_avatar_url = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .any(|name| matches!(name.as_deref(), Ok("avatar_url")));

    if !has_avatar_url {
        connection.execute("ALTER TABLE subscriptions ADD COLUMN avatar_url TEXT", [])?;
    }

    Ok(())
}

pub fn open_connection() -> Result<Connection> {
    let path = database_path()
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;

    let connection = Connection::open(&path)?;

    // Set busy_timeout before any pragma that may acquire a database lock.
    connection.busy_timeout(Duration::from_secs(5))?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    connection.pragma_update(None, "synchronous", "NORMAL")?;

    let needs_init = initialized_paths()
        .lock()
        .map(|paths| !paths.contains(&path))
        .unwrap_or(true);

    if needs_init {
        connection.pragma_update(None, "journal_mode", "WAL")?;
        init_schema(&connection)?;
        if let Ok(mut paths) = initialized_paths().lock() {
            paths.insert(path);
        }
    }

    Ok(connection)
}
