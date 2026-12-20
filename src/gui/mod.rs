pub mod theme;
pub mod icons;
pub mod state;
pub mod manager;
pub mod clipboard;
pub mod queues;
pub mod schedule;
mod statistics;
pub mod ipc;
mod browser;
mod backup;
pub mod system;
#[cfg(windows)]
pub mod tray;
#[cfg(windows)]
pub mod dnd;
pub mod power;
pub mod privacy;
mod safety;
pub mod refresh;
mod recovery;
pub mod streams;
pub mod torrents;
pub mod speed_rules;
pub mod sync;
pub mod update;
pub mod video;
pub mod views;

use std::time::Duration;
use eframe::egui::{self, Key, RichText};
use ipc::{IpcMessage, IpcServer};
use state::KlippoApp;
use views::menu_bar::render_menu_bar;
use views::toolbar::render_toolbar;
use views::category_sidebar::render_category_sidebar;
use views::downloads_table::render_downloads_table;
use views::status_bar::render_status_bar;
use views::add_url_modal::render_add_url_modal;
use views::progress_modal::render_progress_windows;
use views::complete_modal::render_complete_modal;
use views::options_modal::render_options_modal;
use views::scheduler_modal::render_scheduler_modal;
use views::speed_limiter_modal::render_speed_limiter_modal;
use views::file_properties_modal::render_file_properties_modal;
use views::batch_download_modal::render_batch_download_modal;
use views::about_modal::render_about_modal;
use views::dialogs::{
    render_delete_confirm, render_exit_confirm, render_export_dialog, render_grabber_dialog, render_limit_dialog,
    render_login_prompt,
};

impl eframe::App for KlippoApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.frame_count == 0 {
            // A timed repaint does not wake an idle window that is in the
            // background, so a heartbeat keeps the queue and scheduler ticking.
            let heartbeat = ctx.clone();
            let _ = std::thread::Builder::new().name("klippo-heartbeat".to_string()).spawn(move || loop {
                std::thread::sleep(Duration::from_secs(1));
                heartbeat.request_repaint();
            });
            self.bridge.set_repaint_context(ctx);
            if let Some(ref ipc) = self.ipc {
                ipc.set_repaint_context(ctx);
            }
            // Accept links dragged from a browser onto the window.
            #[cfg(windows)]
            if let Some(hwnd) = self.hwnd {
                dnd::install(hwnd);
            }
            if self.start_minimized {
                if self.has_tray() && self.settings.close_to_tray {
                    self.hide_to_tray(ctx);
                } else {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
            }
        }
        if self.frame_count == 0 {
            self.start_queues_on_startup();
            self.open_requested_dialog();
        }
        self.frame_count += 1;
        if (ctx.zoom_factor() - self.settings.font_scale).abs() > 0.001 {
            ctx.set_zoom_factor(self.settings.font_scale);
        }
        self.sync_tray(ctx);
        self.sync_theme(ctx);
        self.last_minimized = ctx.input(|i| i.viewport().minimized) == Some(true);
        // Restored from outside (Alt+Tab, a tool): give back the taskbar button.
        let settled = self.tray_since.is_some_and(|t| t.elapsed() > Duration::from_secs(1));
        if self.in_tray && settled && ctx.input(|i| i.viewport().minimized) == Some(false) {
            if let Some(hwnd) = self.hwnd {
                system::restore_from_tray(hwnd);
            }
            self.in_tray = false;
        }
        if self.in_tray {
            if let Some(hwnd) = self.hwnd {
                system::keep_in_tray(hwnd);
            }
        }

        // Poll background events
        self.process_background_events();
        self.statistics.sample(std::time::Instant::now(), &self.downloads);
        self.check_results();
        self.process_clipboard_events();
        self.process_dropped_urls();
        self.process_ipc_messages(ctx);
        self.next_pending_add();
        self.tick_add_probe();
        self.tick_add_tracks();
        self.tick_add_torrent();
        self.recovery_tick(ctx);
        self.queue_tick();
        self.scheduler_tick();
        self.limits_tick();
        self.speed_rules_tick();
        self.power_tick();
        self.update_check_tick(ctx);
        self.video_tools_tick(ctx);
        self.check_quit_when_done();
        self.flush_if_dirty();

