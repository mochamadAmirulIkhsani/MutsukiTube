use std::collections::HashSet;

use rusqlite::Connection;

use crate::database::open_connection;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscribedChannel {
    pub id: String,
    pub url: String,
    pub title: String,
    pub avatar_url: Option<String>,
}

fn parse_csv_records(content: &str) -> Vec<Vec<String>> {
    let mut records = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = content.trim_start_matches('\u{feff}').chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '"' if in_quotes => {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            }
            '"' => in_quotes = true,
            ',' if !in_quotes => {
                row.push(field.trim().to_string());
                field.clear();
            }
            '\r' if !in_quotes => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                row.push(field.trim().to_string());
                field.clear();
                if row.iter().any(|f| !f.is_empty()) {
                    records.push(std::mem::take(&mut row));
                } else {
                    row.clear();
                }
            }
            '\n' if !in_quotes => {
                row.push(field.trim().to_string());
                field.clear();
                if row.iter().any(|f| !f.is_empty()) {
                    records.push(std::mem::take(&mut row));
                } else {
                    row.clear();
                }
            }
            _ => field.push(ch),
        }
    }

    if !field.is_empty() || !row.is_empty() {
        row.push(field.trim().to_string());
        if row.iter().any(|f| !f.is_empty()) {
            records.push(row);
        }
    }

    records
}

