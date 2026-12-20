use mutsukitube_embedded_player::{EmbeddedMpvPlayer, EmbeddedPlaybackEvent};

mod timeline;

pub use timeline::TimelineSnapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackState {
    Idle,
    Loading,
    Playing,
    Paused,
    Finished,
    Stopped,
    Error,
}

impl PlaybackState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Loading => "loading",
            Self::Playing => "playing",
            Self::Paused => "paused",
            Self::Finished => "finished",
            Self::Stopped => "stopped",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleOption {
    pub url: String,
    pub title: Option<String>,
    pub language: Option<String>,
    pub default: bool,
}

pub fn preferred_subtitle_index(subs: &[SubtitleOption]) -> Option<usize> {
    if subs.is_empty() {
        return None;
    }
    let matches_lang = |s: &SubtitleOption, targets: &[&str]| {
        s.language.as_deref().is_some_and(|lang| {
            let norm = lang.trim().to_ascii_lowercase();
            targets.iter().any(|t| norm == *t || norm.starts_with(t))
        })
    };
    subs.iter()
        .position(|s| matches_lang(s, &["id", "ind"]))
        .or_else(|| subs.iter().position(|s| s.default))
        .or_else(|| subs.iter().position(|s| matches_lang(s, &["en", "eng"])))
        .or(Some(0))
}

pub struct EmbeddedPlayerController {
    player: Option<EmbeddedMpvPlayer>,
    current_source: Option<String>,
    current_headers: Vec<(String, String)>,
    current_subtitles: Vec<SubtitleOption>,
    subtitles_attached: bool,
    was_on_watch_page: bool,
    playback_state: PlaybackState,
    recovery_attempts: u32,
    max_recovery_attempts: u32,
    last_failed_source: Option<String>,
    reloading_for_recovery: bool,
    /// Whether the *current* media has finished loading. Reset on every
    /// `load_media` so the previous file's libmpv properties cannot leak into
    /// the new media's timeline.
    media_loaded: bool,
    /// Playlist entry id returned by `loadfile replace` for the current load.
    expected_entry_id: Option<i64>,
    /// Playlist entry id observed in the matching `StartFile` event.
    active_entry_id: Option<i64>,
    /// True after `load_media` until a matching `StartFile` arrives, preventing
    /// outgoing `FileLoaded`/`Stopped`/`EndOfFile` events from unlocking the timeline.
    awaiting_start_file: bool,
    /// Monotonic media-load counter. Increments on every `load_media`; used to
    /// reason about which load asynchronous events belong to.
    generation: u64,
    /// Picture-in-Picture mode enabled flag: if true, navigating away from watch
    /// does not automatically stop playback.
    pub pip_enabled: bool,
}

impl EmbeddedPlayerController {
    pub fn new() -> Self {
        Self {
            player: None,
            current_source: None,
            current_headers: Vec::new(),
            current_subtitles: Vec::new(),
            subtitles_attached: false,
            was_on_watch_page: false,
            playback_state: PlaybackState::Idle,
            recovery_attempts: 0,
            max_recovery_attempts: 2,
            last_failed_source: None,
            reloading_for_recovery: false,
            media_loaded: false,
            expected_entry_id: None,
            active_entry_id: None,
            awaiting_start_file: false,
            generation: 0,
            pip_enabled: false,
        }
    }

    pub fn set_pip_enabled(&mut self, enabled: bool) {
        self.pip_enabled = enabled;
    }

    pub fn is_initialized(&self) -> bool {
        self.player.is_some()
    }

    pub fn playback_state(&self) -> PlaybackState {
        self.playback_state
    }

    pub fn is_recovering(&self) -> bool {
        self.recovery_attempts > 0 && self.playback_state == PlaybackState::Loading
    }

    #[cfg(test)]
    pub(crate) fn set_recovery_state_for_test(&mut self, attempts: u32, state: PlaybackState) {
        self.recovery_attempts = attempts;
        self.playback_state = state;
    }

    #[allow(dead_code)]
    pub fn current_source(&self) -> Option<&str> {
        self.current_source.as_deref()
    }

