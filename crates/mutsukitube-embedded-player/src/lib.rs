use rsmpv::{EndFileReason, Event, Mpv, Node};

pub struct EmbeddedMpvPlayer {
    mpv: Mpv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbeddedPlaybackEvent {
    StartFile {
        playlist_entry_id: i64,
    },
    FileLoaded,
    EndOfFile {
        playlist_entry_id: i64,
    },
    Stopped {
        playlist_entry_id: i64,
    },
    Redirect {
        playlist_entry_id: i64,
        insert_id: i64,
    },
    Error {
        playlist_entry_id: i64,
    },
}

fn extract_playlist_entry_id(node: &Node) -> Option<i64> {
    let Node::Map(entries) = node else {
        return None;
    };
    entries
        .iter()
        .find_map(|(key, value)| match (key.as_str(), value) {
            ("playlist_entry_id", Node::Int64(id)) if *id > 0 => Some(*id),
            _ => None,
        })
}

impl EmbeddedMpvPlayer {
    pub fn new_headless() -> Result<Self, String> {
        let mpv = Mpv::builder()
            .map_err(|error| error.to_string())?
            .set_property("vo", "null")
            .map_err(|error| error.to_string())?
            .set_property("ao", "null")
            .map_err(|error| error.to_string())?
            .build()
            .map_err(|error| error.to_string())?;

        let _ = mpv.command(&[
            "change-list",
            "script-opts",
            "append",
            "ytdl_hook-ytdl_args=--extractor-args=youtube:player_client=android,ios,web",
        ]);

        Ok(Self { mpv })
    }

    pub fn load(&self, url: &str) -> Result<Option<i64>, String> {
        self.load_with_headers(url, &[])
    }

    pub fn load_with_headers(
        &self,
        url: &str,
        headers: &[(String, String)],
    ) -> Result<Option<i64>, String> {
        let node = if headers.is_empty() {
            self.mpv
                .command_ret(&["loadfile", url, "replace"])
                .map_err(|error| error.to_string())?
        } else {
            let header_fields = headers
                .iter()
                .map(|(key, value)| format!("{key}: {value}"))
                .collect::<Vec<_>>()
                .join(",");

            self.mpv
                .command_ret(&[
                    "loadfile",
                    url,
                    "replace",
                    "-1",
                    &format!("http-header-fields={header_fields}"),
                ])
                .map_err(|error| error.to_string())?
        };

        Ok(extract_playlist_entry_id(&node))
    }

    pub fn play(&self) -> Result<(), String> {
        self.mpv
            .set_property("pause", false)
            .map_err(|error| error.to_string())
    }

    pub fn pause(&self) -> Result<(), String> {
        self.mpv
            .set_property("pause", true)
            .map_err(|error| error.to_string())
    }

    pub fn stop(&self) -> Result<(), String> {
        self.mpv
            .command(&["stop"])
            .map_err(|error| error.to_string())
    }

    pub fn seek(&self, seconds: f64) -> Result<(), String> {
        if !seconds.is_finite() || seconds < 0.0 {
            return Err("Invalid seek position".into());
        }

        println!("[MutsukiTube] libmpv seek requested: {:.2}s", seconds);

        self.mpv
            .command(&["seek", &seconds.to_string(), "absolute"])
            .map_err(|error| error.to_string())?;

        println!("[MutsukiTube] libmpv seek command accepted");

        Ok(())
    }

    pub fn set_volume(&self, volume: f64) -> Result<(), String> {
        self.mpv
            .set_property("volume", volume.clamp(0.0, 100.0))
            .map_err(|error| error.to_string())
    }

    pub fn add_subtitle(
        &self,
        url: &str,
        title: Option<&str>,
        lang: Option<&str>,
        select: bool,
    ) -> Result<(), String> {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return Err("Subtitle URL cannot be empty".into());
        }
        let flag = if select { "select" } else { "auto" };
        self.mpv
            .command(&[
                "sub-add",
                trimmed,
                flag,
                title.unwrap_or(""),
                lang.unwrap_or(""),
            ])
            .map_err(|error| error.to_string())
    }