        self.handle_tray(ctx);
        self.handle_close_request(ctx);
        self.retain_visible_selection();
        self.handle_shortcuts(ctx);

        let title = match self.downloads.iter().filter(|d| d.status.is_active()).count() {
            0 => "Klippo - Download Manager".to_string(),
            n => format!("Klippo - {} active download{}", n, if n == 1 { "" } else { "s" }),
        };
        let title_id = egui::Id::new("klippo_window_title");
        if ctx.data(|d| d.get_temp::<String>(title_id)).as_deref() != Some(title.as_str()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            ctx.data_mut(|d| d.insert_temp(title_id, title));
        }

        let look = theme::current(ctx);

        // Keep a usable central column when the window is small or the user zooms in.
        let compact = ctx.screen_rect().width() < 730.0;
        if !compact {
            self.sidebar_overlay = false;
        }
        if self.show_sidebar && !compact {
            let max_width = (ctx.screen_rect().width() - 380.0).clamp(194.0, 340.0);
            egui::SidePanel::left("library_sidebar")
                .resizable(true)
                .default_width(222.0)
                .width_range(194.0..=max_width)
                .frame(egui::Frame::none().fill(look.sidebar_bg).inner_margin(egui::Margin::symmetric(12., 0.)))
                .show_separator_line(true)
                .show(ctx, |ui| render_category_sidebar(self, ui));
        }

        let overlay_was_open = self.sidebar_overlay;
        let menu = egui::TopBottomPanel::top("menu_panel")
            .frame(egui::Frame::none().fill(look.list_bg).inner_margin(egui::Margin::symmetric(12., 6.)))
            .show_separator_line(true)
            .show(ctx, |ui| {
                ui.spacing_mut().interact_size.y = 30.;
                render_menu_bar(self, ui, compact);
            });
        if self.settings.show_status_bar {
            egui::TopBottomPanel::bottom("bottom_panel")
                .frame(egui::Frame::none().fill(look.page_bg).inner_margin(egui::Margin::symmetric(16., 5.)))
                .show(ctx, |ui| render_status_bar(self, ui));
        }

        let inset = if ctx.available_rect().width() < 620. { 12. } else { 24. };
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(look.list_bg).inner_margin(egui::Margin::symmetric(inset, 0.)))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                render_toolbar(self, ui);
                self.browser.show(ui);
                render_downloads_table(self, ui);
            });

        if self.sidebar_overlay {
            let top = menu.response.rect.bottom();
            let overlay = egui::Area::new(egui::Id::new("library_overlay"))
                .order(egui::Order::Foreground)
                .movable(false)
                .fixed_pos(egui::pos2(0., top))
                .show(ctx, |ui| {
                    egui::Frame::popup(ui.style())
                        .fill(look.sidebar_bg)
                        .inner_margin(egui::Margin::symmetric(12., 0.))
                        .show(ui, |ui| {
                            ui.set_width(200.);
                            ui.set_height((ctx.screen_rect().height() - top - 2.).max(1.));
                            render_category_sidebar(self, ui);
                        });
                });
            if (overlay_was_open && overlay.response.clicked_elsewhere()) || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.sidebar_overlay = false;
            }
        }

        // Without the status bar, short messages show for a moment at the bottom.
        if !self.settings.show_status_bar {
            if let Some((ref msg, at)) = self.status_message {
                if at.elapsed() < Duration::from_secs(6) {
                    egui::Area::new(egui::Id::new("status_toast"))
                        .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-14.0, -12.0))
                        .order(egui::Order::Foreground)
                        .interactable(false)
                        .show(ctx, |ui| {
                            egui::Frame::popup(ui.style()).show(ui, |ui| {
                                ui.label(RichText::new(msg).size(12.0));
                            });
                        });
                }
            }
        }

        // Modals & Floating Windows
        render_add_url_modal(self, ctx);
        render_progress_windows(self, ctx);
        render_complete_modal(self, ctx);
        video::preview::render(self, ctx);
        video::converter::render(self, ctx);
        render_options_modal(self, ctx);
        update::helpers::render(self, ctx);
        render_scheduler_modal(self, ctx);
        schedule::render(self, ctx);
        statistics::render(self, ctx);
        video::duplicates::render(self, ctx);
        backup::render(self, ctx);
        render_speed_limiter_modal(self, ctx);
        render_file_properties_modal(self, ctx);
        render_batch_download_modal(self, ctx);
        render_about_modal(self, ctx);
        views::refresh_modal::render_refresh_modal(self, ctx);
        views::find_modal::render_find_dialog(self, ctx);
        views::find_modal::render_columns_dialog(self, ctx);
        render_grabber_dialog(self, ctx);
        views::site_grabber_modal::render_site_grabber(self, ctx);
        views::category_dialog::render_new_category_dialog(self, ctx);
        render_delete_confirm(self, ctx);
        render_exit_confirm(self, ctx);
        render_export_dialog(self, ctx);
        render_login_prompt(self, ctx);
        render_limit_dialog(self, ctx);

        if self.pending_exit {
            self.pending_exit = false;
            self.exit_requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            ctx.request_repaint();
        }

        // Background events wake the GUI; this only drives timers and animations.
        let any_active = self.helpers.busy() || self.downloads.iter().any(|d| d.status.is_active() && !d.recovery.offline());
        ctx.request_repaint_after(if any_active {
            Duration::from_millis(250)
        } else {
            Duration::from_millis(1000)
        });
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.cancel_update_exit_if_busy();
        self.shutdown_background();
        self.hand_off_update();
    }
}

