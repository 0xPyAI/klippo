//! Desktop video preferences, media identity and disk estimates.
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crate::core::video::{self, Media, Organize, Preferences, Quality};
use crate::gui::state::{format_bytes, AppSettings, Category, DownloadItem, DownloadKind, KlippoApp};
use crate::gui::views::dialog_ui::{name_combo, note};
use eframe::egui;

pub mod converter;
pub mod duplicates;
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
        if let Some(track) = yt.audio_track_index().and_then(|i| yt.audio_tracks.get(i)) {
            self.audio_language = video::clean_text(&track.lang, 48);
        }
        self.format_id = format!("{}+{}", yt.video.as_ref().map_or(0, |v| v.itag), yt.audio.itag);
    }
}

impl AppSettings {
    pub(crate) fn inspection_preferences(&self, preset: &video::presets::SitePreset) -> Preferences {
        Preferences { quality: preset.quality, audio_languages: preset.audio(&self.audio_langs()), ..self.video.clone() }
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
    pub(crate) fn save_site_preset(&mut self, edit: video::presets::SiteEdit) -> Result<(), String> {
        if !edit.valid() {
            return Err("Enter a website and a list of audio languages.".into());
        }
        if self.settings_backup.is_some() {
            return Err("Close Settings before editing a website preset.".into());
        }
        let previous = self.settings.video.sites.clone();
        if let Some(preset) = edit.preset {
            if previous.len() >= 256 && !previous.contains_key(&edit.host) {
                return Err("Remove an unused website preset before adding another.".into());
            }
            self.settings.video.sites.insert(edit.host, preset);
        } else {
            self.settings.video.sites.remove(&edit.host);
        }
        self.save_downloads();
        if let Some(message) = crate::gui::privacy::warning() {
            self.settings.video.sites = previous;
            // The settings write can succeed before the history write fails.
            // Keep a fresh config request consistent with the failed receipt.
            self.save_downloads();
            return Err(message.into());
        }
        Ok(())
    }

    pub(crate) fn media_duplicate(&self, url: &str, media: &Media, private: bool, started: Option<u64>) -> Option<&DownloadItem> {
        duplicate_in(&self.downloads, url, media, private, started)
    }

    pub(crate) fn similar_video(&self, media: &Media, private: bool, started: Option<u64>) -> Option<&DownloadItem> {
        self.downloads.iter().find(|d| d.private == private && Some(d.id) != started && video::similar(&d.media, media))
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

/// Check once when the dialog opens or the user chooses Auto. A network
/// location on PATH should never block the UI. Media jobs search afresh.
fn show_automatic_helper(ui: &mut egui::Ui, name: &'static str, label: &str, refresh: bool) {
    type Search = Arc<OnceLock<Option<PathBuf>>>;
    let revision = ui.data(|d| d.get_temp::<u64>(egui::Id::new("video_tool_revision")).unwrap_or_default());
    let id = ui.make_persistent_id(("automatic_helper", name, revision));
    let pass = ui.ctx().cumulative_pass_nr_for(egui::ViewportId::ROOT);
    let cached = ui.data(|d| d.get_temp::<(u64, Search)>(id));
    let search = match cached {
        Some((last, search)) if search.get().is_none() || (!refresh && last + 1 >= pass) => search,
        _ => {
            let search = Search::default();
            let result = search.clone();
            let ctx = ui.ctx().clone();
            let worker = std::thread::Builder::new().name(format!("klippo-find-{name}")).spawn(move || {
                let _ = result.set(video::tools::locate("", name));
                ctx.request_repaint_of(egui::ViewportId::ROOT);
            });
            if worker.is_err() {
                let _ = search.set(None);
            }
            search
        }
    };
    ui.data_mut(|d| d.insert_temp(id, (pass, search.clone())));
    match search.get() {
        Some(Some(path)) => {
            let text = egui::RichText::new(format!("Detected {label} at {}", path.display()))
                .size(crate::gui::theme::LIST_FONT)
                .color(crate::gui::theme::current(ui.ctx()).text_secondary);
            ui.add(egui::Label::new(text).wrap().selectable(true));
        }
        Some(None) => note(ui, &format!("{label} not found. Choose Install or update video tools, or browse for a local copy.")),
        None => note(ui, &format!("Checking for {label}…")),
    }
}

fn playlist_numbering(ui: &mut egui::Ui, style: &mut video::PlaylistNames) {
    use video::PlaylistNames::{Numbered, Title};
    let mut numbered = *style == Numbered;
    if ui.checkbox(&mut numbered, "Number playlist files").on_hover_text("Keep the original positions, e.g. 01 - Introduction.mp4").changed() {
        *style = if numbered { Numbered } else { Title };
    }
}

pub fn settings(ui: &mut egui::Ui, prefs: &mut Preferences) {
    use video::integrity::{Mode, Repair};
    let mut automatic = Vec::new();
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
        ui.label("Check videos");
        let combo = egui::ComboBox::from_id_salt("video_integrity").selected_text(prefs.integrity.label()).width(176.).show_ui(ui, |ui| {
            for mode in [Mode::Quick, Mode::Full, Mode::Off] {
                ui.selectable_value(&mut prefs.integrity, mode, mode.label());
            }
        });
        name_combo(&combo, "Check videos after download", prefs.integrity.label());
        ui.end_row();
        ui.label("Auto repair");
        ui.add_enabled_ui(prefs.integrity != Mode::Off, |ui| {
            let combo = egui::ComboBox::from_id_salt("video_repair").selected_text(prefs.repair.label()).width(176.).show_ui(ui, |ui| {
                for mode in [Repair::Automatic, Repair::Remux, Repair::Off] {
                    ui.selectable_value(&mut prefs.repair, mode, mode.label());
                }
            });
            name_combo(&combo, "Repair failed playback checks", prefs.repair.label());
            combo.response.on_hover_text("Keep the original and verify a separate MKV. Re-encoding may affect quality and requires extra space.");
        });
        ui.end_row();
        for (name, label, path) in [("ffmpeg", "FFmpeg", &mut prefs.ffmpeg), ("yt-dlp", "yt-dlp", &mut prefs.extractor)] {
            let title = ui.label(label);
            let mut refresh = false;
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(path).desired_width(210.).hint_text("Detect automatically")).labelled_by(title.id);
                if ui.button("Browse…").labelled_by(title.id).clicked() {
                    if let Some(file) =
                        rfd::FileDialog::new().set_title(format!("Select {label}")).add_filter("Program", &["exe"]).pick_file()
                    {
                        *path = file.display().to_string();
                    }
                }
                if ui
                    .button("Auto")
                    .labelled_by(title.id)
                    .on_hover_text(format!("Clear the chosen path and search for {label} again"))
                    .clicked()
                {
                    path.clear();
                    refresh = true;
                }
            });
            if path.trim().trim_matches('"').is_empty() {
                automatic.push((name, label, refresh));
            }
            ui.end_row();
        }
        let keys_label = ui.label("DRM content keys");
        ui.add(egui::TextEdit::multiline(&mut prefs.drm_keys).desired_rows(2).desired_width(320.)
            .hint_text("KID:KEY or KEY, one per line"))
            .labelled_by(keys_label.id)
            .on_hover_text("Content keys for DRM-protected streams. Klippo also reads %APPDATA%\\Klippo\\drm-keys.txt.");
        ui.end_row();
        let device_label = ui.label("Widevine device");
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut prefs.widevine_device).desired_width(210.)
                .hint_text("Automatic: %APPDATA%\\Klippo\\widevine\\device.wvd"))
                .labelled_by(device_label.id);
            if ui.button("Browse…").clicked() {
                if let Some(file) = rfd::FileDialog::new().set_title("Select a Widevine device").add_filter("Widevine device", &["wvd"]).pick_file() {
                    prefs.widevine_device = file.display().to_string();
                }
            }
        });
        ui.end_row();
    });
    playlist_numbering(ui, &mut prefs.playlist_names);
    for (name, label, refresh) in automatic {
        show_automatic_helper(ui, name, label, refresh);
    }
    note(ui, "FFmpeg enables previews, conversion and DRM decryption. Optional yt-dlp supports additional video pages and playlists. DRM streams also need content keys or a Widevine device that the site's license server accepts.");
    if !prefs.sites.is_empty() {
        ui.collapsing(format!("Website presets ({})", prefs.sites.len()), |ui| {
            prefs.sites.retain(|host, preset| {
                ui.horizontal_wrapped(|ui| {
                    ui.strong(host);
                    ui.label(preset.quality.label());
                    ui.label(preset.format.label());
                    ui.label(preset.languages.as_str());
                    !ui.button("Remove").clicked()
                }).inner
            });
        });
    }
    match prefs.integrity {
        Mode::Quick => note(ui, "Quick checks sample the beginning and end if FFmpeg and FFprobe are available."),
        Mode::Full => note(ui, "Full checks decode the entire video before opening. FFmpeg and FFprobe are required."),
        Mode::Off => note(ui, "Right-click a finished video to check it manually."),
    }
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
    fn auto_clears_only_the_selected_helper_override() {
        let ctx = egui::Context::default();
        let mut prefs = Preferences { ffmpeg: "custom-ffmpeg.exe".into(), extractor: "custom-yt-dlp.exe".into(), ..Default::default() };
        let frame = |prefs: &mut Preferences, events| {
            let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(488., 600.)));
            ctx.run(egui::RawInput { events, screen_rect, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::none()).show(ctx, |ui| settings(ui, prefs));
            })
        };
        frame(&mut prefs, vec![]);
        let mut buttons: Vec<_> = frame(&mut prefs, vec![])
            .shapes
            .into_iter()
            .filter_map(|shape| match shape.shape {
                egui::Shape::Text(t) if t.galley.text() == "Auto" => Some(t.pos + t.galley.size() / 2.),
                _ => None,
            })
            .collect();
        buttons.sort_by(|a, b| a.y.total_cmp(&b.y));
        assert_eq!(buttons.len(), 2);
        assert!(buttons.iter().all(|pos| pos.x < 488.));
        assert_eq!(prefs.ffmpeg, "custom-ffmpeg.exe");
        assert_eq!(prefs.extractor, "custom-yt-dlp.exe");
        let click = |pos, mut settings: Preferences| {
            for pressed in [true, false] {
                let button =
                    egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
                frame(&mut settings, vec![egui::Event::PointerMoved(pos), button]);
            }
            settings
        };
        let first = click(buttons[0], prefs.clone());
        assert!(first.ffmpeg.is_empty());
        assert_eq!(first.extractor, prefs.extractor);
        let second = click(buttons[1], prefs.clone());
        assert!(second.extractor.is_empty());
        assert_eq!(second.ffmpeg, prefs.ffmpeg);
    }

    #[test]
    fn storage_includes_temporary_tracks_without_overflow() {
        assert_eq!(budget(DownloadKind::Http, 100), (100, 0));
        assert_eq!(budget(DownloadKind::Hls, 100), (100, 300));
        assert_eq!(budget(DownloadKind::Youtube, u64::MAX), (u64::MAX, u64::MAX));
    }
}
