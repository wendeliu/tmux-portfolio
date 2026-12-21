use super::{
    rows, text,
    theme::{rgb, Palette},
    App, Language, Theme,
};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32 as C, FontId, Frame, Layout, Painter, Rect, RichText,
    Sense, Stroke, StrokeKind, Ui,
};
use serde_json::Value;

fn pages(lang: Language) -> [&'static str; 7] {
    [
        lang.pick("我的终端", "Terminals"),
        lang.pick("待审批", "Approvals"),
        lang.pick("Agent 接入", "Agents"),
        lang.pick("运行概览", "Overview"),
        lang.pick("历史与导出", "History & export"),
        lang.pick("策略管理", "Policies"),
        lang.pick("设置", "Settings"),
    ]
}

fn gradient(p: &Painter, r: Rect, top: C, bottom: C) {
    let mut mesh = egui::Mesh::default();
    for (pos, col) in [
        (r.left_top(), top),
        (r.right_top(), top),
        (r.right_bottom(), bottom),
        (r.left_bottom(), bottom),
    ] {
        mesh.colored_vertex(pos, col);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    p.add(mesh);
}

fn icon(p: &Painter, center: egui::Pos2, index: usize, c: C) {
    let stroke = Stroke::new(1.6_f32, c);
    let at = |x, y| center + vec2(x, y);
    let line = |a, b| {
        p.line_segment([a, b], stroke);
    };
    let ring = |x, y, r| {
        p.circle_stroke(at(x, y), r, stroke);
    };
    let rect = |w, h| {
        p.rect_stroke(
            Rect::from_center_size(center, vec2(w, h)),
            3.,
            stroke,
            StrokeKind::Inside,
        );
    };
    match index {
        0 => {
            rect(20., 17.);
            line(at(-5., -3.), at(-2., 0.));
            line(at(-2., 0.), at(-5., 3.));
            line(at(1., 3.), at(5., 3.));
        }
        1 => {
            ring(0., 0., 8.);
            line(at(-4., 0.), at(-1., 3.));
            line(at(-1., 3.), at(4., -3.));
        }
        2 => {
            rect(19., 13.);
            line(at(0., -7.), at(0., -10.));
            ring(-4., 0., 0.8);
            ring(4., 0., 0.8);
            line(at(-4., 9.), at(4., 9.));
        }
        3 => {
            for (x, y) in [(-6., 1.), (0., -7.), (6., -3.)] {
                p.rect_filled(Rect::from_min_max(at(x - 1.8, y), at(x + 1.8, 8.)), 1., c);
            }
        }
        4 => {
            ring(0., 0., 8.);
            line(at(0., -5.), center);
            line(center, at(4., 2.));
        }
        5 => {
            for (y, x) in [(-6., -3.), (0., 4.), (6., -1.)] {
                line(at(-9., y), at(x - 2., y));
                ring(x, y, 2.);
                line(at(x + 2., y), at(9., y));
            }
        }
        _ => {
            ring(0., 0., 7.);
            ring(0., 0., 2.2);
            for n in 0..8 {
                let v = egui::Vec2::angled(std::f32::consts::FRAC_PI_4 * n as f32);
                line(center + v * 7., center + v * 9.5);
            }
        }
    }
}

pub(super) fn card(p: Palette) -> Frame {
    Frame::new()
        .inner_margin(16)
        .corner_radius(p.radius)
        .fill(p.card)
        .stroke((1., p.line))
}

impl Theme {
    pub(super) fn primary(self, ui: &mut Ui, label: &str) -> egui::Response {
        let p = self.colors();
        let fg = if self == Theme::Dark { p.bg } else { C::WHITE };
        let fill = if self == Theme::Xp {
            rgb(0x358223)
        } else {
            p.primary
        };
        let response = ui.add(
            egui::Button::new(RichText::new(label).color(fg).strong())
                .fill(fill)
                .stroke((1., p.primary))
                .min_size(vec2(0., 34.)),
        );
        if self == Theme::Xp {
            let r = response.rect.shrink(2.);
            ui.painter()
                .line_segment([r.left_top(), r.right_top()], (1., rgb(0x9fdc70)));
            ui.painter()
                .line_segment([r.left_bottom(), r.right_bottom()], (1., rgb(0x155815)));
        }
        if response.hovered() {
            ui.painter()
                .rect_filled(response.rect, p.radius.min(8), C::from_white_alpha(28));
        }
        response
    }
}

impl App {
    pub(super) fn primary(&self, ui: &mut Ui, label: &str) -> egui::Response {
        self.theme.primary(ui, label)
    }

    pub(super) fn sidebar(&mut self, ctx: &egui::Context, state: &Value, narrow: bool) {
        let theme = self.theme;
        let p = theme.colors();
        let xp = theme == Theme::Xp;
        let width = if narrow { 68. } else { 192. };
        egui::SidePanel::left("navigation")
            .exact_width(width)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(p.side))
            .show(ctx, |ui| {
                let bounds = ui.max_rect();
                if xp {
                    gradient(ui.painter(), bounds, rgb(0x7899e6), rgb(0x5376c6));
                }
                ui.painter()
                    .vline(bounds.right() - 0.5, bounds.y_range(), (1., p.line));
                let (brand, _) = ui.allocate_exact_size(vec2(width, 74.), Sense::hover());
                let mark = pos2(brand.left() + 34., brand.center().y);
                let logo = Rect::from_center_size(mark, vec2(34., 34.));
                let b = ui.painter();
                b.rect_filled(
                    logo,
                    if xp { 4 } else { 9 },
                    if xp { rgb(0x1449b4) } else { p.primary },
                );
                icon(
                    b,
                    mark,
                    0,
                    if theme == Theme::Dark {
                        p.side
                    } else {
                        C::WHITE
                    },
                );
                if !narrow {
                    b.text(
                        mark + vec2(25., -1.),
                        Align2::LEFT_CENTER,
                        crate::NAME,
                        FontId::proportional(17.),
                        if xp { C::WHITE } else { p.ink },
                    );
                }
                ui.add_space(6.);
                for (idx, title) in pages(self.lang)[..6].iter().enumerate() {
                    if idx == 3 {
                        ui.add_space(6.);
                        let (r, _) = ui.allocate_exact_size(vec2(width, 1.), Sense::hover());
                        ui.painter().hline(
                            r.shrink2(vec2(18., 0.)).x_range(),
                            r.center().y,
                            (1., p.line),
                        );
                        ui.add_space(6.);
                    }
                    let count = if idx == 1 {
                        rows(&state["pending"]).len()
                    } else {
                        0
                    };
                    if self.nav(ui, idx, title, count, narrow).clicked() {
                        self.page = idx;
                        self.message.clear();
                        if let Err(e) = self.console.enter(idx) {
                            self.message = self.lang.error(&e);
                        }
                    }
                }
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    ui.add_space(12.);
                    if !narrow {
                        ui.horizontal(|ui| {
                            ui.add_space(16.);
                            ui.colored_label(
                                if xp { C::WHITE } else { p.muted },
                                format!("{}  v{}", crate::NAME, env!("CARGO_PKG_VERSION")),
                            );
                        });
                    }
                    if self.nav(ui, 6, pages(self.lang)[6], 0, narrow).clicked() {
                        self.page = 6;
                        self.message.clear();
                        if let Err(e) = self.console.enter(6) {
                            self.message = self.lang.error(&e);
                        }
                    }
                });
            });
    }

    fn nav(
        &self,
        ui: &mut Ui,
        idx: usize,
        title: &str,
        count: usize,
        narrow: bool,
    ) -> egui::Response {
        let p = self.theme.colors();
        let selected = self.page == idx;
        let xp = self.theme == Theme::Xp;
        let mac = self.theme == Theme::Mac;
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 39.), Sense::hover());
        let r = row.shrink2(vec2(12., 0.));
        let resp = ui
            .interact(r, ui.id().with(idx), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let b = ui.painter();
        let fg = if selected && (mac || xp) {
            C::WHITE
        } else if xp || selected {
            p.accent
        } else if resp.hovered() {
            p.ink
        } else {
            p.muted
        };
        if xp {
            gradient(
                b,
                r,
                if selected {
                    rgb(0x367dd5)
                } else if resp.hovered() {
                    C::WHITE
                } else {
                    rgb(0xe4edff)
                },
                if selected {
                    rgb(0x003d9a)
                } else {
                    rgb(0xd7e4ff)
                },
            );
            b.rect_stroke(
                r,
                2.,
                (1., if selected { p.accent } else { C::WHITE }),
                StrokeKind::Inside,
            );
        } else if selected || resp.hovered() {
            b.rect_filled(
                r,
                8,
                if selected && mac {
                    p.primary
                } else if selected {
                    p.tint
                } else {
                    p.bg
                },
            );
        }
        icon(b, pos2(r.left() + 22., r.center().y), idx, fg);
        if !narrow {
            b.text(
                pos2(r.left() + 44., r.center().y - 1.),
                Align2::LEFT_CENTER,
                title,
                FontId::proportional(15.),
                fg,
            );
        }
        if count > 0 {
            let center = if narrow {
                r.right_top() + vec2(-5., 5.)
            } else {
                r.right_center() - vec2(18., 0.)
            };
            b.circle_filled(center, if narrow { 5. } else { 11. }, rgb(0xc83a4e));
            if !narrow {
                b.text(
                    center,
                    Align2::CENTER_CENTER,
                    count.to_string(),
                    FontId::proportional(12.),
                    C::WHITE,
                );
            }
        }
        if narrow {
            resp.on_hover_text(title.to_string())
        } else {
            resp
        }
    }

    pub(super) fn toolbar(&mut self, ctx: &egui::Context) {
        let p = self.theme.colors();
        let xp = self.theme == Theme::Xp;
        egui::TopBottomPanel::top("toolbar")
            .exact_height(74.)
            .show_separator_line(false)
            .frame(Frame::new().fill(if self.theme == Theme::Mac {
                rgb(0xfafafa)
            } else {
                p.bg
            }))
            .show(ctx, |ui| {
                let r = ui.max_rect();
                if xp {
                    gradient(ui.painter(), r, rgb(0x3c98ff), rgb(0x033ccc));
                    ui.painter()
                        .hline(r.x_range(), r.top() + 1., (2., rgb(0x97caff)));
                }
                ui.painter()
                    .hline(r.x_range(), r.bottom() - 0.5, (1., p.line));
                ui.horizontal_centered(|ui| {
                    ui.add_space(23.);
                    ui.label(
                        RichText::new(pages(self.lang)[self.page])
                            .size(22.)
                            .strong()
                            .color(if xp { C::WHITE } else { p.ink }),
                    );
                });
            });
    }

    pub(super) fn footer(&self, ctx: &egui::Context, state: &Value) {
        let lang = self.lang;
        let p = self.theme.colors();
        let url = text(&state["url"]);
        egui::TopBottomPanel::bottom("status")
            .exact_height(43.)
            .show_separator_line(false)
            .frame(Frame::new().fill(p.card))
            .show(ctx, |ui| {
                let r = ui.max_rect();
                ui.painter().hline(r.x_range(), r.top(), (1., p.line));
                ui.horizontal_centered(|ui| {
                    ui.add_space(22.);
                    let (dot, _) = ui.allocate_exact_size(vec2(8., 8.), Sense::hover());
                    ui.painter().circle_filled(
                        dot.center(),
                        4.,
                        if url.is_empty() {
                            ui.visuals().error_fg_color
                        } else {
                            rgb(0x23ae76)
                        },
                    );
                    if url.is_empty() {
                        ui.label(lang.pick("服务未连接", "Service offline"));
                        return;
                    }
                    ui.label(lang.pick("服务在线", "Online"));
                    if ui
                        .add(
                            egui::Label::new(
                                RichText::new(url).size(13.).monospace().color(p.muted),
                            )
                            .sense(Sense::click()),
                        )
                        .on_hover_text(lang.pick("复制 MCP 地址", "Copy MCP URL"))
                        .clicked()
                    {
                        ctx.copy_text(url.to_owned());
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_space(22.);
                        ui.colored_label(
                            p.muted,
                            match text(&state["reviewMode"]) {
                                _ if state["aiEnabled"] == true => {
                                    lang.pick("AI 审核已启用", "AI review enabled")
                                }
                                "manual" => lang.pick("人工审批", "Manual review"),
                                "semi" => lang.pick("半自动审批", "Assisted review"),
                                "auto" => lang.pick("自动审批", "Auto review"),
                                _ => lang.pick("本机", "Local"),
                            },
                        );
                    });
                });
            });
    }
}