impl KlippoApp {
    /// KLIPPO_SHOW=<dialog>[:n] opens one window at start (for screenshots and checks):
    /// options:<tab 0-8>, scheduler, speed, add, dfi, batch, find, about, columns, progress, complete, properties,
    /// sitegrabber[:<start page>], newcategory, streams (Options > Downloads > Video streams), torrent (... > BitTorrent).
    fn open_requested_dialog(&mut self) {
        use views::options_modal::OptionsTab;
        let Ok(what) = std::env::var("KLIPPO_SHOW") else { return };
        let (name, arg) = what.split_once(':').unwrap_or((what.as_str(), ""));
        let first = self.downloads.first().map(|d| d.id);
        match name {
            "refresh" => {
                if let Some(id) = first {
                    self.open_refresh_dialog(id);
                }
            }
            "options" => {
                self.open_options();
                let tabs = [
                    OptionsTab::General,
                    OptionsTab::FileTypes,
                    OptionsTab::SaveTo,
                    OptionsTab::Downloads,
                    OptionsTab::Connection,
                    OptionsTab::ProxySocks,
                    OptionsTab::SiteLogins,
                    OptionsTab::DialUpVpn,
                    OptionsTab::Sounds,
                ];
                self.options_active_tab = tabs[arg.parse::<usize>().unwrap_or(0).min(8)];
            }
            "streams" => {
                self.open_options();
                self.options_active_tab = OptionsTab::Downloads;
                self.options_sub = Some(views::options_modal::OptionsSub::Streams);
            }
            "torrent" => {
                self.open_options();
                self.options_active_tab = OptionsTab::Downloads;
                self.options_sub = Some(views::options_modal::OptionsSub::Torrent);
            }
            "panels" => {
                // Options > General > "Customize download panels in browsers" (panels:1 = selected links).
                self.open_options();
                self.options_sub = Some(views::options_modal::OptionsSub::Panels(Box::new(views::options_modal::PanelEdit {
                    tab: if arg == "1" { 1 } else { 0 },
                    value: self.settings.panel.clone(),
                    site: None,
                    inner: None,
                })));
            }
            "scheduler" => self.show_scheduler_dialog = true,
            "speed" => self.show_speed_limiter_dialog = true,
            "add" => self.open_add_url_dialog(),
            "dfi" => {
                self.open_add_url_dialog();
                self.add.url = if arg.is_empty() { "https://www.w3.org/WAI/ER/tests/xhtml/testfiles/resources/pdf/dummy.pdf".to_string() } else { arg.to_string() };
                self.on_add_url_changed();
                self.add.step = state::AddStep::Info;
            }
            "batch" => self.batch.open = true,
            "find" => self.focus_search = true,
            "columns" => self.show_columns_dialog = true,
            "about" => self.show_about_dialog = true,
            "progress" => {
                if let Some(id) = first {
                    self.show_progress_window(id);
                }
            }
            "complete" => self.show_complete_dialog = first,
            "properties" => self.show_file_properties_dialog = first,
            "sitegrabber" => {
                self.site_grabber.start = arg.to_string();
                self.open_site_grabber();
            }
            "newcategory" => self.open_new_category(views::category_dialog::CategoryFrom::Tree),
            _ => {}
        }
    }

