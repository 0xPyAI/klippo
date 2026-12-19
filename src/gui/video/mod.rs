//! Desktop video preferences, media identity and disk estimates.
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crate::core::video::{self, Media, Organize, Preferences, Quality};
use crate::gui::state::{format_bytes, AppSettings, Category, DownloadItem, DownloadKind, KlippoApp};
use crate::gui::views::dialog_ui::{name_combo, note};
use eframe::egui;

pub mod converter;
pub mod covers;
pub mod inspector;
pub(crate) mod job;
pub mod preview;

impl Media {
    pub fn read_youtube(&mut self, yt: &crate::core::YoutubeSpec) {
        self.audio_only = yt.video.is_none();
        self.duration = yt.duration_ms / 1000;
        self.estimate = yt.estimated_size().or(self.estimate);
        self.page = yt.watch_url();
        self.source_id = format!("youtube:{}", yt.video_id);
        self.format_id = format!("{}+{}", yt.video.as_ref().map_or(0, |v| v.itag), yt.audio.itag);
    }
}

impl AppSettings {
    pub(crate) fn inspection_preferences(&self) -> Preferences {
        Preferences { audio_languages: self.audio_langs(), ..self.video.clone() }
    }

    pub fn media_directory(&self, category: Category, kind: DownloadKind, url: &str, media: &Media) -> PathBuf {
        let dir = self.category_dir(category);
        if category == Category::Video || matches!(kind, DownloadKind::Hls | DownloadKind::Youtube) || !media.is_empty() {
            self.video.organize.directory(&dir, url, media)
        } else {
            dir
        }
    }
}

impl KlippoApp {
    pub(crate) fn media_duplicate(&self, url: &str, media: &Media, private: bool, started: Option<u64>) -> Option<&DownloadItem> {
        duplicate_in(&self.downloads, url, media, private, started)
    }
}

pub(crate) fn duplicate_in<'a>(
    list: &'a [DownloadItem],
    url: &str,
    media: &Media,
    private: bool,
    started: Option<u64>,
) -> Option<&'a DownloadItem> {
    list.iter().find(|d| {
        if d.private != private || Some(d.id) == started {
            return false;
        }
        if !d.media.is_empty()
            || !media.is_empty()
            || d.category == Category::Video
            || matches!(d.kind, DownloadKind::Hls | DownloadKind::Youtube)
        {
            video::matches(&d.url, &d.media, url, media)
        } else {
            d.url == url.trim()
        }
    })
}

pub fn quality_picker(ui: &mut egui::Ui, quality: &mut Quality) -> bool {
    let old = *quality;
    let combo = egui::ComboBox::from_id_salt("default_quality").selected_text(quality.label()).width(176.).show_ui(ui, |ui| {
        for choice in Quality::ALL {
            ui.selectable_value(quality, choice, choice.label());
        }
    });
    name_combo(&combo, "Preferred video quality", quality.label());
    old != *quality
}

pub fn settings(ui: &mut egui::Ui, prefs: &mut Preferences) {
    egui::Grid::new("video_preferences").spacing([15., 7.]).num_columns(2).show(ui, |ui| {
        ui.label("Preferred quality");
        quality_picker(ui, &mut prefs.quality);
        ui.end_row();
        ui.label("Group videos by");
        let combo = egui::ComboBox::from_id_salt("video_grouping").selected_text(prefs.organize.label()).width(176.).show_ui(ui, |ui| {
            for choice in Organize::ALL {
                ui.selectable_value(&mut prefs.organize, choice, choice.label());
            }
        });
        name_combo(&combo, "Group videos by", prefs.organize.label());
        ui.end_row();
        for (label, path) in [("FFmpeg", &mut prefs.ffmpeg), ("yt-dlp", &mut prefs.extractor)] {
            let title = ui.label(label);
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(path).desired_width(210.).hint_text("Auto-detect on PATH")).labelled_by(title.id);
                if ui.button("Browse…").clicked() {
                    if let Some(file) =
                        rfd::FileDialog::new().set_title(format!("Select {label}")).add_filter("Program", &["exe"]).pick_file()
                    {
                        *path = file.display().to_string();
                    }
                }
            });
            ui.end_row();
        }
    });
    note(ui, "FFmpeg enables previews and conversion. Optional yt-dlp supports additional video pages and playlists.");
    ui.add_space(6.);
}