fn is_valid_channel_id(id: &str) -> bool {
    id.len() == 24
        && id.starts_with("UC")
        && id.is_ascii()
        && id
            .bytes()
            .skip(2)
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Language-agnostic parser for Google Takeout subscription CSVs.
///
/// Matches regardless of whether the file is named `subscriptions.csv`, `langganan.csv`,
/// `suscripciones.csv`, or whether the headers are in English, Indonesian, Spanish, etc.
/// Validation relies on YouTube Channel ID format (24 ASCII chars, starting with "UC").
pub fn parse_subscriptions_csv(content: &str) -> Vec<SubscribedChannel> {
    let mut channels = Vec::new();
    let mut seen = HashSet::new();

    for parts in parse_csv_records(content) {
        if parts.len() < 3 {
            continue;
        }

        let channel_id = &parts[0];
        let channel_url = &parts[1];
        let channel_title = &parts[2];

        if !is_valid_channel_id(channel_id)
            || channel_url.is_empty()
            || channel_title.is_empty()
            || !seen.insert(channel_id.clone())
        {
            continue;
        }

        channels.push(SubscribedChannel {
            id: channel_id.clone(),
            url: channel_url.clone(),
            title: channel_title.clone(),
            avatar_url: None,
        });
    }

    channels
}

pub fn import_subscriptions_with_conn(
    connection: &mut Connection,
    channels: &[SubscribedChannel],
) -> rusqlite::Result<usize> {
    if channels.is_empty() {
        return Ok(0);
    }

    let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut seen = HashSet::new();
    let mut count = 0;

    for channel in channels {
        if !seen.insert(channel.id.as_str()) {
            continue;
        }
        let changed = tx.execute(
            "INSERT INTO subscriptions (channel_id, channel_url, channel_title)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(channel_id) DO UPDATE SET
                 channel_url = excluded.channel_url,
                 channel_title = excluded.channel_title",
            (&channel.id, &channel.url, &channel.title),
        )?;
        count += changed;
    }

    tx.commit()?;
    Ok(count)
}

/// Batch insert or update subscribed channels in local SQLite database.
pub fn import_subscriptions(channels: &[SubscribedChannel]) -> rusqlite::Result<usize> {
    if channels.is_empty() {
        return Ok(0);
    }

    let mut connection = open_connection()?;
    import_subscriptions_with_conn(&mut connection, channels)
}

pub fn get_subscriptions_with_conn(
    connection: &Connection,
) -> rusqlite::Result<Vec<SubscribedChannel>> {
    let mut stmt = connection.prepare(
        "SELECT channel_id, channel_url, channel_title, avatar_url 
         FROM subscriptions 
         ORDER BY channel_title COLLATE NOCASE ASC",
    )?;

    let rows = stmt.query_map([], |row| {
        Ok(SubscribedChannel {
            id: row.get(0)?,
            url: row.get(1)?,
            title: row.get(2)?,
            avatar_url: row.get(3).ok(),
        })
    })?;

    let mut result = Vec::new();
    for channel in rows {
        result.push(channel?);
    }

    Ok(result)
}

/// Retrieve all imported subscriptions sorted by channel title.
pub fn get_subscriptions() -> rusqlite::Result<Vec<SubscribedChannel>> {
    let connection = open_connection()?;
    get_subscriptions_with_conn(&connection)
}

pub fn update_channel_avatar_with_conn(
    connection: &Connection,
    channel_id: &str,
    avatar_url: &str,
) -> rusqlite::Result<()> {
    connection.execute(
        "UPDATE subscriptions SET avatar_url = ?1 WHERE channel_id = ?2",
        (avatar_url, channel_id),
    )?;
    Ok(())
}

/// Update the cached avatar URL for a channel.
pub fn update_channel_avatar(channel_id: &str, avatar_url: &str) -> rusqlite::Result<()> {
    let connection = open_connection()?;
    update_channel_avatar_with_conn(&connection, channel_id, avatar_url)
}

pub fn get_subscriptions_count_with_conn(connection: &Connection) -> rusqlite::Result<usize> {
    let count: i64 =
        connection.query_row("SELECT COUNT(*) FROM subscriptions", [], |row| row.get(0))?;
    Ok(count.max(0) as usize)
}

/// Retrieve the total number of imported subscriptions.
pub fn get_subscriptions_count() -> rusqlite::Result<usize> {
    let connection = open_connection()?;
    get_subscriptions_count_with_conn(&connection)
}

pub fn clear_subscriptions_with_conn(connection: &Connection) -> rusqlite::Result<usize> {
    connection.execute("DELETE FROM subscriptions", [])
}

/// Remove all imported subscriptions from the local database.
pub fn clear_subscriptions() -> rusqlite::Result<usize> {
    let connection = open_connection()?;
    clear_subscriptions_with_conn(&connection)
}

/// Remove a single subscribed channel by ID.
pub fn remove_subscription(channel_id: &str) -> rusqlite::Result<usize> {
    let connection = open_connection()?;
    let deleted = connection.execute(
        "DELETE FROM subscriptions WHERE channel_id = ?1",
        [channel_id],
    )?;
    Ok(deleted)
}

/// Check if a channel ID is subscribed.
pub fn is_subscribed(channel_id: &str) -> rusqlite::Result<bool> {
    let connection = open_connection()?;
    let count: i64 = connection.query_row(
        "SELECT COUNT(*) FROM subscriptions WHERE channel_id = ?1",
        [channel_id],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

/// Add or update a single subscribed channel.
pub fn add_subscription(
    id: &str,
    url: &str,
    title: &str,
    avatar_url: Option<&str>,
) -> rusqlite::Result<()> {
    let connection = open_connection()?;
    connection.execute(
        "INSERT INTO subscriptions (channel_id, channel_url, channel_title, avatar_url)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(channel_id) DO UPDATE SET
             channel_url = excluded.channel_url,
             channel_title = excluded.channel_title,
             avatar_url = COALESCE(excluded.avatar_url, subscriptions.avatar_url)",
        (id, url, title, avatar_url),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_english_takeout_csv() {
        let csv = "Channel Id,Channel Url,Channel Title\n\
UC_x5XG1OV2P6uZZ5FSM9Ttw,http://www.youtube.com/channel/UC_x5XG1OV2P6uZZ5FSM9Ttw,Google Developers\n\
UCsBjURrPoezykLs9EqgamOA,http://www.youtube.com/channel/UCsBjURrPoezykLs9EqgamOA,Fireship";

        let channels = parse_subscriptions_csv(csv);
        assert_eq!(channels.len(), 2);
        assert_eq!(channels[0].id, "UC_x5XG1OV2P6uZZ5FSM9Ttw");
        assert_eq!(channels[0].title, "Google Developers");
        assert_eq!(channels[1].id, "UCsBjURrPoezykLs9EqgamOA");
        assert_eq!(channels[1].title, "Fireship");
    }

    #[test]
    fn parse_indonesian_takeout_csv() {
        let csv = "ID Channel,URL Channel,Judul Channel\n\
UC_x5XG1OV2P6uZZ5FSM9Ttw,http://www.youtube.com/channel/UC_x5XG1OV2P6uZZ5FSM9Ttw,Google Developers\n\
UCBJycsmduvYEL83R_U4JriQ,http://www.youtube.com/channel/UCBJycsmduvYEL83R_U4JriQ,Marques Brownlee";

        let channels = parse_subscriptions_csv(csv);
        assert_eq!(channels.len(), 2);
        assert_eq!(channels[0].id, "UC_x5XG1OV2P6uZZ5FSM9Ttw");
        assert_eq!(channels[0].title, "Google Developers");
        assert_eq!(channels[1].id, "UCBJycsmduvYEL83R_U4JriQ");
        assert_eq!(channels[1].title, "Marques Brownlee");
    }

    #[test]
    fn parse_csv_handles_quoted_titles_with_commas() {
        let csv = "ID Channel,URL Channel,Judul Channel\n\
UC1234567890123456789012,http://www.youtube.com/channel/UC1234567890123456789012,\"Tech, News & Reviews\"";

        let channels = parse_subscriptions_csv(csv);
        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0].title, "Tech, News & Reviews");
    }

    #[test]
    fn parse_csv_handles_escaped_quotes_multiline_blank_and_duplicates() {
        let csv = "Channel Id,Channel Url,Channel Title\n\
UC1234567890123456789012,http://www.youtube.com/channel/UC1234567890123456789012,\"The \"\"Real\"\"\nChannel\"\n\
UC1234567890123456789012,http://www.youtube.com/channel/UC1234567890123456789012,Duplicate\n\
UC9999999999999999999999,,";

        let channels = parse_subscriptions_csv(csv);
        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0].title, "The \"Real\"\nChannel");
    }

    #[test]
    fn import_subscriptions_appends_and_preserves_cached_avatars() {
        let mut conn = Connection::open_in_memory().unwrap();
        crate::database::init_schema(&conn).unwrap();

        // First import: channels A and B
        let batch_1 = vec![
            SubscribedChannel {
                id: "UC_A".into(),
                url: "http://youtube.com/channel/UC_A".into(),
                title: "Channel A".into(),
                avatar_url: None,
            },
            SubscribedChannel {
                id: "UC_B".into(),
                url: "http://youtube.com/channel/UC_B".into(),
                title: "Channel B".into(),
                avatar_url: None,
            },
        ];
        let imported = import_subscriptions_with_conn(&mut conn, &batch_1).unwrap();
        assert_eq!(imported, 2);
        assert_eq!(get_subscriptions_count_with_conn(&conn).unwrap(), 2);

        // Simulate avatar cache on Channel A
        update_channel_avatar_with_conn(&conn, "UC_A", "https://example.com/avatar_a.jpg").unwrap();

        // Second import: Channel B and new Channel C
        let batch_2 = vec![
            SubscribedChannel {
                id: "UC_B".into(),
                url: "http://youtube.com/channel/UC_B".into(),
                title: "Channel B (Updated Title)".into(),
                avatar_url: None,
            },
            SubscribedChannel {
                id: "UC_C".into(),
                url: "http://youtube.com/channel/UC_C".into(),
                title: "Channel C".into(),
                avatar_url: None,
            },
        ];
        import_subscriptions_with_conn(&mut conn, &batch_2).unwrap();

        // Database should now have all 3 channels (A, B, C)
        assert_eq!(get_subscriptions_count_with_conn(&conn).unwrap(), 3);

        let all = get_subscriptions_with_conn(&conn).unwrap();
        let ch_a = all.iter().find(|c| c.id == "UC_A").unwrap();
        assert_eq!(
            ch_a.avatar_url.as_deref(),
            Some("https://example.com/avatar_a.jpg")
        );

        let ch_b = all.iter().find(|c| c.id == "UC_B").unwrap();
        assert_eq!(ch_b.title, "Channel B (Updated Title)");

        let ch_c = all.iter().find(|c| c.id == "UC_C").unwrap();
        assert_eq!(ch_c.title, "Channel C");

        clear_subscriptions_with_conn(&conn).unwrap();
        assert_eq!(get_subscriptions_count_with_conn(&conn).unwrap(), 0);
    }
}
