use serde::de::Deserializer;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    #[serde(rename = "pluginVersion")]
    pub version: String,
    pub base_url: String,
    pub language: String,
    pub description: String,
    #[serde(default)]
    pub protocol_version: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Anime {
    pub provider_id: String,
    pub title: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alt_titles: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Episode {
    pub provider_id: String,
    pub number: i32,
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleTrack {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default)]
    pub default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StreamInfo {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub referer: Option<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_null_map",
        skip_serializing_if = "HashMap::is_empty"
    )]
    pub headers: HashMap<String, String>,
    #[serde(
        default,
        deserialize_with = "deserialize_null_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub subtitles: Vec<SubtitleTrack>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expiry_note: Option<String>,
}

impl StreamInfo {
    pub fn headers_or_empty(&self) -> &HashMap<String, String> {
        &self.headers
    }
}

fn deserialize_null_map<'de, D>(deserializer: D) -> Result<HashMap<String, String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<HashMap<String, String>>::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_null_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<T>>::deserialize(deserializer)?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_info_deserializes_null_headers() {
        let raw = r#"{"url":"https://example.com/video.mp4","headers":null,"height":720,"source":"streams-720p"}"#;
        let info: StreamInfo = serde_json::from_str(raw).unwrap();
        assert!(info.headers.is_empty());
        assert!(info.subtitles.is_empty());
        assert_eq!(info.height, Some(720));
    }

    #[test]
    fn stream_info_deserializes_null_and_populated_subtitles() {
        let raw_null = r#"{"url":"https://example.com/master.m3u8","subtitles":null}"#;
        let info_null: StreamInfo = serde_json::from_str(raw_null).unwrap();
        assert!(info_null.subtitles.is_empty());

        let raw_subs = r#"{"url":"https://example.com/master.m3u8","subtitles":[{"url":"https://example.com/en.ass","language":"en","label":"English","default":true}]}"#;
        let info_subs: StreamInfo = serde_json::from_str(raw_subs).unwrap();
        assert_eq!(info_subs.subtitles.len(), 1);
        assert_eq!(info_subs.subtitles[0].language.as_deref(), Some("en"));
        assert_eq!(info_subs.subtitles[0].label.as_deref(), Some("English"));
        assert!(info_subs.subtitles[0].default);
    }
}
