//! Bounded, in-memory covers. The GUI only queues visible thumbnails.
//! Loading a saved list never triggers requests to the original websites.
use super::job::Job;
use crate::core::{
    video::{
        ffmpeg::{self, Frames, Input},
        poster, Media,
    },
    HLSGrabber, YoutubeGrabber,
};
use crate::gui::state::{Category, DownloadItem, DownloadKind, DownloadStatus, KlippoApp};
use eframe::egui::{self, Context, Rect, TextureHandle, Ui};
use std::{
    cell::RefCell,
    collections::{hash_map::DefaultHasher, VecDeque},
    hash::{Hash, Hasher},
    path::PathBuf,
    time::{Duration, Instant},
};

const CAPACITY: usize = 80;
const WORKERS: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Key {
    Poster(u64),
    Local(u64, bool),
}
struct Entry {
    key: Key,
    job: Option<Job<Frames>>,
    texture: Option<TextureHandle>,
    time: Instant,
}
#[derive(Default)]
pub struct Covers(RefCell<VecDeque<Entry>>);

impl DownloadItem {
    pub fn is_video(&self) -> bool {
        !self.media.audio_only
            && (self.category == Category::Video
                || self.category != Category::Music && matches!(self.kind, DownloadKind::Hls | DownloadKind::Youtube)
                || matches!(
                    self.save_path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase().as_str(),
                    "mp4" | "m4v" | "mkv" | "mov" | "flv" | "webm" | "ogv" | "avi" | "ts" | "wmv" | "mpeg" | "mpg" | "3gp"
                ))
    }
    pub fn can_convert(&self) -> bool {
        self.status == DownloadStatus::Completed
            && self.media.selected_chapters() <= 1
            && self.kind != DownloadKind::Torrent
            && (self.is_video() || self.category == Category::Music || self.media.audio_only)
    }
    pub fn can_preview(&self) -> bool {
        if !self.is_video() || self.kind == DownloadKind::Torrent || self.media.selected_chapters() > 1 {
            return false;
        }
        if self.status != DownloadStatus::Completed && (self.media.live || self.kind == DownloadKind::Http && self.media.selected_chapters() > 0) {
            return false;
        }
        match self.status {
            DownloadStatus::Completed => true,
            DownloadStatus::Paused | DownloadStatus::Downloading | DownloadStatus::Failed => self.downloaded_bytes > 0,
            _ => false,
        }
    }
}
#[derive(Clone)]
pub(super) struct Local {
    kind: DownloadKind,
    path: PathBuf,
    complete: bool,
}
impl Local {
    pub fn new(item: &DownloadItem) -> Self {
        Self { kind: item.kind, path: item.save_path.clone(), complete: item.status == DownloadStatus::Completed }
    }

    pub async fn read(self, ffmpeg: &str, preview: bool) -> Result<Frames, String> {
        let input = match self.kind {
            DownloadKind::Hls if !self.complete => {
                let folder = HLSGrabber::temp_dir_for(&self.path);
                let parts: Vec<_> = (0..12).map(|i| folder.join(format!("v_{i:05}.part"))).take_while(|p| p.is_file()).collect();
                if parts.is_empty() {
                    return Err("The first video segment is still downloading. Try again shortly.".into());
                }
                if parts.len() == 1 {
                    Input::File(parts[0].clone())
                } else {
                    Input::Parts(parts)
                }
            }
            DownloadKind::Youtube if !self.complete => Input::File(YoutubeGrabber::parts_dir_for(&self.path).join("video.mp4")),
            _ => Input::File(self.path),
        };
        ffmpeg::decode(ffmpeg, &input, preview).await
    }
}

fn poster_key(media: &Media) -> Option<Key> {
    if media.poster.is_empty() || media.page.is_empty() {
        return None;
    }
    let mut key = DefaultHasher::new();
    media.poster.hash(&mut key);
    Some(Key::Poster(key.finish()))
}

