use std::process::{Child, Command, Stdio};

#[derive(Debug, thiserror::Error)]
pub enum PlayerError {
    #[error("invalid YouTube video id: {0}")]
    InvalidVideoId(String),
    #[error("failed to launch mpv: {0}")]
    Launch(#[from] std::io::Error),
}

pub struct ExternalMpvPlayer;

fn is_valid_video_id(video_id: &str) -> bool {
    video_id.len() == 11
        && video_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn mpv_youtube_args(url: &str) -> Vec<String> {
    vec![
        "--hwdec=auto-safe".to_string(),
        "--force-window=yes".to_string(),
        r#"--ytdl-raw-options=extractor-args="youtube:player_client=android,ios,web""#.to_string(),
        "--".to_string(),
        url.to_string(),
    ]
}

impl ExternalMpvPlayer {
    pub fn play_youtube(video_id: &str) -> Result<Child, PlayerError> {
        if !is_valid_video_id(video_id) {
            return Err(PlayerError::InvalidVideoId(video_id.to_string()));
        }

        let url = format!("https://www.youtube.com/watch?v={video_id}");
        let mut cmd = Command::new("mpv");
        cmd.args(mpv_youtube_args(&url))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }

        Ok(cmd.spawn()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_video_ids() {
        assert!(matches!(
            ExternalMpvPlayer::play_youtube("bad&list=PL1"),
            Err(PlayerError::InvalidVideoId(_))
        ));
        assert!(matches!(
            ExternalMpvPlayer::play_youtube(""),
            Err(PlayerError::InvalidVideoId(_))
        ));
    }

    #[test]
    fn mpv_args_quote_commas_and_put_flags_before_separator() {
        let url = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
        let args = mpv_youtube_args(url);
        let sep = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(args.last().map(String::as_str), Some(url));
        assert!(sep > 0 && sep == args.len() - 2);
        assert!(
            args.iter().any(|a| a
                == r#"--ytdl-raw-options=extractor-args="youtube:player_client=android,ios,web""#)
        );
    }
}
