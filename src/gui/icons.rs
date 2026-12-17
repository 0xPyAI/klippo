//! Klippo's logo and scalable line icons. All paths use a 24-point grid.

use eframe::egui::{epaint::PathShape, pos2, Color32, Painter, Pos2, Rect, Shape, Stroke, Vec2};

use crate::gui::state::Category;
use crate::gui::theme::Theme;

/// Maps a point of the unit square onto `r`.
fn at(r: Rect, x: f32, y: f32) -> Pos2 {
    pos2(r.left() + x * r.width(), r.top() + y * r.height())
}

fn filled(p: &Painter, r: Rect, pts: &[(f32, f32)], fill: Color32, stroke: Stroke) {
    let points = pts.iter().map(|&(x, y)| at(r, x, y)).collect();
    p.add(Shape::convex_polygon(points, fill, stroke));
}

/// A filled shape of the logo: its corners in the unit square, and its colour.
type LogoShape = (&'static [(f32, f32)], [u8; 3]);

/// The shapes of Klippo's logo (the K with the download arrow and the play
/// mark) in the unit square, each with its colour. The extension draws the
/// same shapes in `content.js` (`LOGO_SHAPES`).
const LOGO_SHAPES: [LogoShape; 8] = [
    // The stem, in two tones, and the arrow head.
    (&[(0.102, 0.0), (0.329, 0.0), (0.329, 0.40), (0.102, 0.40)], [16, 196, 253]),
    (&[(0.102, 0.40), (0.329, 0.40), (0.329, 0.77), (0.102, 0.77)], [46, 140, 251]),
    (&[(0.008, 0.77), (0.423, 0.77), (0.2155, 1.0)], [50, 100, 253]),
    // The upper arm: its end, then the part that meets the stem.
    (&[(0.690, 0.0), (0.975, 0.0), (0.990, 0.030), (0.819, 0.22), (0.492, 0.22)], [12, 180, 253]),
    (&[(0.492, 0.22), (0.819, 0.22), (0.566, 0.501), (0.329, 0.501), (0.329, 0.401)], [28, 128, 250]),
    // The lower arm, the mirror image.
    (&[(0.329, 0.601), (0.329, 0.501), (0.566, 0.501), (0.819, 0.782), (0.492, 0.782)], [62, 86, 249]),
    (&[(0.492, 0.782), (0.819, 0.782), (0.990, 0.972), (0.975, 1.0), (0.690, 1.0)], [22, 160, 251]),
    // The play mark.
    (&[(0.727, 0.338), (0.990, 0.501), (0.727, 0.664)], [22, 132, 253]),
];

/// Klippo's logo in a small size, as the browser panel shows it. The icon of
/// the program itself is the picture in `assets/`.
pub fn logo(p: &Painter, r: Rect) {
    let round = r.width() * 0.21;
    p.rect_filled(r, round, Color32::from_rgb(250, 251, 253));
    p.rect_stroke(r, round, Stroke::new(1.0_f32, Color32::from_rgb(190, 194, 201)));
    let glyph = Rect::from_center_size(r.center(), r.size() * 0.76);
    for (points, [red, green, blue]) in LOGO_SHAPES {
        // The thin line in the shape's own colour closes the seams between the shapes.
        let colour = Color32::from_rgb(red, green, blue);
        filled(p, glyph, points, colour, Stroke::new(0.5_f32, colour));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Add,
    Close,
    Sidebar,
    Search,
    Filter,
    Columns,
    List,
    More,
    Play,
    Pause,
    Stop,
    Delete,
    Retry,
    Check,
    Error,
    Download,
    Clock,
    Queue,
    Calendar,
    Settings,
    Speed,
    Sun,
    Moon,
    Stream,
    Folder,
    Link,
    Category(Category),
}

impl Icon {
    pub fn paint(self, p: &Painter, r: Rect, color: Color32) {
        let unit = r.width() / 24.0;
        let stroke = Stroke::new((1.9 * unit).max(1.15), color);
        let pt = |x: i32, y: i32| r.min + Vec2::new(x as f32, y as f32) * unit;
        let line = |pairs: &[(i32, i32)]| {
            p.add(PathShape::line(pairs.iter().map(|&(x, y)| pt(x, y)).collect(), stroke));
        };
        let outline = |x, y, w, h, radius: f32| {
            p.rect_stroke(Rect::from_min_max(pt(x, y), pt(x + w, y + h)), radius * unit, stroke);
        };
        let dot = |x, y, radius: f32| {
            p.circle_filled(pt(x, y), radius * unit, color);
        };
        let circle = || {
            p.circle_stroke(r.center(), 9.5 * unit, stroke);
        };
        match self {
            Self::Add => {
                line(&[(12, 3), (12, 21)]);
                line(&[(3, 12), (21, 12)]);
            }
            Self::Close => {
                line(&[(5, 5), (19, 19)]);
                line(&[(5, 19), (19, 5)]);
            }
            Self::Sidebar | Self::Columns => {
                outline(2, 4, 20, 16, 3.);
                line(&[(9, 4), (9, 20)]);
                if self == Self::Columns {
                    line(&[(15, 4), (15, 20)]);
                }
            }
            Self::Search => {
                p.circle_stroke(pt(10, 10), 7.0 * unit, stroke);
                line(&[(15, 15), (21, 21)]);
            }
            Self::Filter => {
                for (y, x) in [(7, 9), (17, 15)] {
                    line(&[(2, y), (x - 3, y)]);
                    p.circle_stroke(pt(x, y), 3.0 * unit, stroke);
                    line(&[(x + 3, y), (22, y)]);
                }
            }
            Self::More => {
                for x in [4, 12, 20] {
                    dot(x, 12, 1.9);
                }
            }
            Self::List => {
                for y in [5, 12, 19] {
                    dot(4, y, 1.4);
                    line(&[(8, y), (22, y)]);
                }
            }
            Self::Play => {
                p.add(Shape::convex_polygon(vec![pt(6, 3), pt(21, 12), pt(6, 21)], color, Stroke::NONE));
            }
            Self::Pause => {
                for x in [6, 14] {
                    p.rect_filled(Rect::from_min_max(pt(x, 4), pt(x + 4, 20)), unit, color);
                }
            }
            Self::Stop => {
                p.rect_filled(Rect::from_min_max(pt(5, 5), pt(19, 19)), 2.0 * unit, color);
            }
            Self::Retry => {
                let points = (0..=24)
                    .map(|i| {
                        let angle = -2.6 + i as f32 * 5.4 / 24.;
                        r.center() + Vec2::angled(angle) * 9.0 * unit
                    })
                    .collect();
                p.add(PathShape::line(points, stroke));
                line(&[(4, 1), (4, 8), (11, 8)]);
            }
            Self::Delete => {
                line(&[(2, 6), (22, 6)]);
                line(&[(9, 6), (9, 3), (15, 3), (15, 6)]);
                line(&[(5, 6), (6, 21), (18, 21), (19, 6)]);
                for x in [10, 14] {
                    line(&[(x, 10), (x, 17)]);
                }
            }
            Self::Check => {
                circle();
                line(&[(7, 12), (11, 16), (17, 9)]);
            }
            Self::Error => {
                circle();
                line(&[(12, 6), (12, 14)]);
                dot(12, 17, 1.25);
            }
            Self::Download => {
                line(&[(12, 2), (12, 15)]);
                line(&[(6, 9), (12, 15), (18, 9)]);
                line(&[(3, 15), (3, 20), (21, 20), (21, 15)]);
            }
            Self::Clock => {
                circle();
                line(&[(12, 6), (12, 12), (16, 15)]);
            }
            Self::Queue => {
                for y in [5, 12, 19] {
                    line(&[(2, y), (if y == 5 { 22 } else { 12 }, y)]);
                }
                line(&[(16, 10), (22, 15), (16, 20), (16, 10)]);
            }
            Self::Calendar => {
                outline(3, 5, 18, 16, 3.);
                line(&[(3, 10), (21, 10)]);
                for x in [8, 16] {
                    line(&[(x, 2), (x, 8)]);
                }
                line(&[(9, 15), (11, 17), (15, 13)]);
            }
            Self::Settings => {
                p.circle_stroke(r.center(), 3.5 * unit, stroke);
                let points = (0..8)
                    .flat_map(|k| {
                        [(-0.5, 8.), (-0.28, 8.), (-0.18, 10.5), (0.18, 10.5), (0.28, 8.)]
                            .map(|(offset, len)| r.center() + Vec2::angled((k as f32 + offset) * std::f32::consts::FRAC_PI_4) * len * unit)
                    })
                    .collect();
                p.add(PathShape::closed_line(points, stroke));
            }
            Self::Speed => {
                let points = (0..=28).map(|i| pt(12, 14) + Vec2::angled(2.7 + i as f32 * 4.02 / 28.) * 10. * unit).collect();
                p.add(PathShape::line(points, stroke));
                line(&[(12, 14), (17, 8)]);
                dot(12, 14, 2.);
            }
            Self::Sun => {
                p.circle_stroke(r.center(), 4.5 * unit, stroke);
                for i in 0..8 {
                    let d = Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_4) * unit;
                    p.line_segment([r.center() + d * 7., r.center() + d * 11.], stroke);
                }
            }
            Self::Moon => {
                line(&[
                    (10, 3),
                    (9, 6),
                    (9, 9),
                    (10, 12),
                    (12, 14),
                    (15, 15),
                    (18, 15),
                    (21, 14),
                    (20, 17),
                    (17, 20),
                    (14, 21),
                    (10, 21),
                    (6, 19),
                    (4, 16),
                    (3, 12),
                    (4, 8),
                    (7, 5),
                    (10, 3),
                ]);
            }
            Self::Stream | Self::Category(Category::Video) => {
                outline(2, 4, 20, 16, 3.5);
                p.add(Shape::convex_polygon(vec![pt(10, 8), pt(16, 12), pt(10, 16)], color, Stroke::NONE));
            }
            Self::Folder | Self::Category(Category::User(_) | Category::General) => {
                line(&[(2, 8), (2, 5), (3, 4), (9, 4), (12, 7), (21, 7), (22, 8), (22, 19), (21, 20), (3, 20), (2, 19), (2, 8)]);
                line(&[(2, 10), (22, 10)]);
            }
            Self::Category(Category::Music) => {
                line(&[(9, 17), (9, 6), (20, 3), (20, 15)]);
                line(&[(9, 10), (20, 7)]);
                dot(6, 18, 3.5);
                dot(17, 16, 3.5);
            }
            Self::Category(Category::Documents) => {
                line(&[(5, 2), (14, 2), (20, 8), (20, 22), (5, 22), (5, 2)]);
                line(&[(14, 2), (14, 8), (20, 8)]);
                line(&[(8, 12), (16, 12)]);
                line(&[(8, 16), (14, 16)]);
            }
            Self::Category(Category::Compressed) => {
                outline(2, 3, 20, 5, 1.5);
                line(&[(4, 8), (4, 20), (20, 20), (20, 8)]);
                line(&[(9, 12), (15, 12)]);
            }
            Self::Category(Category::Programs) => {
                for (x, y) in [(3, 3), (14, 3), (3, 14), (14, 14)] {
                    outline(x, y, 7, 7, 1.5);
                }
            }
            Self::Link => {
                line(&[(10, 7), (14, 3), (17, 2), (20, 3), (22, 6), (21, 10), (17, 14)]);
                line(&[(14, 17), (10, 21), (7, 22), (4, 21), (2, 18), (3, 14), (7, 10)]);
                line(&[(8, 16), (16, 8)]);
            }
        }
    }
}

/// One consistent color and pictogram per file type, from the download list to file info.
pub fn file_tile(p: &Painter, r: Rect, category: Category, theme: &Theme) {
    let color = match category {
        Category::Video => theme.violet,
        Category::Music => theme.pink,
        Category::Compressed => theme.warning,
        Category::Programs => theme.teal,
        Category::Documents => theme.accent,
        _ => theme.text_secondary,
    };
    p.rect_filled(r, r.width() * 0.25, theme.tint(color));
    Icon::Category(category).paint(p, r.shrink(r.width() * 0.21), color);
}

pub fn chevron(p: &Painter, center: Pos2, open: bool, color: Color32) {
    let offsets = if open { [(-4., -2.), (0., 2.), (4., -2.)] } else { [(-2., -4.), (2., 0.), (-2., 4.)] };
    let points = offsets.into_iter().map(|(x, y)| center + Vec2::new(x, y)).collect();
    p.add(PathShape::line(points, Stroke::new(1.5_f32, color)));
}

/// The 32-point picture at the top-left of an Options page or dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageIcon {
    General,
    Video,
    Web,
    FileTypes,
    SaveTo,
    Downloads,
    Connection,
    Proxy,
    SiteLogins,
    DialUp,
    Sounds,
    Scheduler,
}

pub fn page(p: &Painter, r: Rect, icon: PageIcon, theme: &Theme) {
    let glyph = match icon {
        PageIcon::General => Icon::Settings,
        PageIcon::Video => Icon::Stream,
        PageIcon::FileTypes => Icon::Category(Category::Documents),
        PageIcon::SaveTo => Icon::Folder,
        PageIcon::Downloads => Icon::Download,
        PageIcon::Connection => Icon::Speed,
        PageIcon::Web | PageIcon::Proxy | PageIcon::SiteLogins | PageIcon::DialUp => Icon::Link,
        PageIcon::Sounds => Icon::Category(Category::Music),
        PageIcon::Scheduler => Icon::Calendar,
    };
    p.rect_filled(r, 8., theme.tint(theme.accent));
    glyph.paint(p, r.shrink(r.width() * 0.2), theme.accent);
}
