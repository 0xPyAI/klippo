//! Windows registration, browser-side setup and confirmation from the extension popup.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{RichText, Ui};

use super::controls::{action_button, ButtonStyle};
use super::dialog_ui::{button, group_box, note, right_buttons};
use crate::gui::icons::Icon;
use crate::gui::state::{dirs_downloads, AppSettings};
use crate::gui::{system, theme};
use crate::native_host::{self, BrowserTargets, Registration};

#[derive(Default)]
pub(crate) struct BrowserSetup {
    check: Option<Check>,
    notice: Option<Result<String, String>>,
    last_ping: Option<Instant>,
    package: Package,
    saved_zip: Option<PathBuf>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Package {
    #[default]
    Chromium,
    Firefox,
}

impl Package {
    fn archive(self) -> &'static [u8] {
        match self {
            Self::Chromium => include_bytes!(concat!(env!("OUT_DIR"), "/chromium.zip")),
            Self::Firefox => include_bytes!(concat!(env!("OUT_DIR"), "/firefox.zip")),
        }
    }

    fn filename(self) -> String {
        let browser = match self {
            Self::Chromium => "Chromium",
            Self::Firefox => "Firefox",
        };
        format!("Klippo-{browser}-{}.zip", env!("CARGO_PKG_VERSION"))
    }

    fn save(self, path: &Path) -> std::io::Result<()> {
        if !path.extension().is_some_and(|s| s.eq_ignore_ascii_case("zip")) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Choose a filename ending in .zip",
            ));
        }
        std::fs::write(path, self.archive())
    }

    fn download(self) -> Option<std::io::Result<PathBuf>> {
        let mut dialog = rfd::FileDialog::new()
            .set_title("Download Klippo extension")
            .set_file_name(self.filename())
            .add_filter("ZIP archive", &["zip"]);
        if let Some(dir) = dirs_downloads() {
            dialog = dialog.set_directory(dir);
        }
        let path = dialog.save_file()?;
        Some(self.save(&path).map(|()| path))
    }
}

struct Check {
    targets: BrowserTargets,
    ids: Vec<String>,
    when: Instant,
    registration: Registration,
    chromium_dir: Option<PathBuf>,
    firefox_dir: Option<PathBuf>,
}

impl Check {
    fn new(targets: BrowserTargets, ids: &[String]) -> Self {
        let root = native_host::extension_dir();
        let folder = |name: &str| root.as_ref().map(|p| p.join(name)).filter(|p| p.join("manifest.json").is_file());
        Self {
            targets,
            ids: ids.to_vec(),
            when: Instant::now(),
            registration: native_host::registration(ids, targets),
            chromium_dir: folder("chromium"),
            firefox_dir: folder("firefox"),
        }
    }
}

fn registration_label(status: &Registration) -> (&'static str, &'static str) {
    match (status.ready.is_empty(), status.missing.is_empty()) {
        (true, true) => ("Select a browser below", "Install"),
        (true, false) => ("Set up the Windows connection", "Install"),
        (false, false) => ("Windows registration incomplete", "Repair"),
        (false, true) => ("Windows registration ready", "Repair"),
    }
}

impl BrowserSetup {
    pub fn extension_replied(&mut self) {
        self.last_ping = Some(Instant::now());
    }

    pub fn refresh(&mut self) {
        self.check = None;
        self.notice = None;
        self.saved_zip = None;
    }

    fn recently_verified(&self) -> bool {
        self.last_ping.is_some_and(|t| t.elapsed() < Duration::from_secs(60))
    }

