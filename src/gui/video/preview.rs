//! Short in-app previews decode a bounded sequence of frames. No external
//! player or shell ever opens partial or unverified content.
use super::{covers::Local, job::Job};
use crate::core::video::ffmpeg::{Frames, FPS};
use crate::gui::{
    state::KlippoApp,
    theme,
    views::{
        dialog_ui::{button, note, primary_button, right_buttons},
        dialog_window,
    },
};
use eframe::egui::{self, Context, RichText};
use std::time::{Duration, Instant};

pub struct Preview {
    id: u64,
    job: Option<Job<Frames>>,
    frames: Option<Frames>,
    texture: Option<egui::TextureHandle>,
    error: Option<String>,
    playing: bool,
    current: usize,
    uploaded: Option<usize>,
    tick: Instant,
}

impl KlippoApp {
    pub fn preview_video(&mut self, id: u64, ctx: &Context) {
        let Some(item) = self.item(id).filter(|i| i.can_preview()) else {
            return;
        };
        let local = Local::new(item);
        let ffmpeg = self.settings.video.ffmpeg.clone();
        self.preview = Some(Preview {
            id,
            job: Some(Job::start(ctx, "preview", move |_| async move { local.read(&ffmpeg, true).await })),
            frames: None,
            texture: None,
            error: None,
            playing: true,
            current: 0,
            uploaded: None,
            tick: Instant::now(),
        });
    }
}

impl Preview {
    fn poll(&mut self, ctx: &Context) {
        if let Some(done) = self.job.as_ref().and_then(Job::poll) {
            self.job = None;
            match done {
                Ok(frames) => {
                    self.frames = Some(frames);
                    self.tick = Instant::now();
                }
                Err(error) => self.error = Some(error),
            }
        }
        let Some(frames) = &self.frames else {
            return;
        };
        let interval = Duration::from_millis(1000 / FPS as u64);
        if self.playing && frames.count() > 1 {
            let elapsed = self.tick.elapsed();
            if elapsed >= interval {
                let steps = elapsed.as_millis() / interval.as_millis();
                self.current = (self.current + steps as usize) % frames.count();
                self.tick = Instant::now();
            }
            ctx.request_repaint_after(interval.saturating_sub(self.tick.elapsed()));
        }
        if self.uploaded != Some(self.current) {
            let Some(rgb) = frames.frame(self.current) else {
                return;
            };
            let image = egui::ColorImage::from_rgb(frames.size, rgb);
            if let Some(texture) = &mut self.texture {
                texture.set(image, egui::TextureOptions::LINEAR);
            } else {
                self.texture = Some(ctx.load_texture("video-preview", image, egui::TextureOptions::LINEAR));
            }
            self.uploaded = Some(self.current);
        }
    }
}

pub fn render(app: &mut KlippoApp, ctx: &Context) {
    let Some(mut player) = app.preview.take() else {
        return;
    };
    let id = player.id;
    let Some(item) = app.item(id).filter(|i| i.can_preview()) else {
        return;
    };
    let complete = item.can_convert();
    player.poll(ctx);
    let mut open = true;
    let mut close = false;
    let mut reload = false;
    let mut convert = false;
    let look = theme::current(ctx);
    let dialog = dialog_window("Video preview", ctx, 510.).id(egui::Id::new("preview_video")).open(&mut open).bring_to_front(true);
    dialog.show(ctx, |ui| {
        ui.set_width(510.);
        ui.spacing_mut().item_spacing.y = 8.;
        ui.add(egui::Label::new(RichText::new(&item.filename).font(theme::semibold(16.))).truncate()).on_hover_text(&item.filename);
        if let (Some(texture), Some(frames)) = (&player.texture, &player.frames) {
            ui.add(egui::Image::new(texture).fit_to_exact_size(egui::vec2(510., 287.)).rounding(8.));
            let count = frames.count();
            ui.horizontal(|ui| {
                if button(ui, count > 1, if player.playing { "Pause" } else { "Play" }).clicked() {
                    player.playing = !player.playing;
                    player.tick = Instant::now();
                }
                ui.spacing_mut().slider_width = 292.;
                let seek = ui.add(egui::Slider::new(&mut player.current, 0..=count.saturating_sub(1)).show_value(false));
                if seek.changed() {
                    player.playing = false;
                    ctx.request_repaint();
                }
                note(ui, &format!("{:.1} / {:.1} s", player.current as f32 / FPS as f32, count as f32 / FPS as f32));
            });
            note(ui, "Silent preview of the first available frames.");
        } else if let Some(error) = &player.error {
            ui.colored_label(look.warning, error);
        } else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Reading the first video frames…");
            });
        }
        ui.separator();
        ui.horizontal(|ui| {
            if !complete || player.error.is_some() {
                reload = button(ui, player.job.is_none(), "Reload preview").clicked();
            }
            if complete {
                convert = button(ui, true, "Convert…").clicked();
            }
            right_buttons(ui, |ui| close = primary_button(ui, true, "Close").clicked());
        });
        close |= ui.input(|i| i.key_pressed(egui::Key::Escape));
    });
    if reload {
        app.preview_video(id, ctx);
    } else if convert {
        app.convert_media(id);
    } else if open && !close {
        app.preview = Some(player);
    }
}