    fn has_tray(&self) -> bool {
        #[cfg(windows)]
        return self.tray.is_some();
        #[cfg(not(windows))]
        return false;
    }

    /// Creates or removes the tray icon when View > Tray icon changes.
    fn sync_tray(&mut self, ctx: &egui::Context) {
        #[cfg(windows)]
        {
            if self.settings.show_tray_icon && self.tray.is_none() {
                self.tray = tray::Tray::new(ctx);
            } else if !self.settings.show_tray_icon && self.tray.is_some() {
                if self.in_tray {
                    self.show_main_window(ctx);
                }
                self.tray = None;
            }
        }
        #[cfg(not(windows))]
        let _ = ctx;
    }

    /// Restores the main window (also from the notification area) and focuses it.
    pub fn show_main_window(&mut self, ctx: &egui::Context) {
        if self.in_tray {
            if let Some(hwnd) = self.hwnd {
                system::restore_from_tray(hwnd);
            }
            self.in_tray = false;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        // Taking the keyboard from another program is an outside action (test log).
        if !system::test_log("front main window") {
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
    }

    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        match self.hwnd {
            Some(hwnd) => {
                system::hide_to_tray(hwnd);
                self.in_tray = true;
                self.tray_since = Some(std::time::Instant::now());
            }
            None => ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
        }
    }

    /// Tray clicks and the tray menu; also keeps the tooltip current.
    fn handle_tray(&mut self, ctx: &egui::Context) {
        #[cfg(windows)]
        {
            let mut show = false;
            let any_running = self.any_queue_running();
            let Some(ref mut tray) = self.tray else { return };
            let active: Vec<&state::DownloadItem> = self.downloads.iter().filter(|d| d.status.is_active()).collect();
            let speed: f64 = active.iter().map(|d| d.speed_bps).sum();
            let tooltip = if active.is_empty() {
                "Klippo".to_string()
            } else {
                format!("Klippo: {} active, {}/s", active.len(), state::format_bytes(speed as u64))
            };
            tray.set_tooltip(&tooltip);
            let actions = tray.poll(self.hwnd, any_running, self.settings.speed_limit_enabled);
            for action in actions {
                use tray::TrayAction;
                match action {
                    TrayAction::Show => show = true,
                    TrayAction::AddUrl => {
                        show = true;
                        self.open_add_url_dialog();
                    }
                    TrayAction::StartQueue => self.start_queue(state::MAIN_QUEUE),
                    TrayAction::StopQueue => self.stop_all_queues(),
                    TrayAction::ToggleLimiter => {
                        self.settings.speed_limit_enabled = !self.settings.speed_limit_enabled;
                        self.save_settings();
                    }
                    TrayAction::Exit => {
                        self.exit_requested = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        ctx.request_repaint();
                    }
                }
            }
            if show {
                self.show_main_window(ctx);
            }
        }
        #[cfg(not(windows))]
        let _ = ctx;
    }

    fn handle_close_request(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        if self.cancel_update_exit_if_busy() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.show_main_window(ctx);
            return;
        }
        // Klippo keeps running in the notification area when its window closes.
        if !self.exit_requested && self.settings.close_to_tray && self.has_tray() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_to_tray(ctx);
            return;
        }
        let active = self.downloads.iter().filter(|d| d.status.is_active()).count();
        if (active > 0 || self.converting()) && self.settings.confirm_exit && !self.exit_confirmed {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.show_main_window(ctx);
            self.show_exit_confirm = true;
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let (ctrl_f, f3) = ctx.input(|i| (i.modifiers.command && i.key_pressed(Key::F), i.key_pressed(Key::F3)));
        if ctrl_f {
            self.focus_search = true;
        }
        // Text fields keep their own keys.
        if ctx.wants_keyboard_input() {
            return;
        }
        if f3 {
            self.find_next();
        }
        let (ctrl_n, ctrl_o, ctrl_s, ctrl_b, del, enter, ctrl_a, ctrl_c) = ctx.input(|i| {
            let cmd = i.modifiers.command;
            (
                cmd && i.key_pressed(Key::N),
                cmd && i.key_pressed(Key::O),
                cmd && i.key_pressed(Key::S),
                cmd && i.key_pressed(Key::B),
                i.key_pressed(Key::Delete),
                i.key_pressed(Key::Enter),
                cmd && i.key_pressed(Key::A),
                cmd && i.key_pressed(Key::C),
            )
        });
        if ctrl_n {
            self.open_add_url_dialog();
        }
        if ctrl_o {
            self.open_options();
        }
        if ctrl_s {
            self.show_scheduler_dialog = true;
        }
        if ctrl_b {
            self.batch.open = true;
        }
        let modal_open = self.add.open || self.delete_confirm.is_some() || self.show_options_dialog
            || self.refresh.is_some() || self.batch.open || self.preview.is_some() || self.converter.is_some();
        if modal_open {
            return;
        }
        if let Some(links) = ctx.input(|i| i.events.iter().find_map(|event| match event {
            egui::Event::Paste(text) => pasted_links(text),
            _ => None,
        })) {
            // A deliberate paste always offers a review, even if browser
            // captures normally start immediately.
            if let [url] = links.as_slice() {
                self.clipboard_watcher.ignore_text(url);
                self.open_inspected_video(&IpcMessage { url: url.clone(), ..Default::default() });
                if video::inspector::should_inspect(self) {
                    self.add.step = state::AddStep::Inspect;
                }
            } else {
                self.batch = state::BatchDialog {
                    open: true, mode: state::BatchMode::List, urls_text: links.join("\n"), to_front: true, ..Default::default()
                };
            }
            return;
        }
        if del {
            self.request_delete(self.selected_ids());
        }
        if ctrl_a {
            self.selection = self.visible_ids().into_iter().collect();
        }
        if ctrl_c {
            let links: Vec<String> = self.selected_ids().iter().filter_map(|id| self.item(*id)).map(|d| d.url.clone()).collect();
            if !links.is_empty() {
                self.copy_to_clipboard(&links.join("\r\n"));
            }
        }
        if enter {
            if let Some(item) = self.selected_download() {
                let id = item.id;
                if item.status == state::DownloadStatus::Completed {
                    crate::gui::system::open_file(&item.save_path);
                } else {
                    self.show_progress_window(id);
                }
            }
        }
    }
}