    #[allow(dead_code)]
    pub fn current_headers(&self) -> &[(String, String)] {
        &self.current_headers
    }

    #[cfg(test)]
    pub fn initialize_headless(&mut self) -> Result<(), String> {
        if self.player.is_some() {
            return Ok(());
        }

        match EmbeddedMpvPlayer::new_headless() {
            Ok(player) => {
                self.player = Some(player);
                self.playback_state = PlaybackState::Idle;
                Ok(())
            }
            Err(error) => {
                self.playback_state = PlaybackState::Error;
                Err(error)
            }
        }
    }

    pub fn initialize(&mut self, hwnd: usize) -> Result<(), String> {
        if self.player.is_some() {
            return Ok(());
        }

        match EmbeddedMpvPlayer::new_for_hwnd(hwnd) {
            Ok(player) => {
                self.player = Some(player);
                self.playback_state = PlaybackState::Idle;

                println!("[MutsukiTube] Player controller initialized");

                Ok(())
            }

            Err(error) => {
                self.playback_state = PlaybackState::Error;
                Err(error)
            }
        }
    }

    pub fn load_video(&mut self, source: &str) -> Result<(), String> {
        self.load_media_with_subtitles(source, &[], &[])
    }

    #[allow(dead_code)]
    pub fn load_media(&mut self, source: &str, headers: &[(String, String)]) -> Result<(), String> {
        self.load_media_with_subtitles(source, headers, &[])
    }

    pub fn load_media_with_subtitles(
        &mut self,
        source: &str,
        headers: &[(String, String)],
        subtitles: &[SubtitleOption],
    ) -> Result<(), String> {
        if source.trim().is_empty() {
            self.playback_state = PlaybackState::Error;

            return Err("Video source cannot be empty".into());
        }

        let Some(player) = self.player.as_ref() else {
            self.playback_state = PlaybackState::Error;

            return Err("Embedded player is not initialized".into());
        };

        if !self.reloading_for_recovery {
            self.recovery_attempts = 0;
            self.last_failed_source = None;
        }

        self.playback_state = PlaybackState::Loading;
        self.current_source = None;
        self.current_headers.clear();
        self.current_subtitles.clear();
        self.subtitles_attached = false;

        // New media session: drop any events still queued for the outgoing file
        // (e.g. a late `FileLoaded`) and mark the timeline empty until the
        // incoming file starts and reports its own metadata.
        self.generation = self.generation.wrapping_add(1);
        self.media_loaded = false;
        self.awaiting_start_file = true;
        self.active_entry_id = None;
        self.expected_entry_id = None;
        player.drain_events();

        let entry_id = match player.load_with_headers(source, headers) {
            Ok(id) => id,
            Err(error) => {
                self.playback_state = PlaybackState::Error;
                self.awaiting_start_file = false;
                return Err(error);
            }
        };

        self.expected_entry_id = entry_id;
        self.current_source = Some(source.to_string());
        self.current_headers = headers.to_vec();
        self.current_subtitles = subtitles.to_vec();

        println!("[MutsukiTube] Loading source: {source}");

        Ok(())
    }

    pub fn play(&self) -> Result<(), String> {
        self.player.as_ref().ok_or("Player not initialized")?.play()
    }

    #[allow(dead_code)]
    pub fn pause(&self) -> Result<(), String> {
        self.player
            .as_ref()
            .ok_or("Player not initialized")?
            .pause()
    }

    pub fn toggle_pause(&self) -> Result<(), String> {
        let player = self.player.as_ref().ok_or("Player not initialized")?;

        if player.is_paused()? {
            player.play()
        } else {
            player.pause()
        }
    }

    pub fn stop(&mut self) -> Result<(), String> {
        if let Some(player) = self.player.as_ref()
            && let Err(error) = player.stop()
        {
            self.playback_state = PlaybackState::Error;
            return Err(error);
        }

        self.playback_state = PlaybackState::Stopped;
        self.media_loaded = false;
        self.awaiting_start_file = false;
        self.expected_entry_id = None;
        self.active_entry_id = None;

        Ok(())
    }

