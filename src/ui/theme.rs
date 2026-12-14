use super::egui::{self, vec2, Color32 as C, Stroke};
use super::{Language, Theme};

pub(super) const fn rgb(n: u32) -> C {
    C::from_rgb((n >> 16) as u8, (n >> 8) as u8, n as u8)
}

#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub bg: C,
    pub side: C,
    pub card: C,
    pub line: C,
    pub ink: C,
    pub muted: C,
    pub accent: C,
    pub tint: C,
    pub primary: C,
    pub radius: u8,
}

impl Theme {
    pub const ALL: [Self; 4] = [Self::Dark, Self::Light, Self::Xp, Self::Mac];
    pub fn label(self, lang: Language) -> &'static str {
        match self {
            Self::Dark => lang.pick("深色", "Dark"),
            Self::Light => lang.pick("浅色", "Light"),
            Self::Xp => lang.pick("复古 XP", "Retro XP"),
            Self::Mac => "macOS",
        }
    }
    pub(super) fn colors(self) -> Palette {
        match self {
            Self::Dark => Palette {
                bg: rgb(0x10171f),
                side: rgb(0x151f2a),
                card: rgb(0x192530),
                line: rgb(0x334352),
                ink: rgb(0xeaf1f7),
                muted: rgb(0x9bb0c0),
                accent: rgb(0x6be1c1),
                tint: rgb(0x1d413f),
                primary: rgb(0x6be1c1),
                radius: 10,
            },
            Self::Light => Palette {
                bg: rgb(0xf3f7fa),
                side: C::WHITE,
                card: C::WHITE,
                line: rgb(0xd6e1e9),
                ink: rgb(0x172e43),
                muted: rgb(0x536c81),
                accent: rgb(0x006f66),
                tint: rgb(0xd8f4ed),
                primary: rgb(0x00796d),
                radius: 10,
            },
            Self::Xp => Palette {
                bg: rgb(0xece9d8),
                side: rgb(0xd6dff7),
                card: rgb(0xfffef8),
                line: rgb(0x9aa9c4),
                ink: rgb(0x101832),
                muted: rgb(0x3b4f75),
                accent: rgb(0x1047a6),
                tint: rgb(0xcadfff),
                primary: rgb(0x277419),
                radius: 3,
            },
            Self::Mac => Palette {
                bg: rgb(0xf5f5f7),
                side: rgb(0xe7e9ee),
                card: C::WHITE,
                line: rgb(0xd4d6dd),
                ink: rgb(0x1d1d20),
                muted: rgb(0x5e616d),
                accent: rgb(0x0061c9),
                tint: rgb(0xddeaff),
                primary: rgb(0x0868dc),
                radius: 14,
            },
        }
    }
    pub fn apply(self, ctx: &egui::Context) {
        let p = self.colors();
        let dark = self == Self::Dark;
        let mut v = if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        let edge = Stroke::new(1.0_f32, p.line);
        v.panel_fill = p.bg;
        v.window_fill = p.card;
        v.window_stroke = edge;
        v.window_corner_radius = p.radius.into();
        v.menu_corner_radius = p.radius.into();
        v.extreme_bg_color = if dark { rgb(0x101922) } else { C::WHITE };
        v.code_bg_color = p.tint;
        v.faint_bg_color = p.bg;
        v.selection.bg_fill = p.tint;
        v.selection.stroke = Stroke::new(1.5_f32, p.accent);
        v.hyperlink_color = p.accent;
        v.warn_fg_color = if dark { rgb(0xffcb79) } else { rgb(0x915400) };
        v.error_fg_color = if dark { rgb(0xff9599) } else { rgb(0xbb2335) };
        let w = &mut v.widgets;
        for widget in [
            &mut w.noninteractive,
            &mut w.inactive,
            &mut w.hovered,
            &mut w.active,
            &mut w.open,
        ] {
            widget.fg_stroke = Stroke::new(1.3_f32, p.ink);
            widget.bg_stroke = edge;
            widget.weak_bg_fill = p.card;
            widget.bg_fill = p.card;
            widget.corner_radius = p.radius.min(8).into();
            widget.expansion = 0.;
        }
        w.noninteractive.bg_fill = p.card;
        w.inactive.weak_bg_fill = match self {
            Self::Dark => rgb(0x223140),
            Self::Xp => rgb(0xfaf9f3),
            _ => C::WHITE,
        };
        w.inactive.bg_fill = w.inactive.weak_bg_fill;
        if self == Self::Xp {
            w.inactive.bg_stroke = Stroke::new(1.0_f32, rgb(0x416498));
            v.window_shadow = egui::epaint::Shadow::NONE;
        }
        for widget in [&mut w.hovered, &mut w.active, &mut w.open] {
            widget.bg_stroke = Stroke::new(1.0_f32, p.accent);
            widget.weak_bg_fill = p.tint;
            widget.bg_fill = p.tint;
            widget.fg_stroke = Stroke::new(1.6_f32, p.accent);
        }
        let mut style = egui::Style {
            visuals: v,
            ..Default::default()
        };
        style.spacing.item_spacing = vec2(9., 9.);
        style.spacing.button_padding = vec2(12., 6.);
        style.spacing.interact_size.y = 30.;
        style.spacing.window_margin = 16.into();
        for (name, font) in &mut style.text_styles {
            font.size = match name {
                egui::TextStyle::Heading => 21.,
                egui::TextStyle::Small => 13.,
                egui::TextStyle::Monospace => 14.,
                _ => 15.,
            };
        }
        // Always rebuild from a fresh style, including after a system light/dark change.
        ctx.all_styles_mut(|s| *s = style.clone());
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn theme_styles() {
        let ctx = egui::Context::default();
        for t in Theme::ALL.into_iter().cycle().take(8) {
            t.apply(&ctx);
            assert_eq!(ctx.style().visuals.panel_fill, t.colors().bg);
            assert_eq!(ctx.style().text_styles[&egui::TextStyle::Body].size, 15.);
        }
    }
}