/// Ignore ordinary clipboard prose and credentials. Never submit only a
/// subset of a mixed paste without the user noticing.
fn pasted_links(text: &str) -> Option<Vec<String>> {
    let mut links = Vec::new();
    for line in text.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if links.len() >= crate::core::video::discover::MAX_ENTRIES || line.len() > 8192 || line.contains(char::is_whitespace) {
            return None;
        }
        crate::core::video::web_url(line)?;
        links.push(line.to_string());
    }
    (!links.is_empty()).then_some(links)
}

#[cfg(test)]
#[test]
fn paste_requires_a_list_of_http_links_only() {
    assert_eq!(pasted_links(" https://site.example/watch?x=a%20b \n").unwrap(), ["https://site.example/watch?x=a%20b"]);
    assert_eq!(pasted_links("http://example.org/1.mp4\r\n\nhttps://example.org/2.mp4").unwrap().len(), 2);
    assert!(pasted_links("https://site.example/a\nsome other text").is_none());
    assert!(pasted_links("https://user:pass@site.example/a").is_none());
    assert!(pasted_links("https://site.example/a\nftp://example.org").is_none());
    assert!(pasted_links(&"https://site.example/a\n".repeat(201)).is_none());
}

/// The number of the icon in the program file (`build.rs` puts it there).
pub(crate) const ICON_RESOURCE: u16 = 1;