    pub fn seek(&self, seconds: f64) -> Result<(), String> {
        if !seconds.is_finite() || seconds < 0.0 {
            return Err("Invalid seek position".into());
        }

        self.player
            .as_ref()
            .ok_or("Player not initialized")?
            .seek(seconds)
    }

    pub fn set_volume(&self, value: f64) -> Result<(), String> {
        if !value.is_finite() {
            return Err("Invalid volume".into());
        }

        self.player
            .as_ref()
            .ok_or("Player not initialized")?
            .set_volume(value.clamp(0.0, 100.0))
    }

    pub fn position(&self) -> Option<f64> {
        self.player.as_ref()?.position().ok()
    }

    pub fn duration(&self) -> Option<f64> {
        self.player.as_ref()?.duration().ok()
    }

    /// Whether the media currently being loaded has finished loading.
    pub fn media_loaded(&self) -> bool {
        self.media_loaded
    }

    /// Monotonic id of the current media load. Changes on every `load_media`.
    pub fn media_generation(&self) -> u64 {
        self.generation
    }

    /// Resolved timeline for the *current* media. While loading, this is empty
    /// so the previous media's duration/position cannot reach the UI.
    pub fn timeline(&self) -> TimelineSnapshot {
        if !self.media_loaded {
            return TimelineSnapshot::default();
        }

        timeline::resolve_timeline(true, self.position(), self.duration())
    }

    pub fn is_paused(&self) -> Option<bool> {
        self.player.as_ref()?.is_paused().ok()
    }

    pub fn on_navigation(&mut self, is_watch_page: bool) {
        if self.was_on_watch_page == is_watch_page {
            return;
        }

        self.was_on_watch_page = is_watch_page;

        if !is_watch_page
            && !self.pip_enabled
            && let Err(error) = self.stop()
        {
            eprintln!("[MutsukiTube] Navigation stop error: {error}");
        }
    }

    fn matches_expected(&self, entry_id: i64) -> bool {
        match self.expected_entry_id {
            Some(expected) if entry_id > 0 => entry_id == expected,
            Some(_) => false,
            None => true,
        }
    }

    #[cfg(test)]
    pub(crate) fn begin_simulated_load(&mut self, source: &str, expected_entry_id: Option<i64>) {
        self.current_source = Some(source.to_string());
        self.playback_state = PlaybackState::Loading;
        self.generation = self.generation.wrapping_add(1);
        self.media_loaded = false;
        self.awaiting_start_file = true;
        self.active_entry_id = None;
        self.expected_entry_id = expected_entry_id;
    }

