//! Compare completed, non-private videos on disk, including mirrors whose
//! addresses and metadata have nothing in common.
use std::collections::{BTreeMap, HashSet};
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::SystemTime;

use eframe::egui::{self, Context};
use sha2::{Digest, Sha256};

use super::job::Job;
use crate::gui::{
    state::{format_bytes, DownloadStatus, KlippoApp},
    system,
    views::{dialog_ui::note, dialog_window},
};

#[derive(Debug)]
struct File {
    id: u64,
    path: PathBuf,
    stamp: (u64, SystemTime),
}

impl File {
    fn unchanged(&self) -> bool {
        std::fs::metadata(&self.path).is_ok_and(|m| m.len() == self.stamp.0 && m.modified().ok() == Some(self.stamp.1))
    }

    async fn digest(&self, buffer: &mut [u8]) -> io::Result<[u8; 32]> {
        let mut file = std::fs::File::open(&self.path)?;
        let mut hasher = Sha256::new();
        loop {
            // This runs on a dedicated thread. Yield for cancellation between reads.
            tokio::task::yield_now().await;
            let count = file.read(buffer)?;
            if count == 0 {
                break;
            }
            hasher.update(&buffer[..count]);
        }
        if !self.unchanged() {
            return Err(io::Error::other("File changed"));
        }
        Ok(hasher.finalize().into())
    }
}

#[derive(Default)]
struct Results {
    groups: Vec<Vec<File>>,
    skipped: usize,
}

async fn scan(items: Vec<(u64, PathBuf)>, progress: Arc<AtomicUsize>) -> Result<Results, String> {
    let mut result = Results::default();
    let mut seen = HashSet::new();
    let mut sizes = BTreeMap::<u64, Vec<File>>::new();
    for (id, path) in items {
        tokio::task::yield_now().await;
        let mut inspect = || {
            if !path.is_absolute() {
                return None;
            }
            #[cfg(windows)]
            if !matches!(path.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
            {
                return None;
            }
            let data = path.symlink_metadata().ok()?;
            if !data.is_file() || data.len() == 0 || !seen.insert(path.canonicalize().ok()?) {
                return None;
            }
            Some((data.len(), data.modified().ok()?))
        };
        if let Some(stamp) = inspect() {
            sizes.entry(stamp.0).or_default().push(File { id, path, stamp });
        } else {
            result.skipped += 1;
            progress.fetch_add(1, Ordering::Relaxed);
        }
    }
    let mut buffer = vec![0; 1024 * 1024];
    for files in sizes.into_values() {
        if files.len() < 2 {
            progress.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let mut hashes = BTreeMap::<[u8; 32], Vec<File>>::new();
        for file in files {
            match file.digest(&mut buffer).await {
                Ok(hash) => hashes.entry(hash).or_default().push(file),
                Err(_) => result.skipped += 1,
            }
            progress.fetch_add(1, Ordering::Relaxed);
        }
        result.groups.extend(hashes.into_values().filter(|group| group.len() > 1));
    }
    result.groups.reverse();
    Ok(result)
}

pub struct Review {
    task: Option<Job<Results>>,
    total: usize,
    outcome: Option<Result<Results, String>>,
}

impl KlippoApp {
    pub(crate) fn find_duplicate_videos(&mut self, ctx: &Context) {
        let files = self
            .downloads
            .iter()
            .filter(|item| !item.private && item.status == DownloadStatus::Completed && item.checkable_video())
            .map(|item| (item.id, item.save_path.clone()))
            .collect::<Vec<_>>();
        let total = files.len();
        let task = Some(Job::start(ctx, "duplicates", move |progress| scan(files, progress)));
        self.duplicates = Some(Review { task, total, outcome: None });
    }
}

pub(crate) fn render(app: &mut KlippoApp, ctx: &Context) {
    let Some(mut review) = app.duplicates.take() else { return };
    if let Some(outcome) = review.task.as_ref().and_then(Job::poll) {
        review.task = None;
        review.outcome = Some(outcome);
    }
    let mut open = true;
    let mut again = false;
    let mut close = false;
    dialog_window("Find duplicate videos", ctx, 558.).open(&mut open).show(ctx, |ui| {
        ui.set_width(558.);
        note(ui, "Compares the size and SHA-256 of finished local videos. Private downloads are excluded. Your files stay in place.");
        if let Some(task) = &review.task {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("Checked {} of {} files", task.done(), review.total));
            });
        }
        match &review.outcome {
            Some(Err(error)) => {
                ui.colored_label(crate::gui::theme::current(ui.ctx()).warning, error);
            }
            Some(Ok(result)) => {
                let count = result.groups.len();
                ui.strong(if count == 0 { "No identical videos found".into() } else { format!("Groups of identical files · {count}") });
                if result.skipped != 0 {
                    note(ui, &format!("Skipped {} unavailable, empty, changed or repeated paths.", result.skipped));
                }
                egui::ScrollArea::vertical().max_height(320.).show(ui, |ui| {
                    for group in &result.groups {
                        ui.separator();
                        ui.strong(format!("{} copies · {} each", group.len(), format_bytes(group[0].stamp.0)));
                        for file in group {
                            ui.push_id(file.id, |ui| {
                                ui.horizontal(|ui| {
                                    if ui.small_button("Show in folder").clicked() {
                                        if file.unchanged() {
                                            system::reveal_in_folder(&file.path);
                                        } else {
                                            app.set_status("That file changed. Scan again.");
                                        }
                                    }
                                    let name = file.path.display().to_string();
                                    ui.add(egui::Label::new(&name).truncate()).on_hover_text(name);
                                });
                            });
                        }
                    }
                });
            }
            None => {}
        }
        ui.horizontal(|ui| {
            if review.task.is_none() && ui.button("Scan again").clicked() {
                again = true;
            }
            if ui.button(if review.task.is_some() { "Cancel scan" } else { "Close" }).clicked() {
                close = true;
            }
        });
    });
    if again {
        app.find_duplicate_videos(ctx);
    } else if open && !close {
        app.duplicates = Some(review);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn compares_bytes_across_names_ignoring_equal_sizes_and_repeated_paths() {
        let temp = tempfile::tempdir().unwrap();
        let mut items = Vec::new();
        for (i, data) in [b"abcd", b"dcba", b"abcd"].into_iter().enumerate() {
            let file = temp.path().join(format!("{i}.mp4"));
            std::fs::write(&file, data).unwrap();
            items.push((i as u64, file));
        }
        items.push((5, items[0].1.clone()));
        items.push((6, temp.path().join("gone.mp4")));
        let progress = Arc::new(AtomicUsize::default());
        let result = scan(items, progress.clone()).await.unwrap();
        assert_eq!(progress.load(Ordering::Relaxed), 5);
        assert_eq!(result.skipped, 2);
        assert_eq!(result.groups.len(), 1);
        assert_eq!(result.groups[0].iter().map(|f| f.id).collect::<Vec<_>>(), [0, 2]);
    }
}