/// Klippo's icon for the windows and the taskbar: the picture `assets/icon-256.png`.
/// Windows makes each size that it needs from this one.
fn app_icon() -> egui::IconData {
    static ICON: std::sync::OnceLock<egui::IconData> = std::sync::OnceLock::new();
    ICON.get_or_init(|| eframe::icon_data::from_png_bytes(include_bytes!("../../assets/icon-256.png")).unwrap_or_default()).clone()
}

/// The icon at `size` x `size` pixels. Each pixel is the mean of the area of
/// the picture that it covers, so a small icon keeps clean edges.
pub(crate) fn icon_at(size: usize) -> Vec<u8> {
    let icon = app_icon();
    let (w, h) = (icon.width as usize, icon.height as usize);
    let mut out = vec![0u8; size * size * 4];
    if w == 0 || h == 0 || size == 0 {
        return out;
    }
    let (step_x, step_y) = (w as f64 / size as f64, h as f64 / size as f64);
    for oy in 0..size {
        let (y0, y1) = (oy as f64 * step_y, (oy + 1) as f64 * step_y);
        for ox in 0..size {
            let (x0, x1) = (ox as f64 * step_x, (ox + 1) as f64 * step_x);
            // Colour weighted by alpha, so the clear corners do not darken the edge.
            let (mut colour, mut alpha, mut area) = ([0f64; 3], 0f64, 0f64);
            for iy in y0.floor() as usize..(y1.ceil() as usize).min(h) {
                let wy = (y1.min((iy + 1) as f64) - y0.max(iy as f64)).max(0.0);
                for ix in x0.floor() as usize..(x1.ceil() as usize).min(w) {
                    let wx = (x1.min((ix + 1) as f64) - x0.max(ix as f64)).max(0.0);
                    let p = &icon.rgba[(iy * w + ix) * 4..][..4];
                    let a = p[3] as f64 / 255.0 * wx * wy;
                    for c in 0..3 {
                        colour[c] += p[c] as f64 * a;
                    }
                    alpha += a;
                    area += wx * wy;
                }
            }
            if alpha > 0.0 && area > 0.0 {
                let o = &mut out[(oy * size + ox) * 4..][..4];
                for c in 0..3 {
                    o[c] = (colour[c] / alpha).round() as u8;
                }
                o[3] = (alpha / area * 255.0).round() as u8;
            }
        }
    }
    out
}

/// The logo as a picture for a dialog, `points` wide on the screen (made once for each size).
pub(crate) fn logo_texture(ctx: &egui::Context, points: f32) -> egui::TextureHandle {
    let size = ((points * ctx.pixels_per_point()).round() as usize).clamp(16, 256);
    let id = egui::Id::new(("klippo_logo", size));
    if let Some(texture) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return texture;
    }
    let image = egui::ColorImage::from_rgba_unmultiplied([size, size], &icon_at(size));
    let texture = ctx.load_texture("klippo-logo", image, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, texture.clone()));
    texture
}

pub fn run_gui() -> Result<(), Box<dyn std::error::Error>> {
    run_gui_with_message(IpcMessage::default(), false)
}

pub fn run_gui_with_initial_url(
    initial_url: Option<String>,
    initial_path: Option<String>,
    initial_filename: Option<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let msg = IpcMessage {
        url: initial_url.unwrap_or_default(),
        dir: initial_path,
        filename: initial_filename,
        ..Default::default()
    };
    run_gui_with_message(msg, false)
}

