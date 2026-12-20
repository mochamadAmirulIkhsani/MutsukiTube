use crate::player_controller::{EmbeddedPlayerController, SubtitleOption};

use super::windows::Win32VideoSurface;

pub struct NativeVideoSession {
    pub surface: Option<Win32VideoSurface>,
    pub controller: EmbeddedPlayerController,

    pub pending_video_id: Option<String>,

    pub pending_anime_source: Option<String>,

    pub pending_anime_headers: Vec<(String, String)>,

    pub pending_anime_subtitles: Vec<SubtitleOption>,

    /// Resume position (seconds) to seek to once the anime episode starts.
    pub pending_anime_resume: Option<f64>,
}

impl NativeVideoSession {
    pub fn new() -> Self {
        Self {
            surface: None,
            controller: EmbeddedPlayerController::new(),
            pending_video_id: None,
            pending_anime_source: None,
            pending_anime_headers: Vec::new(),
            pending_anime_subtitles: Vec::new(),
            pending_anime_resume: None,
        }
    }

    pub fn request_video(&mut self, video_id: String) {
        self.pending_anime_source = None;
        self.pending_anime_headers.clear();
        self.pending_anime_subtitles.clear();
        self.pending_anime_resume = None;
        self.pending_video_id = Some(video_id);
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn request_anime_playback(&mut self, source: String, headers: Vec<(String, String)>) {
        self.request_anime_playback_with_subtitles(source, headers, Vec::new());
    }

    pub fn request_anime_playback_with_subtitles(
        &mut self,
        source: String,
        headers: Vec<(String, String)>,
        subtitles: Vec<SubtitleOption>,
    ) {
        self.pending_video_id = None;
        self.pending_anime_source = Some(source);
        self.pending_anime_headers = headers;
        self.pending_anime_subtitles = subtitles;
        self.pending_anime_resume = None;
    }

    pub fn shutdown(&mut self) {
        self.pending_video_id = None;
        self.pending_anime_source = None;
        self.pending_anime_headers.clear();
        self.pending_anime_subtitles.clear();
        self.pending_anime_resume = None;

        self.controller.shutdown();
        self.surface.take();
    }
}

impl Drop for NativeVideoSession {
    fn drop(&mut self) {
        self.shutdown();
    }
}
