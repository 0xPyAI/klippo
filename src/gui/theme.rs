//! Shared colors, fonts, and control sizes for the library and its native dialogs.

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId, Rounding, Stroke, TextStyle, Vec2};

pub const LIST_FONT: f32 = 12.5;
pub const TITLE_FONT: f32 = 16.0;
pub const EDIT_MARGIN: egui::Margin = egui::Margin { left: 7.0, right: 7.0, top: 5.0, bottom: 5.0 };

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub dark: bool,
    pub sidebar_bg: Color32,
    pub list_bg: Color32,
    pub page_bg: Color32,
    pub table_header_bg: Color32,
    pub hover: Color32,
    pub selection_bg: Color32,
    pub progress_bg: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub border_color: Color32,
    pub grid_line: Color32,
    pub accent: Color32,
    pub primary_button: Color32,
    pub primary_hover: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
    pub violet: Color32,
    pub pink: Color32,
    pub teal: Color32,
}

impl Theme {
    pub fn new(dark: bool) -> Self {
        let color = |light: u32, night: u32| {
            let rgb = if dark { night } else { light };
            Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
        };
        Self {
            dark,
            sidebar_bg: color(0xf6f8fc, 0x131722),
            list_bg: color(0xffffff, 0x191e2a),
            page_bg: color(0xf8f9fc, 0x202635),
            table_header_bg: color(0xf5f7fb, 0x232a39),
            hover: color(0xeff3f9, 0x2a3345),
            selection_bg: color(0xe5edff, 0x233c68),
            progress_bg: color(0xe5eaf3, 0x364155),
            text_primary: color(0x182239, 0xeff3fc),
            text_secondary: color(0x5f6c83, 0xafbad0),
            border_color: color(0xd6deeb, 0x404b60),
            grid_line: color(0xe6eaf1, 0x30394a),
            accent: color(0x2559de, 0x86b1ff),
            primary_button: color(0x285dea, 0x3464df),
            primary_hover: color(0x1b4bc9, 0x426fe6),
            success: color(0x087754, 0x57d8ad),
            warning: color(0xa75a00, 0xffbb61),
            danger: color(0xc23447, 0xff8896),
            violet: color(0x7347dc, 0xb29aff),
            pink: color(0xc13b86, 0xff92cc),
            teal: color(0x087e91, 0x58d4e2),
        }
    }

    /// A translucent wash for file-type tiles and state indicators.
    pub fn tint(&self, color: Color32) -> Color32 {
        color.gamma_multiply(if self.dark { 0.16 } else { 0.10 })
    }

    pub fn apply(&self, ctx: &egui::Context) {
        ctx.set_theme(if self.dark { egui::Theme::Dark } else { egui::Theme::Light });
        ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(if self.dark { egui::SystemTheme::Dark } else { egui::SystemTheme::Light }));
        let mut v = if self.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
        v.window_fill = self.list_bg;
        v.panel_fill = self.list_bg;
        v.extreme_bg_color = self.list_bg;
        v.faint_bg_color = self.page_bg;
        v.window_rounding = Rounding::same(10.0);
        v.menu_rounding = Rounding::same(8.0);
        v.window_stroke = Stroke::new(1.0_f32, self.border_color);
        v.override_text_color = Some(self.text_primary);
        v.hyperlink_color = self.accent;
        v.warn_fg_color = self.warning;
        v.error_fg_color = self.danger;
        v.selection.bg_fill = self.selection_bg;
        v.selection.stroke = Stroke::new(1.5_f32, self.accent);

        let widgets = &mut v.widgets;
        for state in [&mut widgets.noninteractive, &mut widgets.inactive, &mut widgets.hovered, &mut widgets.active, &mut widgets.open] {
            state.rounding = Rounding::same(6.0);
            state.expansion = 0.0;
            state.fg_stroke = Stroke::new(1.5_f32, self.text_primary);
            state.bg_stroke = Stroke::new(1.0_f32, self.border_color);
            state.bg_fill = self.progress_bg;
            state.weak_bg_fill = self.page_bg;
        }
        widgets.noninteractive.bg_fill = self.list_bg;
        widgets.noninteractive.bg_stroke.color = self.grid_line;
        for state in [&mut widgets.hovered, &mut widgets.active, &mut widgets.open] {
            state.bg_fill = self.selection_bg;
            state.weak_bg_fill = self.selection_bg;
            state.bg_stroke.color = self.accent;
            state.fg_stroke.color = self.accent;
        }
        widgets.hovered.weak_bg_fill = self.hover;
        ctx.set_visuals(v);

        ctx.style_mut(|style| {
            style.spacing.item_spacing = Vec2::new(6.0, 5.0);
            style.spacing.button_padding = Vec2::new(9.0, 5.0);
            style.spacing.interact_size.y = 20.0;
            style.spacing.icon_width = 16.0;
            style.spacing.icon_width_inner = 9.0;
            style.spacing.menu_margin = egui::Margin::same(6.0);
            style.spacing.scroll = egui::style::ScrollStyle::floating();
            style.text_styles = [
                (TextStyle::Heading, semibold(TITLE_FONT)),
                (TextStyle::Body, FontId::proportional(LIST_FONT)),
                (TextStyle::Button, FontId::proportional(LIST_FONT)),
                (TextStyle::Small, FontId::proportional(11.5)),
                (TextStyle::Monospace, FontId::monospace(12.0)),
            ]
            .into();
        });
        ctx.data_mut(|d| d.insert_temp(theme_id(), *self));
    }
}

fn theme_id() -> egui::Id {
    egui::Id::new("klippo_theme")
}

pub fn current(ctx: &egui::Context) -> Theme {
    ctx.data(|d| d.get_temp::<Theme>(theme_id())).unwrap_or_else(|| Theme::new(false))
}

/// Register each weight with the same Unicode fallbacks, even on systems without Segoe UI.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_string());
    let dir = std::path::Path::new(&windir).join("Fonts");
    let mut regular = Vec::new();
    for (name, file) in [("segoe", "segoeui.ttf"), ("symbols", "seguisym.ttf"), ("tahoma", "tahoma.ttf")] {
        if let Ok(bytes) = std::fs::read(dir.join(file)) {
            fonts.font_data.insert(name.into(), FontData::from_owned(bytes).into());
            regular.push(name.to_owned());
        }
    }
    regular.extend(fonts.families[&FontFamily::Proportional].iter().cloned());
    for (name, file) in [("semibold", "seguisb.ttf"), ("bold", "segoeuib.ttf")] {
        let mut family = regular.clone();
        if let Ok(bytes) = std::fs::read(dir.join(file)) {
            fonts.font_data.insert(name.into(), FontData::from_owned(bytes).into());
            family.insert(0, name.to_owned());
        }
        fonts.families.insert(FontFamily::Name(name.into()), family);
    }
    fonts.families.insert(FontFamily::Proportional, regular);
    ctx.set_fonts(fonts);
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn menu_style(ui: &mut egui::Ui) {
    let styles = &mut ui.style_mut().text_styles;
    styles.insert(TextStyle::Button, FontId::proportional(13.0));
    styles.insert(TextStyle::Body, FontId::proportional(13.0));
}