/// Runs the main window. A second launch hands `msg` to the first one and returns.
pub fn run_gui_with_message(msg: IpcMessage, start_minimized: bool) -> Result<(), Box<dyn std::error::Error>> {
    // `--startup` without a request (the start with Windows, the start for a
    // browser download): Klippo must run, but a window that is in the
    // notification area must stay there.
    let quiet_start = start_minimized && !msg.is_request();
    let hand_over = || if quiet_start { ipc::instance_is_running() } else { ipc::send_to_running_instance(&msg) };
    if hand_over() {
        return Ok(());
    }
    // Two starts at the same moment both find no running instance. Only the
    // one that gets the lock becomes the main window. The other one waits
    // until the first one listens, then gives its request to it.
    let instance_lock = match ipc::InstanceLock::acquire() {
        Some(lock) => Some(lock),
        None => {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            loop {
                std::thread::sleep(std::time::Duration::from_millis(150));
                if hand_over() {
                    return Ok(());
                }
                if std::time::Instant::now() >= deadline {
                    // The process with the lock does not answer: start, as before.
                    break None;
                }
            }
        }
    };
    // Started for a download (`/d <address>`): only its dialog shows.
    let start_minimized = start_minimized || !msg.url.trim().is_empty() || !msg.batch_urls.is_empty();
    let ipc_server = IpcServer::start();

    let native_options = eframe::NativeOptions {
        centered: true,
        viewport: egui::ViewportBuilder::default()
            .with_title("Klippo - Download Manager")
            .with_inner_size([1100.0, 672.0])
            .with_min_inner_size([600.0, 320.0])
            .with_icon(app_icon())
            .with_decorations(true),
        ..Default::default()
    };

    let (install_tx, install_rx) = std::sync::mpsc::channel();
    eframe::run_native(
        "Klippo",
        native_options,
        Box::new(move |cc| {
            let mut app = KlippoApp::new(start_minimized, ipc_server);
            app.install_tx = Some(install_tx);
            {
                use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                if let Ok(handle) = cc.window_handle() {
                    if let RawWindowHandle::Win32(h) = handle.as_raw() {
                        app.hwnd = Some(h.hwnd.get());
                    }
                }
            }
            #[cfg(windows)]
            if app.settings.show_tray_icon {
                app.tray = tray::Tray::new(&cc.egui_ctx);
            }
            theme::install_fonts(&cc.egui_ctx);
            app.apply_theme(&cc.egui_ctx);
            app.handle_message(msg, None);
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| format!("Failed to run GUI: {:?}", e))?;

    // Setup checks this same mutex. Release it only once downloads and IPC
    // have shut down. Let Windows Installer own its progress and Finish UI.
    drop(instance_lock);
    if let Ok(update) = install_rx.try_recv() {
        if let Err(error) = update.launch() {
            rfd::MessageDialog::new()
                .set_title("Klippo update")
                .set_level(rfd::MessageLevel::Error)
                .set_description(format!("Windows Installer could not start. Reopen Klippo and try again.\n\n{error}"))
                .show();
        }
    }
    Ok(())
}

#[cfg(test)]
mod icon_tests {
    use super::*;

    #[test]
    fn the_icon_is_the_logo_picture() {
        let icon = app_icon();
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
        let pixel = |x: usize, y: usize| &icon.rgba[(y * 256 + x) * 4..(y * 256 + x) * 4 + 4];
        assert_eq!(pixel(0, 0)[3], 0, "the corner of the rounded tile is clear");
        let tile = pixel(128, 20);
        assert!(tile[3] == 255 && tile[0] > 240 && tile[1] > 240 && tile[2] > 240, "the tile is white: {:?}", tile);
        // The stem of the K, left of the centre: blue with little red.
        let stem = pixel(76, 110);
        assert!(stem[3] == 255 && stem[2] > 200 && stem[0] < 110, "the K is blue: {:?}", stem);
    }

    #[test]
    fn small_sizes_keep_the_tile_and_the_k() {
        assert_eq!(icon_at(256), app_icon().rgba, "the full size is the picture itself");
        for size in [16usize, 20, 24, 32, 55, 64] {
            let rgba = icon_at(size);
            assert_eq!(rgba.len(), size * size * 4);
            let pixel = |x: usize, y: usize| &rgba[(y * size + x) * 4..][..4];
            assert_eq!(pixel(0, 0)[3], 0, "{}: the corner is clear", size);
            assert_eq!(pixel(size - 1, size - 1)[3], 0, "{}: the corner is clear", size);
            let tile = pixel(size / 2, size / 10);
            assert!(tile[3] == 255 && tile[0] > 235, "{}: the tile is white: {:?}", size, tile);
            let stem = pixel(size * 76 / 256, size * 110 / 256);
            assert!(stem[3] == 255 && stem[2] > 200 && stem[0] < 140, "{}: the K is blue: {:?}", size, stem);
        }
        assert!(icon_at(0).is_empty());
    }
}
