use mutsukitube_core::Video;

use rusqlite::{Connection, OptionalExtension, Result, params};

use crate::database::open_connection;

pub fn is_favorite(video_id: &str) -> Result<bool> {
    let conn = open_connection()?;

    let result: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM favorites WHERE video_id = ?1",
            params![video_id],
            |row| row.get(0),
        )
        .optional()?;

    Ok(result.is_some())
}

pub fn toggle_favorite(video: &Video) -> Result<bool> {
    let mut conn = open_connection()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;

    let exists: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM favorites WHERE video_id = ?1",
            params![&video.id],
            |row| row.get(0),
        )
        .optional()?;

    let added = exists.is_none();

    if added {
        tx.execute(
            "
            INSERT INTO favorites (
                video_id, title, channel, thumbnail, duration
            ) VALUES (?1, ?2, ?3, ?4, ?5)
            ",
            params![
                &video.id,
                &video.title,
                &video.channel,
                &video.thumbnail,
                video.duration.map(|v| v as i64),
            ],
        )?;
    } else {
        tx.execute(
            "DELETE FROM favorites WHERE video_id = ?1",
            params![&video.id],
        )?;
    }

    tx.commit()?;

    Ok(added)
}

pub fn get_favorites() -> Result<Vec<Video>> {
    let conn = open_connection()?;

    let mut stmt = conn.prepare(
        "
        SELECT video_id, title, channel, thumbnail, duration
        FROM favorites
        ORDER BY added_at DESC, rowid DESC
        ",
    )?;

    let rows = stmt.query_map([], |row| {
        let duration: Option<i64> = row.get(4)?;

        Ok(Video {
            id: row.get(0)?,
            title: row.get(1)?,
            channel: row.get(2)?,
            thumbnail: row.get(3)?,
            duration: duration.map(|v| v as u64),
        })
    })?;

    rows.collect()
}

pub fn create_playlist(name: &str) -> Result<()> {
    let name = name.trim();

    let char_count = name.chars().count();
    if char_count == 0 || char_count > 100 {
        return Err(rusqlite::Error::InvalidParameterName(
            "Playlist name must be 1-100 characters".into(),
        ));
    }

    let conn = open_connection()?;

    conn.execute("INSERT INTO playlists (name) VALUES (?1)", params![name])?;

    Ok(())
}

pub fn get_playlist_names() -> Result<Vec<String>> {
    let conn = open_connection()?;

    let mut stmt =
        conn.prepare("SELECT name FROM playlists ORDER BY created_at DESC, rowid DESC")?;

    let rows = stmt.query_map([], |row| row.get(0))?;

    rows.collect()
}

pub fn add_to_playlist(name: &str, video: &Video) -> Result<()> {
    let name = name.trim();
    let conn = open_connection()?;

    conn.execute(
        "
        INSERT INTO playlist_items (
            playlist_name,
            video_id,
            title,
            channel,
            thumbnail,
            duration
        )
        VALUES (?1, ?2, ?3, ?4, ?5, ?6)

        ON CONFLICT(playlist_name, video_id) DO NOTHING
        ",
        params![
            name,
            &video.id,
            &video.title,
            &video.channel,
            &video.thumbnail,
            video.duration.map(|v| v as i64),
        ],
    )?;

    Ok(())
}

pub fn get_playlist_videos(name: &str) -> Result<Vec<Video>> {
    let name = name.trim();
    let conn = open_connection()?;

    let mut stmt = conn.prepare(
        "
        SELECT video_id, title, channel, thumbnail, duration
        FROM playlist_items
        WHERE playlist_name = ?1
        ORDER BY added_at DESC, rowid DESC
        ",
    )?;

    let rows = stmt.query_map(params![name], |row| {
        let duration: Option<i64> = row.get(4)?;

        Ok(Video {
            id: row.get(0)?,
            title: row.get(1)?,
            channel: row.get(2)?,
            thumbnail: row.get(3)?,
            duration: duration.map(|v| v as u64),
        })
    })?;

    rows.collect()
}

pub fn delete_playlist_with_conn(conn: &mut Connection, name: &str) -> Result<bool> {
    let name = name.trim();
    if name.is_empty() {
        return Ok(false);
    }

    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute(
        "DELETE FROM playlist_items WHERE playlist_name = ?1",
        params![name],
    )?;
    let deleted = tx.execute("DELETE FROM playlists WHERE name = ?1", params![name])?;
    tx.commit()?;

    Ok(deleted > 0)
}

pub fn remove_from_playlist_with_conn(
    conn: &Connection,
    name: &str,
    video_id: &str,
) -> Result<bool> {
    let name = name.trim();
    let deleted = conn.execute(
        "DELETE FROM playlist_items WHERE playlist_name = ?1 AND video_id = ?2",
        params![name, video_id],
    )?;

    Ok(deleted > 0)
}

pub fn delete_playlist(name: &str) -> Result<bool> {
    let mut conn = open_connection()?;
    delete_playlist_with_conn(&mut conn, name)
}

pub fn remove_from_playlist(name: &str, video_id: &str) -> Result<bool> {
    let conn = open_connection()?;
    remove_from_playlist_with_conn(&conn, name, video_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_remove_item_and_delete_cascade() {
        let mut conn = Connection::open_in_memory().unwrap();
        crate::database::init_schema(&conn).unwrap();

        conn.execute(
            "INSERT INTO playlists (name) VALUES (?1)",
            params!["Watch Later"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO playlist_items (playlist_name, video_id, title, channel, thumbnail, duration) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params!["Watch Later", "vid1", "Video 1", "Chan", "", 120i64],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO playlist_items (playlist_name, video_id, title, channel, thumbnail, duration) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params!["Watch Later", "vid2", "Video 2", "Chan", "", 90i64],
        )
        .unwrap();

        assert!(remove_from_playlist_with_conn(&conn, "Watch Later", "vid1").unwrap());
        assert!(!remove_from_playlist_with_conn(&conn, "Watch Later", "vid1").unwrap());

        let remaining: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM playlist_items WHERE playlist_name = ?1",
                params!["Watch Later"],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 1);

        assert!(delete_playlist_with_conn(&mut conn, " Watch Later ").unwrap());
        assert!(!delete_playlist_with_conn(&mut conn, "Watch Later").unwrap());

        let items_after: i64 = conn
            .query_row("SELECT COUNT(*) FROM playlist_items", [], |r| r.get(0))
            .unwrap();
        assert_eq!(items_after, 0);
    }
}
