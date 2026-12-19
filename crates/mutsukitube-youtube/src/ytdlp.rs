use std::time::Duration;

use async_trait::async_trait;

use mutsukitube_core::{ProviderError, Video, VideoProvider};

use serde::Deserialize;
use tokio::process::Command;

const YTDLP_TIMEOUT: Duration = Duration::from_secs(30);

pub struct YtDlpProvider;

fn ytdlp_command() -> Command {
    let mut cmd = Command::new("yt-dlp");
    cmd.kill_on_drop(true);
    #[cfg(target_os = "windows")]
    {
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

fn is_valid_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

async fn run_ytdlp(args: &[&str]) -> Result<std::process::Output, ProviderError> {
    let mut cmd = ytdlp_command();
    cmd.args(args);
    tokio::time::timeout(YTDLP_TIMEOUT, cmd.output())
        .await
        .map_err(|_| ProviderError::Network("yt-dlp timed out".into()))?
        .map_err(|error| ProviderError::Other(error.to_string()))
}

fn parse_ytdlp_lines(output: &std::process::Output) -> Result<Vec<Video>, ProviderError> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let videos: Vec<Video> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<YtDlpVideo>(line).ok())
        .map(Video::from)
        .collect();

    if videos.is_empty() && !output.status.success() {
        return Err(ProviderError::Other(
            String::from_utf8_lossy(&output.stderr).to_string(),
        ));
    }

    Ok(videos)
}

impl YtDlpProvider {
    pub fn new() -> Self {
        Self
    }

    pub async fn trending(
        &self,
        category: Option<&str>,
        country: Option<&str>,
    ) -> Result<Vec<Video>, ProviderError> {
        let country = country.unwrap_or("ID");
        let query = crate::native::trending_query(category, country);
        let search_query = format!("ytsearch24:{query}");

        let output = run_ytdlp(&[
            "--flat-playlist",
            "--ignore-errors",
            "--dump-json",
            "--skip-download",
            "--no-warnings",
            "--",
            &search_query,
        ])
        .await?;

        parse_ytdlp_lines(&output)
    }
}

impl Default for YtDlpProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Deserialize)]
struct YtDlpThumbnail {
    url: String,
}

#[derive(Debug, Deserialize)]
struct YtDlpVideo {
    id: String,
    title: String,

    #[serde(default)]
    channel: Option<String>,

    #[serde(default)]
    uploader: Option<String>,

    #[serde(default)]
    thumbnail: Option<String>,

    #[serde(default)]
    thumbnails: Vec<YtDlpThumbnail>,

    duration: Option<f64>,
}

impl From<YtDlpVideo> for Video {
    fn from(value: YtDlpVideo) -> Self {
        let thumbnail = value
            .thumbnail
            .filter(|t| !t.is_empty())
            .or_else(|| value.thumbnails.into_iter().last().map(|t| t.url))
            .unwrap_or_default();

        Video {
            id: value.id,

            title: value.title,

            channel: value
                .channel
                .or(value.uploader)
                .unwrap_or_else(|| "Unknown channel".to_string()),

            thumbnail,

            duration: value.duration.map(|duration| duration as u64),
        }
    }
}

#[async_trait]
impl VideoProvider for YtDlpProvider {
    async fn search(&self, query: &str) -> Result<Vec<Video>, ProviderError> {
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }

        let search_query = format!("ytsearch12:{query}");

        let output = run_ytdlp(&[
            "--flat-playlist",
            "--ignore-errors",
            "--dump-json",
            "--skip-download",
            "--no-warnings",
            "--",
            &search_query,
        ])
        .await?;

        parse_ytdlp_lines(&output)
    }

    async fn video(&self, id: &str) -> Result<Video, ProviderError> {
        if !is_valid_video_id(id) {
            return Err(ProviderError::Other(format!(
                "Invalid YouTube video ID: {id}"
            )));
        }

        let url = format!("https://www.youtube.com/watch?v={id}");

        let output = run_ytdlp(&[
            "--no-playlist",
            "--dump-json",
            "--skip-download",
            "--no-warnings",
            "--",
            &url,
        ])
        .await?;

        if !output.status.success() {
            return Err(ProviderError::Other(
                String::from_utf8_lossy(&output.stderr).to_string(),
            ));
        }

        let video = serde_json::from_slice::<YtDlpVideo>(&output.stdout)
            .map_err(|error| ProviderError::Parse(error.to_string()))?;

        Ok(video.into())
    }
}
