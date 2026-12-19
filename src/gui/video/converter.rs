//! One local conversion at a time. Cancellation waits for FFmpeg to exit
//! before the worker releases its temporary output.
use eframe::egui::{self, Context, RichText};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::Ordering, mpsc, Arc},
    thread,
    time::Duration,
};
use tokio::sync::oneshot;

use crate::core::{
    http,
    video::convert::{Format, Progress, Request, CANCELLED},
};
use crate::gui::{
    state::{format_duration, KlippoApp},
    system, theme,
    views::{
        dialog_ui::{button, name_combo, note, primary_button, right_buttons},
        dialog_window,
    },
};

struct Running {
    stop: Option<oneshot::Sender<()>>,
    progress: Arc<Progress>,
    rx: mpsc::Receiver<Result<PathBuf, String>>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Running {
    fn start(ctx: &Context, request: Request) -> Result<Self, String> {
        let (tx, rx) = mpsc::channel();
        let (stop, cancel) = oneshot::channel();
        let progress = Arc::new(Progress::default());
        let shared = progress.clone();
        let ctx = ctx.clone();
        let thread = thread::Builder::new()
            .name("klippo-convert".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| e.to_string())
                    .and_then(|rt| rt.block_on(request.run(&shared, cancel)));
                let _ = tx.send(result);
                ctx.request_repaint_of(egui::ViewportId::ROOT);
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { stop: Some(stop), progress, rx, thread: Some(thread) })
    }
    fn cancel(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
    fn poll(&self) -> Option<Result<PathBuf, String>> {
        match self.rx.try_recv() {
            Ok(done) => Some(done),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(_) => Some(Err("The conversion stopped unexpectedly.".into())),
        }
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        self.cancel();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub struct Converter {
    id: u64,
    input: PathBuf,
    format: Format,
    name: String,
    folder: PathBuf,
    audio_only: bool,
    duration: u64,
    running: Option<Running>,
    error: Option<String>,
    saved: Option<PathBuf>,
}

fn output_path(folder: &Path, name: &str, format: Format) -> Result<PathBuf, String> {
    let name = name.trim();
    if name.is_empty() || name != http::sanitize_filename(name) || name.contains(['\\', '/']) || name.encode_utf16().count() > 200 {
        return Err("Enter a valid file name without a folder or extension.".into());
    }
    Ok(folder.join(format!("{name}.{}", format.extension())))
}

impl KlippoApp {
    pub fn converting(&self) -> bool {
        self.converter.as_ref().is_some_and(|c| c.running.is_some())
    }
    pub fn converting_item(&self, id: u64) -> bool {
        self.converter.as_ref().is_some_and(|c| c.id == id && c.running.is_some())
    }
    pub fn convert_media(&mut self, id: u64) {
        if self.converting() {
            self.set_status("Finish or cancel the current conversion first.");
            return;
        }
        let Some(item) = self.item(id).filter(|i| i.can_convert()) else {
            return;
        };
        let input = item.save_path.clone();
        let audio_only = !item.is_video();
        let ext = input.extension().and_then(|s| s.to_str()).unwrap_or_default();
        let format = if ext.eq_ignore_ascii_case("mp3") {
            Format::Wav
        } else if audio_only || ext.eq_ignore_ascii_case("mp4") {
            Format::Mp3
        } else {
            Format::Mp4
        };
        let stem = input.file_stem().and_then(|s| s.to_str()).unwrap_or("Media").chars().take(88).collect::<String>();
        let folder = input.parent().unwrap_or(Path::new("")).to_path_buf();
        self.converter = Some(Converter {
            id,
            input,
            format,
            name: format!("{stem} - converted"),
            folder,
            audio_only,
            duration: item.media.duration,
            running: None,
            error: None,
            saved: None,
        });
    }
}

impl Converter {
    fn start(&mut self, app: &KlippoApp, ctx: &Context) -> Result<(), String> {
        if !app.item(self.id).is_some_and(|i| i.can_convert() && i.save_path == self.input) {
            return Err("This source is no longer available. Close the window and select a completed download.".into());
        }
        let output = output_path(&self.folder, &self.name, self.format)?;
        if app.downloads.iter().any(|d| d.save_path == output) {
            return Err("This name belongs to another download. Choose a different name.".into());
        }
        let request = Request {
            input: self.input.clone(),
            output,
            format: self.format,
            ffmpeg: app.settings.video.ffmpeg.clone(),
            duration_secs: self.duration,
        };
        self.running = Some(Running::start(ctx, request)?);
        self.error = None;
        Ok(())
    }

    fn edit(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Convert to");
            let format = egui::ComboBox::from_id_salt("convert_format").width(212.).selected_text(self.format.label()).show_ui(ui, |ui| {
                for f in Format::ALL {
                    if !self.audio_only || f.audio_only() {
                        ui.selectable_value(&mut self.format, f, f.label());
                    }
                }
            });
            name_combo(&format, "Output format", self.format.label());
        });
        ui.horizontal(|ui| {
            let label = ui.label("File name");
            ui.add(egui::TextEdit::singleline(&mut self.name).margin(theme::EDIT_MARGIN).desired_width(314.)).labelled_by(label.id);
            ui.label(format!(".{}", self.format.extension()));
        });
        ui.horizontal(|ui| {
            if button(ui, true, "Folder…").clicked() {
                if let Some(path) = rfd::FileDialog::new().set_directory(&self.folder).pick_folder() {
                    self.folder = path;
                }
            }
            let text = self.folder.to_string_lossy();
            ui.add(egui::Label::new(text.as_ref()).truncate()).on_hover_text(text.as_ref());
        });
        note(ui, "Creates a new file in the chosen folder. Your original stays unchanged.");
    }
}

pub fn render(app: &mut KlippoApp, ctx: &Context) {
    let Some(mut state) = app.converter.take() else {
        return;
    };
    if let Some(done) = state.running.as_ref().and_then(Running::poll) {
        state.running = None;
        match done {
            Ok(path) => {
                state.saved = Some(path);
                app.set_status("Conversion complete.");
            }
            Err(e) => state.error = Some(e),
        }
    }
    let mut open = true;
    let mut close = false;
    let mut start = false;
    let mut cancel = false;
    let look = theme::current(ctx);
    let dialog =
        dialog_window("Convert media", ctx, 490.).id(egui::Id::new("convert_media")).open(&mut open).bring_to_front(true).minimizable(true);
    dialog.show(ctx, |ui| {
        ui.set_width(490.);
        ui.spacing_mut().item_spacing.y = 10.;
        let title = if state.saved.is_some() {
            "Conversion complete"
        } else if state.running.is_some() {
            "Converting media"
        } else {
            "Convert media"
        };
        ui.label(RichText::new(title).font(theme::semibold(18.)));
        let file = state.input.file_name().unwrap_or_default().to_string_lossy();
        ui.add(egui::Label::new(RichText::new(file.as_ref()).font(theme::semibold(14.))).truncate())
            .on_hover_text(state.input.to_string_lossy().as_ref());
        ui.separator();
        if let Some(path) = &state.saved {
            ui.colored_label(look.success, "Saved a new file");
            ui.label(path.display().to_string());
            ui.horizontal(|ui| {
                if primary_button(ui, true, "Show in folder").clicked() {
                    system::reveal_in_folder(path);
                }
                right_buttons(ui, |ui| close = button(ui, true, "Done").clicked());
            });
        } else if let Some(job) = &state.running {
            ctx.request_repaint_after(Duration::from_millis(250));
            let duration = job.progress.duration_us.load(Ordering::Relaxed);
            let position = job.progress.converted_us.load(Ordering::Relaxed);
            ui.label(state.format.label());
            if duration > 0 {
                let frac = (position as f32 / duration as f32).min(0.99);
                ui.add(egui::ProgressBar::new(frac).show_percentage().animate(true));
            } else {
                ui.spinner();
            }
            let text = if job.stop.is_none() {
                "Stopping FFmpeg…".into()
            } else if position == 0 {
                "Preparing the media…".into()
            } else {
                format!("{} converted", format_duration(position / 1_000_000))
            };
            note(ui, &text);
            cancel = button(ui, job.stop.is_some(), "Cancel conversion").clicked();
        } else {
            state.edit(ui);
            if let Some(error) = &state.error {
                ui.colored_label(if error == CANCELLED { look.text_secondary } else { look.danger }, error);
            }
            ui.separator();
            ui.horizontal(|ui| {
                right_buttons(ui, |ui| {
                    start = primary_button(ui, !state.name.trim().is_empty(), "Convert").clicked();
                    close = button(ui, true, "Close").clicked();
                })
            });
        }
        close |= ui.input(|i| i.key_pressed(egui::Key::Escape));
    });
    if cancel || close || !open {
        if let Some(job) = &mut state.running {
            job.cancel();
        } else {
            return;
        }
    } else if start {
        if let Err(e) = state.start(app, ctx) {
            state.error = Some(e);
        }
    }
    app.converter = Some(state);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conversion_targets_stay_inside_the_chosen_folder() {
        let folder = Path::new("Videos");
        for unsafe_name in ["", "..", "../clip", "path\\clip", "x:y", "CON", "movie?", "bad."] {
            assert!(output_path(folder, unsafe_name, Format::Mp4).is_err(), "{unsafe_name}");
        }
        for format in Format::ALL {
            let out = output_path(folder, "Clip - converted", format).unwrap();
            assert_eq!(out.parent(), Some(folder));
            assert_eq!(out.extension().unwrap(), format.extension());
        }
    }
}