// A small vector illustration for the empty list, never a terminal renderer.
pub(super) fn empty(ui: &mut Ui, theme: Theme, index: usize, title: &str, hint: &str) {
    let p = theme.colors();
    let h = ui.available_height().clamp(210., 480.);
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let b = ui.painter();
    let o = area.center() - vec2(0., 37.);
    let at = |x, y| o + vec2(x, y);
    for i in -10i32..=10 {
        for j in -4i32..=4 {
            if i.abs() + j.abs() < 13 {
                b.circle_filled(at(i as f32 * 15., j as f32 * 15.), 1.15, p.line);
            }
        }
    }
    let screen = Rect::from_center_size(o, vec2(130., 88.));
    let radius = p.radius.min(10);
    b.rect_filled(screen.translate(vec2(8., 8.)), radius, p.tint);
    b.rect(screen, radius, p.card, (1.5, p.line), StrokeKind::Inside);
    let bar = Rect::from_min_size(screen.min, vec2(screen.width(), 21.));
    if theme == Theme::Xp {
        gradient(b, bar, rgb(0x5aa2ff), rgb(0x0754db));
        for i in 0..3 {
            b.rect_filled(
                Rect::from_center_size(
                    bar.right_center() - vec2(11. + i as f32 * 16., 0.),
                    vec2(12., 12.),
                ),
                2.,
                if i == 0 { rgb(0xe9613a) } else { rgb(0xa4c8ff) },
            );
        }
    } else {
        b.hline(bar.x_range(), bar.bottom(), (1., p.line));
        for (i, c) in [0xff605c, 0xffbd44, 0x27c840].into_iter().enumerate() {
            b.circle_filled(
                bar.left_center() + vec2(13. + 11. * i as f32, 0.),
                3.2,
                if theme == Theme::Mac {
                    rgb(c)
                } else if i == 0 {
                    p.accent
                } else {
                    p.line
                },
            );
        }
    }
    if index == 0 {
        for (a, z) in [
            ((-45., 0.), (-35., 10.)),
            ((-35., 10.), (-45., 20.)),
            ((-24., 20.), (-4., 20.)),
        ] {
            b.line_segment([at(a.0, a.1), at(z.0, z.1)], (3.5, p.accent));
        }
        b.vline(o.x + 17., o.y - 11.0..=o.y + 33., (1., p.line));
        for i in 0..3 {
            b.line_segment(
                [
                    at(29., i as f32 * 10.),
                    at(if i == 2 { 42. } else { 51. }, i as f32 * 10.),
                ],
                (3., p.line),
            );
        }
    } else {
        icon(b, at(0., 10.), index, p.accent);
    }
    b.text(
        at(0., 87.),
        Align2::CENTER_CENTER,
        title,
        FontId::proportional(20.),
        p.ink,
    );
    b.text(
        at(0., 121.),
        Align2::CENTER_CENTER,
        hint,
        FontId::proportional(14.),
        p.muted,
    );
}
