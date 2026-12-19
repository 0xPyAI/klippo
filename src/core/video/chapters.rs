//! Keep one transfer per selection. The full source and intermediate clips
//! live in an isolated staging directory. Only finished selections are published.
use super::{clean_text, convert, tools, Media};
use crate::core::{engine::wait_for_true, http, DownloadStopped};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::{fs, io};
use tokio::sync::{oneshot, watch};

pub const MAX_CHAPTERS: usize = 500;
type BoxError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chapter {
    pub title: String,
    pub start_ms: u64,
    pub end_ms: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub selected: bool,
}

pub fn timestamp(ms: u64) -> String {
    let secs = ms / 1000;
    if secs >= 3600 {
        format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

fn valid(c: &Chapter) -> bool {
    c.start_ms < c.end_ms && c.end_ms <= 7 * 24 * 3600 * 1000
}

pub(super) fn normalize(chapters: &mut Vec<Chapter>, duration: u64) {
    chapters.truncate(MAX_CHAPTERS);
    let mut previous_end = 0;
    chapters.retain_mut(|c| {
        c.title = clean_text(&c.title, 160);
        if c.title.is_empty()
            || !valid(c)
            || c.start_ms < previous_end
            || (duration > 0 && c.end_ms > duration.saturating_add(1).saturating_mul(1000))
        {
            return false;
        }
        previous_end = c.end_ms;
        true
    });
}

pub(super) fn from_extractor(entries: &[serde_json::Value], duration_ms: u64) -> Vec<Chapter> {
    let millis = |v: &serde_json::Value| v.as_f64().filter(|n| n.is_finite() && *n >= 0.).map(|n| (n * 1000.).round() as u64);
    entries
        .iter()
        .take(MAX_CHAPTERS)
        .enumerate()
        .filter_map(|(i, c)| {
            let start_ms = millis(&c["start_time"])?;
            let end_ms = millis(&c["end_time"]).or_else(|| millis(&entries.get(i + 1)?["start_time"])).unwrap_or(duration_ms);
            let title =
                c["title"].as_str().filter(|s| !s.trim().is_empty()).map(str::to_owned).unwrap_or_else(|| format!("Chapter {}", i + 1));
            Some(Chapter { title, start_ms, end_ms, selected: false })
        })
        .collect()
}

impl Media {
    pub fn selected_chapters(&self) -> usize {
        self.chapters.iter().filter(|c| c.selected).count()
    }

    pub fn chapter_plan(&self, ffmpeg: &str) -> Option<Plan> {
        if self.live {
            return None;
        }
        let selected: Vec<_> = self.chapters.iter().enumerate().filter(|(_, c)| c.selected).map(|(i, c)| (i + 1, c.clone())).collect();
        (!selected.is_empty()).then(|| Plan { selected, audio_only: self.audio_only, ffmpeg: ffmpeg.to_owned() })
    }

    fn selected_ranges(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.chapters.iter().filter(|c| c.selected).map(|c| (c.start_ms, c.end_ms))
    }

    pub fn same_chapter_selection(&self, other: &Self) -> bool {
        self.selected_ranges().eq(other.selected_ranges())
    }

    pub fn selected_duration(&self) -> u64 {
        self.selected_ranges().fold(0u64, |sum, (start, end)| sum.saturating_add(end.saturating_sub(start))).div_ceil(1000)
    }
}

#[derive(Debug, Clone)]
pub struct Plan {
    selected: Vec<(usize, Chapter)>,
    audio_only: bool,
    ffmpeg: String,
}

pub(crate) struct Export {
    plan: Plan,
    staging: tempfile::TempDir,
    destination: PathBuf,
}

impl Plan {
    pub(crate) fn prepare(self, destination: &Path) -> Result<Export, BoxError> {
        if self.selected.is_empty() || self.selected.len() > MAX_CHAPTERS || self.selected.iter().any(|(_, c)| !valid(c)) {
            return Err("Invalid chapter selection. Read the video's chapters again.".into());
        }
        if tools::locate(&self.ffmpeg, "ffmpeg").is_none() {
            return Err("Chapter downloads need FFmpeg. Choose FFmpeg in Settings > Downloads > Video streams.".into());
        }
        let dir = destination.parent().filter(|p| p.is_absolute()).ok_or("Choose an output folder for the chapters.")?;
        fs::create_dir_all(dir)?;
        let staging = tempfile::Builder::new().prefix(".klippo-chapters-").tempdir_in(dir)?;
        Ok(Export { plan: self, staging, destination: destination.to_owned() })
    }
}

fn name_part(raw: &str, fallback: &str) -> String {
    // A single filename can contain both the source and the chapter title.
    // Bound the two parts separately even when every character is an emoji.
    let mut text = clean_text(raw, 80);
    while text.len() > 110 {
        text.pop();
    }
    let safe = http::sanitize_filename(&text.replace(['/', '\\'], "_"));
    if safe.is_empty() {
        fallback.to_owned()
    } else {
        safe
    }
}

fn publish_folder(folder: &Path, destination: &Path, base: &str) -> io::Result<PathBuf> {
    // Dots in a title such as "Lesson 1.2" belong to the folder name.
    for n in 1..10_000 {
        let suffix = if n == 1 { String::new() } else { format!(" ({n})") };
        let path = destination.with_file_name(format!("{base} - Chapters{suffix}"));
        if path.try_exists()? {
            continue;
        }
        match fs::rename(folder, &path) {
            Ok(()) => return Ok(path),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "Choose another name for the chapter folder."))
}

impl Export {
    pub(crate) fn source(&self) -> PathBuf {
        self.staging.path().join(if self.plan.audio_only { "source.m4a" } else { "source.mp4" })
    }

    pub(crate) async fn run(
        self,
        source: &Path,
        mut cancel: watch::Receiver<bool>,
        mut started: impl FnMut(usize),
    ) -> Result<(PathBuf, u64), BoxError> {
        if source.parent() != Some(self.staging.path()) {
            return Err("The downloaded source was not in the chapter staging folder.".into());
        }
        let format = if self.plan.audio_only { convert::Format::M4a } else { convert::Format::Mp4 };
        let folder = self.staging.path().join("clips");
        fs::create_dir(&folder)?;
        let mut bytes = 0u64;
        let mut last = PathBuf::new();
        for (index, (number, c)) in self.plan.selected.iter().enumerate() {
            if *cancel.borrow() {
                return Err(Box::new(DownloadStopped));
            }
            started(index + 1);
            let title = name_part(&c.title, "Chapter");
            let output = folder.join(format!("{number:02} - {title}.{}", format.extension()));
            let request = convert::Request {
                input: source.to_owned(),
                output,
                format,
                ffmpeg: self.plan.ffmpeg.clone(),
                duration_secs: (c.end_ms - c.start_ms).div_ceil(1000),
            };
            let progress = convert::Progress::default();
            let (stop, rx) = oneshot::channel();
            let work = request.run_section(&progress, rx, Some((c.start_ms, c.end_ms)));
            tokio::pin!(work);
            last = tokio::select! {
                biased;
                _ = wait_for_true(&mut cancel) => {
                    let _ = stop.send(());
                    let _ = work.await;
                    return Err(Box::new(DownloadStopped));
                }
                result = &mut work => result.map_err(|e| format!("Could not save chapter {number}. {e}"))?,
            };
            bytes = bytes.checked_add(fs::metadata(&last)?.len()).ok_or("The chapter files are too large.")?;
        }
        if *cancel.borrow() {
            return Err(Box::new(DownloadStopped));
        }
        let stem = self.destination.file_stem().unwrap_or_default().to_string_lossy();
        let base = name_part(&stem, "Video");
        let path = if self.plan.selected.len() == 1 {
            let file = last.file_name().ok_or("Missing chapter filename.")?.to_string_lossy();
            let wanted = self.destination.with_file_name(format!("{base} - {file}"));
            let staged = tempfile::TempPath::try_from_path(last)?;
            crate::core::parts::publish_new(staged, &wanted)?
        } else {
            publish_folder(&folder, &self.destination, &base)?
        };
        Ok((path, bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chapter_boundaries_and_selections_are_bounded_and_survive_history() {
        let entry = |start_ms, end_ms| Chapter { title: " Title ".into(), start_ms, end_ms, selected: false };
        let mut media = Media {
            duration: 10,
            chapters: vec![
                entry(0, 1200),
                entry(100, 3000),
                entry(1500, 1500),
                entry(5000, 4900),
                entry(1500, 2000),
                entry(2000, u64::MAX),
                entry(2000, 10000),
            ],
            ..Default::default()
        };
        media.normalize();
        assert_eq!(media.chapters.len(), 3);
        assert_eq!(media.chapters[0].title, "Title");
        assert!(media.chapter_plan("").is_none());
        let full = media.clone();
        media.chapters[1].selected = true;
        let first = media.clone();
        assert!(!super::super::matches("https://example.org/v", &media, "https://example.org/v", &full));
        media.chapters[2].selected = true;
        assert!(!media.same_chapter_selection(&first));
        let saved: Media = serde_json::from_slice(&serde_json::to_vec(&media).unwrap()).unwrap();
        assert!(media.same_chapter_selection(&saved));
        assert_eq!(saved.selected_chapters(), 2);
        assert_eq!(saved.selected_duration(), 9);
        media.live = true;
        media.normalize();
        assert!(media.chapters.is_empty() && media.chapter_plan("").is_none());
        assert_eq!(timestamp(3_723_456), "1:02:03");
        assert_eq!(timestamp(5_000), "0:05");
    }

    #[test]
    fn chapter_names_and_dotted_folders_keep_user_files_in_place() {
        assert_eq!(name_part("..", "Chapter"), "Chapter");
        assert!(!name_part("../../a:b\\c\u{202e}", "Chapter").contains(['/', '\\', ':', '\u{202e}']));
        assert!(name_part(&"🌿".repeat(400), "Chapter").len() <= 110);
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("parts");
        fs::create_dir(&staged).unwrap();
        fs::write(dir.path().join("Lesson 1.2 - Chapters"), b"already taken").unwrap();
        let path = publish_folder(&staged, &dir.path().join("Lesson 1.2.mp4"), "Lesson 1.2").unwrap();
        assert_eq!(path, dir.path().join("Lesson 1.2 - Chapters (2)"));
    }
}