    pub fn show(&mut self, ui: &mut Ui, settings: &AppSettings) {
        let look = theme::current(ui.ctx());
        let targets = BrowserTargets {
            chromium: settings.browser_chrome || settings.browser_opera || settings.browser_vivaldi,
            edge: settings.browser_edge,
            brave: settings.browser_brave,
            firefox: settings.browser_firefox,
        };
        let ids = &settings.extension_ids;
        if self.check.as_ref().is_some_and(|c| c.targets != targets || &c.ids != ids) {
            self.refresh();
            self.last_ping = None;
        }
        // Keep filesystem and registry checks out of the per-frame draw path.
        if self.check.is_none() && targets.firefox && !(targets.chromium || targets.edge || targets.brave) {
            self.package = Package::Firefox;
        }
        let verified = self.recently_verified();
        let check = self.check.get_or_insert_with(|| Check::new(targets, ids));
        if check.when.elapsed() >= Duration::from_secs(3) {
            *check = Check::new(targets, ids);
        }
        let status = &check.registration;
        let (label, action) = registration_label(status);
        let enabled = targets != BrowserTargets::default();
        let apply = ui
            .horizontal(|ui| {
                ui.label(RichText::new(label).font(theme::semibold(13.)));
                let mut clicked = false;
                right_buttons(ui, |ui| {
                    clicked = button(ui, enabled, action)
                        .on_hover_text("Register this copy of Klippo with the selected browsers in Windows.")
                        .clicked();
                });
                clicked
            })
            .inner;

        if apply {
            self.last_ping = None;
            let outcome = native_host::register_native_host_for(ids, targets);
            *check = Check::new(targets, ids);
            let missing = &check.registration.missing;
            self.notice = Some(match outcome {
                Err(err) => Err(err.to_string()),
                Ok(_) if !missing.is_empty() => Err(format!("Could not verify registration for {}", missing.join(", "))),
                Ok(report) => Ok(report),
            });
        }
        if let Some(result) = &self.notice {
            let (text, color) = match result {
                Ok(message) => (message, look.success),
                Err(error) => (error, look.danger),
            };
            ui.colored_label(color, text);
        } else if !check.registration.ready.is_empty() && !check.registration.missing.is_empty() {
            ui.colored_label(look.warning, format!("Needs repair: {}", check.registration.missing.join(", ")));
        }

        if verified && !apply {
            ui.colored_label(look.success, "Browser extension reached Klippo in the last minute.");
        } else if enabled {
            note(ui, "Open Klippo Integration in your browser to check the connection.");
        }

        group_box(ui, "Browser extension", |ui| {
            ui.horizontal(|ui| {
                let previous = self.package;
                ui.selectable_value(&mut self.package, Package::Chromium, "Brave, Chrome, Edge, Opera and Vivaldi");
                ui.selectable_value(&mut self.package, Package::Firefox, "Firefox");
                right_buttons(ui, |ui| note(ui, concat!("v", env!("CARGO_PKG_VERSION"))));
                if self.package != previous {
                    self.saved_zip = None;
                }
            });
            let folder = match self.package {
                Package::Chromium => &check.chromium_dir,
                Package::Firefox => &check.firefox_dir,
            };
            ui.add_space(3.);
            ui.horizontal_wrapped(|ui| {
                if action_button(ui, Icon::Download, "Download extension", ButtonStyle::Primary, false)
                    .on_hover_text(format!("Save {} without an internet connection", self.package.filename()))
                    .clicked()
                {
                    if let Some(result) = self.package.download() {
                        match result {
                            Ok(path) => {
                                self.saved_zip = Some(path);
                                self.notice = None;
                            }
                            Err(error) => {
                                self.saved_zip = None;
                                self.notice = Some(Err(format!("Could not save extension: {error}")));
                            }
                        }
                    }
                }
                if let Some(dir) = folder {
                    if action_button(ui, Icon::Folder, "Open folder", ButtonStyle::Outline, false)
                        .on_hover_text(dir.display().to_string())
                        .clicked()
                    {
                        if let Err(e) = system::open_path(dir) {
                            self.notice = Some(Err(format!("Cannot open folder: {e}")));
                        }
                    }
                    if button(ui, true, "Copy path").on_hover_text(dir.display().to_string()).clicked() {
                        ui.ctx().copy_text(dir.to_string_lossy().into_owned());
                        self.notice = Some(Ok("Extension folder path copied.".into()));
                    }
                }
            });
            if let Some(path) = &self.saved_zip {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(look.success, "Extension saved");
                    if ui
                        .link(RichText::new("Show in folder").color(look.accent).underline())
                        .on_hover_text(path.display().to_string())
                        .clicked()
                    {
                        system::reveal_in_folder(path);
                    }
                });
            }
            ui.add_space(3.);
            let hint = match (self.package, folder.is_some()) {
                (Package::Chromium, true) => "On your browser’s Extensions page, turn on Developer mode and click Load unpacked. Select the bundled folder or the folder you extracted from the ZIP.",
                (Package::Chromium, false) => "Extract the ZIP. On your browser’s Extensions page, turn on Developer mode, click Load unpacked and select the extracted folder.",
                (Package::Firefox, true) => "In about:debugging, choose This Firefox, then Load Temporary Add-on. Select the ZIP or the bundled manifest.json.",
                (Package::Firefox, false) => "In about:debugging, choose This Firefox, then Load Temporary Add-on. Select the ZIP you saved.",
            };
            note(ui, hint);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_downloads_preserve_the_native_host_ids_and_all_bundled_files() {
        use base64::Engine;
        use sha2::{Digest, Sha256};
        use std::io::Read;

        let temp = tempfile::tempdir().unwrap();
        for (package, browser) in [(Package::Chromium, "chromium"), (Package::Firefox, "firefox")] {
            let file = temp.path().join(package.filename());
            package.save(&file).unwrap();
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("extension").join(browser);
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&file).unwrap()).unwrap();
            let mut files = 0;
            for subdir in ["", "icons"] {
                for entry in std::fs::read_dir(root.join(subdir)).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_file() {
                        let name = path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
                        let mut bytes = Vec::new();
                        archive.by_name(&name).unwrap().read_to_end(&mut bytes).unwrap();
                        assert_eq!(bytes, std::fs::read(path).unwrap(), "{name}");
                        files += 1;
                    }
                }
            }
            assert_eq!(archive.len(), files);
            let manifest: serde_json::Value = serde_json::from_reader(archive.by_name("manifest.json").unwrap()).unwrap();
            assert_eq!(manifest["version"], env!("CARGO_PKG_VERSION"));
            match package {
                Package::Chromium => {
                    let key = base64::engine::general_purpose::STANDARD
                        .decode(manifest["key"].as_str().unwrap())
                        .unwrap();
                    let id: String = Sha256::digest(key)[..16]
                        .iter()
                        .flat_map(|b| [b >> 4, b & 15])
                        .map(|n| (b'a' + n) as char)
                        .collect();
                    assert_eq!(id, native_host::BUNDLED_EXTENSION_ID);
                }
                Package::Firefox => assert_eq!(
                    manifest["browser_specific_settings"]["gecko"]["id"],
                    native_host::FIREFOX_EXTENSION_ID
                ),
            }
        }
    }

    #[test]
    fn extension_save_rejects_other_file_types() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("notes.txt");
        std::fs::write(&path, "untouched").unwrap();
        assert!(Package::Chromium.save(&path).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "untouched");
    }

    #[test]
    fn registration_is_not_an_extension_check() {
        let ready = Registration {
            ready: vec!["Brave"],
            missing: vec![],
        };
        assert_eq!(registration_label(&ready), ("Windows registration ready", "Repair"));
        let partial = Registration {
            ready: vec!["Edge"],
            missing: vec!["Brave"],
        };
        assert_eq!(registration_label(&partial), ("Windows registration incomplete", "Repair"));
        let missing = Registration {
            ready: vec![],
            missing: vec!["Brave"],
        };
        assert_eq!(registration_label(&missing).1, "Install");
        assert_eq!(registration_label(&Registration::default()).0, "Select a browser below");
        let mut setup = BrowserSetup::default();
        assert!(!setup.recently_verified());
        setup.extension_replied();
        assert!(setup.recently_verified());
        setup.last_ping = Some(Instant::now() - Duration::from_secs(61));
        assert!(!setup.recently_verified());
    }
}