#[derive(Clone, Debug, Default)]
pub struct SpaceCheck {
    target: PathBuf,
    temp: PathBuf,
    at: Option<Instant>,
    space: Arc<OnceLock<(Option<u64>, Option<u64>)>>,
}

fn free_space(path: &Path) -> Option<u64> {
    #[cfg(windows)]
    return path.ancestors().find(|p| p.is_dir()).and_then(crate::core::storage::sparse::free_space);
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

fn budget(kind: DownloadKind, bytes: u64) -> (u64, u64) {
    // HLS can hold the segments, concatenated streams and a joined temporary file at once.
    let copies = match kind {
        DownloadKind::Hls => 3,
        DownloadKind::Youtube => 2,
        _ => 0,
    };
    (bytes, bytes.saturating_mul(copies))
}

pub fn storage_hint(app: &mut KlippoApp, ui: &mut egui::Ui) {
    let add = &mut app.add;
    let size = add.download_size();
    let Some(bytes) = size.filter(|s| *s > 0) else { return };
    let temp = &app.settings.temp_dir;
    let temp = if temp.as_os_str().is_empty() { &add.dir } else { temp };
    let cache = &mut add.space;
    if cache.at.is_none_or(|at| at.elapsed() > Duration::from_secs(10)) || cache.target != add.dir || cache.temp != *temp {
        if cache.at.is_some_and(|at| at.elapsed() < Duration::from_millis(400)) {
            return;
        }
        cache.target.clone_from(&add.dir);
        cache.temp.clone_from(temp);
        cache.at = Some(Instant::now());
        cache.space = Default::default();
        let job = cache.clone();
        let ctx = ui.ctx().clone();
        let _ = std::thread::Builder::new().name("klippo-disk-space".into()).spawn(move || {
            let _ = job.space.set((free_space(&job.target), free_space(&job.temp)));
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        });
    }
    let (output, scratch) = budget(add.kind, bytes);
    let same = temp.components().next() == add.dir.components().next();
    let (dest_free, temp_free) = cache.space.get().copied().unwrap_or_default();
    let chapters = add.media.selected_chapters() > 0;
    let needed = if same { output.saturating_add(scratch) } else { output };
    let short = dest_free.is_some_and(|n| n < needed) || (!same && temp_free.is_some_and(|n| n < scratch));
    let mut text = if chapters {
        format!("Estimated space   {} source + clips", format_bytes(output))
    } else {
        format!("Estimated space   {} file", format_bytes(output))
    };
    if scratch > 0 {
        text.push_str(&format!(" + up to {} temporary", format_bytes(scratch)));
    }
    if let Some(n) = dest_free {
        text.push_str(&format!("   ·   {} free", format_bytes(n)));
    }
    if !same && scratch > 0 {
        if let Some(n) = temp_free {
            text.push_str(&format!("   ·   {} free in Temp", format_bytes(n)));
        }
    }
    if short {
        ui.colored_label(crate::gui::theme::current(ui.ctx()).warning, format!("Space may be low. {text}"));
    } else {
        note(ui, &text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_includes_temporary_tracks_without_overflow() {
        assert_eq!(budget(DownloadKind::Http, 100), (100, 0));
        assert_eq!(budget(DownloadKind::Hls, 100), (100, 300));
        assert_eq!(budget(DownloadKind::Youtube, u64::MAX), (u64::MAX, u64::MAX));
    }
}