    pub(crate) fn apply_events(
        &mut self,
        events: &[EmbeddedPlaybackEvent],
        is_paused: Option<bool>,
    ) -> bool {
        let mut recovery_needed = false;

        for event in events {
            match *event {
                EmbeddedPlaybackEvent::StartFile { playlist_entry_id } => {
                    self.media_loaded = false;

                    if self.matches_expected(playlist_entry_id) {
                        self.awaiting_start_file = false;
                        self.active_entry_id = (playlist_entry_id > 0).then_some(playlist_entry_id);

                        if self.current_source.is_some() {
                            self.playback_state = PlaybackState::Loading;
                        }
                    } else {
                        self.awaiting_start_file = true;
                        self.active_entry_id = None;
                    }
                }

                EmbeddedPlaybackEvent::Redirect {
                    playlist_entry_id,
                    insert_id,
                } => {
                    self.media_loaded = false;

                    if self.matches_expected(playlist_entry_id) && insert_id > 0 {
                        self.expected_entry_id = Some(insert_id);
                        self.awaiting_start_file = true;
                        self.active_entry_id = None;
                    }
                }

                EmbeddedPlaybackEvent::FileLoaded => {
                    if self.current_source.is_none() || self.awaiting_start_file {
                        continue;
                    }

                    if self.expected_entry_id.is_some()
                        && self.active_entry_id != self.expected_entry_id
                    {
                        continue;
                    }

                    self.recovery_attempts = 0;
                    self.last_failed_source = None;

                    // The incoming file's own metadata is now authoritative.
                    self.media_loaded = true;

                    let paused = is_paused.unwrap_or(false);

                    self.playback_state = if paused {
                        PlaybackState::Paused
                    } else {
                        PlaybackState::Playing
                    };

                    println!(
                        "[MutsukiTube] File loaded: {}",
                        self.playback_state.as_str()
                    );
                }

                EmbeddedPlaybackEvent::EndOfFile { playlist_entry_id } => {
                    if self.awaiting_start_file || !self.matches_expected(playlist_entry_id) {
                        continue;
                    }

                    if self.current_source.is_some()
                        && !matches!(
                            self.playback_state,
                            PlaybackState::Loading | PlaybackState::Stopped
                        )
                    {
                        self.playback_state = PlaybackState::Finished;

                        println!("[MutsukiTube] Playback finished");
                    }
                }

                EmbeddedPlaybackEvent::Stopped { playlist_entry_id } => {
                    if self.awaiting_start_file
                        || (self.expected_entry_id.is_some()
                            && !self.matches_expected(playlist_entry_id))
                    {
                        continue;
                    }

                    self.media_loaded = false;

                    if !matches!(
                        self.playback_state,
                        PlaybackState::Loading | PlaybackState::Finished | PlaybackState::Error
                    ) {
                        self.playback_state = PlaybackState::Stopped;
                    }
                }

                EmbeddedPlaybackEvent::Error { playlist_entry_id } => {
                    if self.expected_entry_id.is_some() && !self.matches_expected(playlist_entry_id)
                    {
                        continue;
                    }

                    self.media_loaded = false;
                    self.playback_state = PlaybackState::Error;

                    eprintln!("[MutsukiTube] Playback error event");

                    if self.recovery_attempts < self.max_recovery_attempts
                        && self.last_failed_source != self.current_source
                    {
                        recovery_needed = true;
                    }
                }
            }
        }

        recovery_needed
    }

    pub fn poll_events(&mut self) {
        let (events, paused) = {
            let Some(player) = self.player.as_ref() else {
                return;
            };

            (player.poll_events(), player.is_paused().ok())
        };

        let recovery_needed = self.apply_events(&events, paused);

        if recovery_needed {
            self.recovery_attempts += 1;
            self.last_failed_source = self.current_source.clone();

            if let Err(error) = self.replay() {
                eprintln!("[MutsukiTube] Recovery replay failed: {error}");
            }
        }

        if self.media_loaded
            && !self.subtitles_attached
            && !self.current_subtitles.is_empty()
            && let Some(player) = self.player.as_ref()
        {
            self.subtitles_attached = true;
            let preferred = preferred_subtitle_index(&self.current_subtitles);
            for (idx, sub) in self.current_subtitles.iter().enumerate() {
                let select = preferred == Some(idx);
                if let Err(error) = player.add_subtitle(
                    &sub.url,
                    sub.title.as_deref(),
                    sub.language.as_deref(),
                    select,
                ) {
                    eprintln!(
                        "[MutsukiTube] Subtitle attach failed ({}): {error}",
                        sub.url
                    );
                }
            }
        }

        if matches!(
            self.playback_state,
            PlaybackState::Playing | PlaybackState::Paused
        ) && let Some(player) = self.player.as_ref()
            && let Ok(paused) = player.is_paused()
        {
            self.playback_state = if paused {
                PlaybackState::Paused
            } else {
                PlaybackState::Playing
            };
        }
    }

    pub fn replay(&mut self) -> Result<(), String> {
        let source = self.current_source.clone().ok_or("No media loaded")?;
        let headers = self.current_headers.clone();
        let subtitles = self.current_subtitles.clone();

        self.reloading_for_recovery = true;
        let result = self.load_media_with_subtitles(&source, &headers, &subtitles);
        self.reloading_for_recovery = false;

        result?;

        if let Err(error) = self.play() {
            self.playback_state = PlaybackState::Error;
            return Err(error);
        }

        println!("[MutsukiTube] Replaying current video");

        Ok(())
    }

