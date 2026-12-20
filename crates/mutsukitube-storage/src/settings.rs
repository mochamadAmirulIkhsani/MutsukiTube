use rusqlite::{Connection, OptionalExtension, Result, params};

use crate::database::open_connection;

const PROVIDER_KEY: &str = "provider_mode";
const VOLUME_KEY: &str = "playback_volume";
pub const DEFAULT_VOLUME: f64 = 70.0;

pub fn validate_provider_mode(value: &str) -> bool {
    matches!(value, "auto" | "native" | "ytdlp")
}

pub fn get_provider_mode() -> Result<String> {
    let conn = open_connection()?;

    let result: Option<String> = conn
        .query_row(
            "
            SELECT value
            FROM app_settings
            WHERE key = ?1
            ",
            params![PROVIDER_KEY],
            |row| row.get(0),
        )
        .optional()?;

    let value = result.unwrap_or_else(|| "auto".to_string());

    if validate_provider_mode(&value) {
        Ok(value)
    } else {
        Ok("auto".to_string())
    }
}

pub fn set_provider_mode(mode: &str) -> Result<()> {
    if !validate_provider_mode(mode) {
        return Err(rusqlite::Error::InvalidParameterName(mode.to_string()));
    }

    let conn = open_connection()?;

    conn.execute(
        "
        INSERT INTO app_settings (key, value)
        VALUES (?1, ?2)

        ON CONFLICT(key) DO UPDATE SET
            value = excluded.value
        ",
        params![PROVIDER_KEY, mode],
    )?;

    Ok(())
}

pub fn get_volume_with_conn(conn: &Connection) -> Result<f64> {
    let result: Option<String> = conn
        .query_row(
            "SELECT value FROM app_settings WHERE key = ?1",
            params![VOLUME_KEY],
            |row| row.get(0),
        )
        .optional()?;

    let Some(raw) = result else {
        return Ok(DEFAULT_VOLUME);
    };

    match raw.trim().parse::<f64>() {
        Ok(value) if value.is_finite() => Ok(value.clamp(0.0, 100.0)),
        _ => Ok(DEFAULT_VOLUME),
    }
}

pub fn set_volume_with_conn(conn: &Connection, volume: f64) -> Result<()> {
    if !volume.is_finite() {
        return Err(rusqlite::Error::InvalidParameterName(
            "Volume must be finite".into(),
        ));
    }

    let clamped = volume.clamp(0.0, 100.0);

    conn.execute(
        "
        INSERT INTO app_settings (key, value)
        VALUES (?1, ?2)

        ON CONFLICT(key) DO UPDATE SET
            value = excluded.value
        ",
        params![VOLUME_KEY, clamped.to_string()],
    )?;

    Ok(())
}

pub fn get_volume() -> Result<f64> {
    let conn = open_connection()?;
    get_volume_with_conn(&conn)
}

pub fn set_volume(volume: f64) -> Result<()> {
    let conn = open_connection()?;
    set_volume_with_conn(&conn, volume)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_provider_modes() {
        assert!(validate_provider_mode("auto"));
        assert!(validate_provider_mode("native"));
        assert!(validate_provider_mode("ytdlp"));

        assert!(!validate_provider_mode("invalid"));
    }

    #[test]
    fn volume_persistence_roundtrip_and_bounds() {
        let conn = Connection::open_in_memory().unwrap();
        crate::database::init_schema(&conn).unwrap();

        assert_eq!(get_volume_with_conn(&conn).unwrap(), DEFAULT_VOLUME);

        set_volume_with_conn(&conn, 42.5).unwrap();
        assert_eq!(get_volume_with_conn(&conn).unwrap(), 42.5);

        set_volume_with_conn(&conn, 150.0).unwrap();
        assert_eq!(get_volume_with_conn(&conn).unwrap(), 100.0);

        set_volume_with_conn(&conn, -10.0).unwrap();
        assert_eq!(get_volume_with_conn(&conn).unwrap(), 0.0);

        assert!(set_volume_with_conn(&conn, f64::NAN).is_err());

        conn.execute(
            "INSERT OR REPLACE INTO app_settings (key, value) VALUES (?1, ?2)",
            params![VOLUME_KEY, "corrupt"],
        )
        .unwrap();
        assert_eq!(get_volume_with_conn(&conn).unwrap(), DEFAULT_VOLUME);
    }
}