    pub fn new_for_hwnd(hwnd: usize) -> Result<Self, String> {
        if hwnd == 0 {
            return Err("Invalid HWND".into());
        }

        let window_id = (hwnd as u32).to_string();

        let mpv = Mpv::builder()
            .map_err(|error| error.to_string())?
            .set_property("wid", window_id)
            .map_err(|error| error.to_string())?
            .set_property("hwdec", "auto-safe")
            .map_err(|error| error.to_string())?
            .set_property("force-window", "yes")
            .map_err(|error| error.to_string())?
            .build()
            .map_err(|error| error.to_string())?;

        let _ = mpv.command(&[
            "change-list",
            "script-opts",
            "append",
            "ytdl_hook-ytdl_args=--extractor-args=youtube:player_client=android,ios,web",
        ]);

        Ok(Self { mpv })
    }

    pub fn is_paused(&self) -> Result<bool, String> {
        self.mpv
            .get_property::<bool>("pause")
            .map_err(|error| error.to_string())
    }

    pub fn position(&self) -> Result<f64, String> {
        self.mpv
            .get_property::<f64>("playback-time")
            .map_err(|error| error.to_string())
    }

    pub fn duration(&self) -> Result<f64, String> {
        self.mpv
            .get_property::<f64>("duration")
            .map_err(|error| error.to_string())
    }

    pub fn volume(&self) -> Result<f64, String> {
        self.mpv
            .get_property::<f64>("volume")
            .map_err(|error| error.to_string())
    }

    /// Discard every queued libmpv event without translating it.
    ///
    /// Called right before `loadfile replace` so a `FileLoaded` that libmpv
    /// queued for the outgoing file cannot be mistaken for the incoming file's
    /// load (which would expose the previous media's duration prematurely).
    pub fn drain_events(&self) {
        while self.mpv.poll_event().is_some() {}
    }

    pub fn poll_events(&self) -> Vec<EmbeddedPlaybackEvent> {
        let mut events = Vec::new();

        while let Some(event) = self.mpv.poll_event() {
            match event {
                Event::StartFile { playlist_entry_id } => {
                    events.push(EmbeddedPlaybackEvent::StartFile { playlist_entry_id });
                }

                Event::FileLoaded => {
                    events.push(EmbeddedPlaybackEvent::FileLoaded);
                }

                Event::EndFile {
                    reason,
                    playlist_entry_id,
                    playlist_insert_id,
                    ..
                } => match reason {
                    EndFileReason::Eof => {
                        events.push(EmbeddedPlaybackEvent::EndOfFile { playlist_entry_id });
                    }

                    EndFileReason::Stop => {
                        events.push(EmbeddedPlaybackEvent::Stopped { playlist_entry_id });
                    }

                    EndFileReason::Redirect => {
                        events.push(EmbeddedPlaybackEvent::Redirect {
                            playlist_entry_id,
                            insert_id: playlist_insert_id,
                        });
                    }

                    EndFileReason::Error => {
                        events.push(EmbeddedPlaybackEvent::Error { playlist_entry_id });

                        eprintln!("[MutsukiTube] libmpv failed while loading or playing media");
                    }

                    _ => {}
                },

                _ => {}
            }
        }

        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_without_headers_does_not_return_invalid_parameter() {
        let player = EmbeddedMpvPlayer::new_headless().unwrap();
        player.load("https://example.com/video.mp4").unwrap();
    }

    #[test]
    fn load_with_headers_does_not_return_invalid_parameter() {
        let player = EmbeddedMpvPlayer::new_headless().unwrap();
        player
            .load_with_headers(
                "https://example.com/video.mp4",
                &[("Referer".to_string(), "https://example.com/".to_string())],
            )
            .unwrap();
    }

    #[test]
    fn extract_playlist_entry_id_validates_shape_and_sign() {
        let valid = Node::Map(vec![("playlist_entry_id".to_string(), Node::Int64(42))]);
        assert_eq!(extract_playlist_entry_id(&valid), Some(42));

        let zero = Node::Map(vec![("playlist_entry_id".to_string(), Node::Int64(0))]);
        assert_eq!(extract_playlist_entry_id(&zero), None);

        let negative = Node::Map(vec![("playlist_entry_id".to_string(), Node::Int64(-3))]);
        assert_eq!(extract_playlist_entry_id(&negative), None);

        assert_eq!(extract_playlist_entry_id(&Node::None), None);
    }

    #[test]
    fn test_ytdl_raw_options() {
        let player = EmbeddedMpvPlayer::new_headless().unwrap();
        let cmd_res = player.mpv.command(&[
            "change-list",
            "script-opts",
            "append",
            "ytdl_hook-ytdl_args=--extractor-args=youtube:player_client=android,ios,web",
        ]);
        println!("command change-list script-opts result: {:?}", cmd_res);
        assert!(cmd_res.is_ok());
    }
}