    pub fn shutdown(&mut self) {
        if let Err(error) = self.stop() {
            eprintln!("[MutsukiTube] Stop during shutdown: {error}");
        }

        self.player.take();

        self.current_source = None;
        self.current_headers.clear();
        self.current_subtitles.clear();
        self.subtitles_attached = false;
        self.was_on_watch_page = false;
        self.playback_state = PlaybackState::Idle;
        self.recovery_attempts = 0;
        self.last_failed_source = None;
        self.reloading_for_recovery = false;
        self.media_loaded = false;
        self.awaiting_start_file = false;
        self.expected_entry_id = None;
        self.active_entry_id = None;
        self.generation = 0;
    }
}

impl Default for EmbeddedPlayerController {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_preserves_current_source_and_headers() {
        let mut controller = EmbeddedPlayerController::new();
        controller.initialize_headless().unwrap();

        let source = "https://example.com/video.mp4";
        let headers = vec![("Referer".to_string(), "https://example.com/".to_string())];
        controller.load_media(source, &headers).unwrap();

        assert_eq!(controller.current_source(), Some(source));
        assert_eq!(controller.current_headers(), headers.as_slice());

        controller.stop().unwrap();

        assert_eq!(controller.playback_state(), PlaybackState::Stopped);
        assert!(!controller.media_loaded());
        // Source and headers must be preserved across stop
        assert_eq!(controller.current_source(), Some(source));
        assert_eq!(controller.current_headers(), headers.as_slice());
    }

    #[test]
    fn replay_after_stop_reloads_media_and_starts_playback() {
        let mut controller = EmbeddedPlayerController::new();
        controller.initialize_headless().unwrap();

        let source = "https://example.com/video.mp4";
        let headers = vec![("Referer".to_string(), "https://example.com/".to_string())];
        controller.load_media(source, &headers).unwrap();
        controller.stop().unwrap();

        assert_eq!(controller.playback_state(), PlaybackState::Stopped);

        // Replay should succeed and reload media
        let res = controller.replay();
        assert!(res.is_ok(), "replay after stop failed: {:?}", res);
        assert_eq!(controller.current_source(), Some(source));
        assert_eq!(controller.current_headers(), headers.as_slice());
    }

    #[test]
    fn replay_without_media_fails() {
        let mut controller = EmbeddedPlayerController::new();
        controller.initialize_headless().unwrap();

        let res = controller.replay();
        assert_eq!(res, Err("No media loaded".to_string()));
    }

    #[test]
    fn shutdown_clears_source_and_headers() {
        let mut controller = EmbeddedPlayerController::new();
        controller.initialize_headless().unwrap();

        let source = "https://example.com/video.mp4";
        let headers = vec![("Referer".to_string(), "https://example.com/".to_string())];
        controller.load_media(source, &headers).unwrap();

        controller.shutdown();
        assert_eq!(controller.current_source(), None);
        assert!(controller.current_headers().is_empty());
        assert_eq!(controller.playback_state(), PlaybackState::Idle);
    }

    #[test]
    fn preferred_subtitle_index_priority() {
        let sub = |lang: Option<&str>, default: bool| SubtitleOption {
            url: "https://example.com/sub.ass".into(),
            title: None,
            language: lang.map(str::to_string),
            default,
        };

        assert_eq!(preferred_subtitle_index(&[]), None);
        assert_eq!(
            preferred_subtitle_index(&[sub(Some("es"), false), sub(Some("en"), false)]),
            Some(1)
        );
        assert_eq!(
            preferred_subtitle_index(&[sub(Some("en"), false), sub(Some("ar"), true)]),
            Some(1)
        );
        assert_eq!(
            preferred_subtitle_index(&[sub(Some("en"), true), sub(Some("id"), false)]),
            Some(1)
        );
        assert_eq!(
            preferred_subtitle_index(&[sub(Some("ja"), false), sub(Some("fr"), false)]),
            Some(0)
        );
    }
}