impl Covers {
    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }
    pub fn remove(&self, id: u64) {
        self.0.borrow_mut().retain(|e| !matches!(e.key,Key::Local(i,_) if i==id));
    }
    fn get(&self, ctx: &Context, key: Key, start: Option<impl FnOnce() -> Job<Frames>>) -> Option<TextureHandle> {
        let mut cache = self.0.borrow_mut();
        let mut active = 0;
        for entry in cache.iter_mut() {
            if let Some(job) = &entry.job {
                if let Some(result) = job.poll() {
                    entry.job = None;
                    entry.time = Instant::now();
                    if let Ok(frames) = result {
                        if let Some(rgb) = frames.frame(0) {
                            let image = egui::ColorImage::from_rgb(frames.size, rgb);
                            entry.texture = Some(ctx.load_texture("video-cover", image, egui::TextureOptions::LINEAR));
                        }
                    }
                } else {
                    active += 1;
                }
            }
        }
        if let Some(i) = cache.iter().position(|e| e.key == key) {
            let entry = cache.remove(i)?;
            let retry = entry.texture.is_none()
                && entry.job.is_none()
                && matches!(key, Key::Local(_, false))
                && entry.time.elapsed() >= Duration::from_secs(12);
            if !retry {
                let texture = entry.texture.clone();
                cache.push_back(entry);
                return texture;
            }
        }
        let start = start?;
        if active >= WORKERS {
            return None;
        }
        while cache.len() >= CAPACITY {
            let i = cache.iter().position(|e| e.job.is_none())?;
            cache.remove(i);
        }
        cache.push_back(Entry { key, texture: None, job: Some(start()), time: Instant::now() });
        None
    }

    /// Only an explicit inspection or Add screen may request a network image.
    pub fn inspect(&self, app: &KlippoApp, ctx: &Context, media: &Media, private: bool) -> Option<TextureHandle> {
        if private {
            return None;
        }
        let key = poster_key(media)?;
        self.get(
            ctx,
            key,
            Some(|| {
                let options = app.page_request_options(&media.poster);
                let ffmpeg = app.settings.video.ffmpeg.clone();
                let info = media.clone();
                Job::start(ctx, "poster", move |_| async move { poster::load(&info, &options, &ffmpeg).await })
            }),
        )
    }

    pub fn item(&self, app: &KlippoApp, ctx: &Context, item: &DownloadItem) -> Option<TextureHandle> {
        if !item.is_video() || matches!(item.status, DownloadStatus::Verifying | DownloadStatus::Blocked) {
            return None;
        }
        let key = Key::Local(item.id, item.status == DownloadStatus::Completed);
        if item.can_preview() {
            let result = self.get(
                ctx,
                key,
                Some(|| {
                    let input = Local::new(item);
                    let ffmpeg = app.settings.video.ffmpeg.clone();
                    Job::start(ctx, "thumbnail", move |_| async move { input.read(&ffmpeg, false).await })
                }),
            );
            if result.is_some() {
                return result;
            }
        }
        if item.private {
            return None;
        }
        self.get(ctx, poster_key(&item.media)?, None::<fn() -> Job<Frames>>)
    }
}

pub fn paint(ui: &Ui, rect: Rect, texture: &TextureHandle) {
    egui::Image::new(texture).rounding(6.).paint_at(ui, rect);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn previews_allow_available_video_parts_and_respect_completion_checks() {
        let mut item: DownloadItem = serde_json::from_value(serde_json::json!({
            "id":5, "filename":"clip.mp4","url":"https://site.example/clip.mp4","save_path":"clip.mp4","category":"Video",
            "downloaded_bytes":0,"status":"Downloading","speed_bps":0.0,"date_added":"","resumable":true,"connections":4,"segments":[]
        }))
        .unwrap();
        assert!(!item.can_preview());
        item.downloaded_bytes = 128;
        assert!(item.can_preview());
        assert!(!item.can_convert());
        for status in [DownloadStatus::Verifying, DownloadStatus::Blocked, DownloadStatus::Merging] {
            item.status = status;
            assert!(!item.can_preview() && !item.can_convert());
        }
        item.status = DownloadStatus::Completed;
        assert!(item.can_preview() && item.can_convert());
        item.media.audio_only = true;
        assert!(!item.can_preview() && item.can_convert());
    }
}
