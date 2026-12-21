use super::*;
use egui::{pos2, Align2, FontId, Rect, Sense, Stroke};
use std::f32::consts::TAU;

impl Console {
    pub(in crate::ui) fn overview(
        &mut self,
        ui: &mut Ui,
        lang: Language,
        theme: Theme,
    ) -> Result<()> {
        let p = theme.colors();
        let mut refresh = false;
        let mut backup = false;
        ui.horizontal_wrapped(|ui| {
            refresh = theme
                .primary(ui, lang.pick("刷新指标", "Refresh metrics"))
                .clicked();
            backup = ui
                .button(lang.pick("验证并备份数据库", "Verify and back up database"))
                .clicked();
            ui.separator();
            ui.colored_label(p.muted, lang.pick("系统负载", "System load"));
            let load = text(&self.stats["loadAverage"])
                .split_whitespace()
                .take(3)
                .collect::<Vec<_>>()
                .join("   ");
            ui.monospace(load);
        });
        if backup {
            self.sim_result = request(Admin::Backup)?;
            refresh = true;
        }
        if refresh {
            self.enter(3)?;
        }
        if self.sim_result["path"].is_string() {
            ui.colored_label(
                p.accent,
                ui_format!(
                    lang,
                    "备份已校验  {}",
                    "Backup verified  {}",
                    text(&self.sim_result["path"])
                ),
            );
        }

        panel(ui, p, |ui| {
            let pending = tone(ui, "pending");
            let approved = tone(ui, "approved");
            let rejected = tone(ui, "rejected");
            ui.columns(7, |cols| {
                for (col, (name, key, color)) in cols.iter_mut().zip([
                    (
                        lang.pick("活动终端", "Active"),
                        "activeSessionCount",
                        p.accent,
                    ),
                    (
                        lang.pick("待审批", "Approvals"),
                        "pendingApprovalCount",
                        pending,
                    ),
                    (lang.pick("传输中", "Transfers"), "activeTransfers", p.ink),
                    (lang.pick("今日命令", "Today"), "todayCommandCount", p.ink),
                    (lang.pick("已通过", "Approved"), "todayApproved", approved),
                    (lang.pick("已拒绝", "Rejected"), "todayRejected", rejected),
                    (lang.pick("审批过期", "Expired"), "todayTimeout", p.muted),
                ]) {
                    col.vertical_centered(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.;
                        ui.label(RichText::new(name).size(13.).color(p.muted));
                        let value = self.stats[key].as_u64();
                        let color = if value == Some(0) { p.muted } else { color };
                        ui.label(
                            RichText::new(value.map_or_else(|| "—".into(), |v| v.to_string()))
                                .size(26.)
                                .color(color),
                        );
                    });
                }
                for col in &cols[1..] {
                    let r = col.min_rect().shrink(5.);
                    col.painter()
                        .vline(col.min_rect().left() - 4.5, r.y_range(), (1., p.line));
                }
            });
        });

        ui.columns(2, |cols| {
            panel(&mut cols[0], p, |ui| {
                title(ui, lang.pick("风险分布", "Risk distribution"));
                risk_chart(ui, &self.stats, lang, p);
            });
            panel(&mut cols[1], p, |ui| {
                title(ui, lang.pick("近七日命令", "Commands · last 7 days"));
                daily_chart(ui, &self.stats["daily"], lang, p);
            });
        });

        let mut sections = [
            lang.pick("近 24 小时", "Last 24 hours"),
            lang.pick("网络计数", "Network counters"),
            lang.pick("工作区与终端健康检查", "Workspace and terminal health"),
        ]
        .map(|name| {
            (
                name,
                egui::collapsing_header::CollapsingState::load_with_default_open(
                    ui.ctx(),
                    ui.make_persistent_id(name),
                    false,
                ),
            )
        });
        ui.horizontal_wrapped(|ui| {
            for (name, state) in &mut sections {
                let arrow = if state.is_open() { "▼" } else { "▶" };
                if ui
                    .button(RichText::new(format!("{arrow}  {name}")).size(14.))
                    .clicked()
                {
                    state.toggle(ui);
                }
            }
        });
        for (i, (name, mut state)) in sections.into_iter().enumerate() {
            state.show_body_unindented(ui, |ui| {
                panel(ui, p, |ui| {
                    title(ui, name);
                    match i {
                        0 => hourly_chart(ui, &self.stats["hourly"], lang, p),
                        1 => {
                            ui.monospace(text(&self.stats["network"]));
                        }
                        _ => show(ui, &self.health),
                    }
                })
            });
        }
        panel(ui, p, |ui| {
            title(ui, lang.pick("最近命令", "Recent commands"));
            let commands = rows(&self.stats["recentCommands"]);
            if commands.is_empty() {
                ui.colored_label(p.muted, lang.pick("暂无命令记录", "No commands recorded"));
            }
            for row in commands {
                ui.separator();
                ui.horizontal(|ui| command_summary(ui, row));
            }
        });
        Ok(())
    }
}

fn risk_chart(ui: &mut Ui, stats: &Value, lang: Language, p: Palette) {
    let distribution = &stats["riskDistribution"];
    let mut levels = vec!["low", "medium", "high", "critical"];
    if let Some(map) = distribution.as_object() {
        for key in map.keys() {
            if !levels.contains(&key.as_str()) {
                levels.push(key);
            }
        }
    }
    let total = stats["commandCount"].as_u64().unwrap_or_default();
    let (area, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), (levels.len() as f32 * 29.).max(132.)),
        Sense::hover(),
    );
    let b = ui.painter();
    let center = pos2(area.left() + area.width() * 0.24, area.center().y);
    let radius = (area.width() * 0.18).min(54.);
    let thickness = 12.;
    if total == 0 {
        b.circle_stroke(center, radius - thickness * 0.5, (thickness, p.line));
    }
    let mut angle = -TAU / 4.;
    for (index, key) in levels.iter().enumerate() {
        let count = distribution[key].as_u64().unwrap_or_default();
        let color = tone(ui, key);
        if count > 0 && total > 0 {
            let arc = TAU * count as f32 / total as f32;
            let steps = (arc * 20.).ceil() as usize;
            let points = (0..=steps)
                .map(|i| {
                    center + egui::Vec2::angled(angle + arc * i as f32 / steps as f32) * radius
                })
                .collect();
            b.add(egui::Shape::line(points, Stroke::new(thickness, color)));
            angle += arc;
        }
        let dot = pos2(
            area.center().x + 6.,
            area.center().y + (index as f32 - (levels.len() - 1) as f32 * 0.5) * 29.,
        );
        b.circle_filled(dot, 4., color);
        b.text(
            dot + vec2(13., 0.),
            Align2::LEFT_CENTER,
            label(key, lang),
            FontId::proportional(14.),
            p.muted,
        );
        b.text(
            pos2(area.right() - 4., dot.y),
            Align2::RIGHT_CENTER,
            count,
            FontId::proportional(15.),
            p.ink,
        );
    }
    b.text(
        center - vec2(0., 9.),
        Align2::CENTER_CENTER,
        total,
        FontId::proportional(24.),
        p.ink,
    );
    b.text(
        center + vec2(0., 15.),
        Align2::CENTER_CENTER,
        lang.pick("累计命令", "Total"),
        FontId::proportional(12.),
        p.muted,
    );
}

fn daily_chart(ui: &mut Ui, data: &Value, lang: Language, p: Palette) {
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 132.), Sense::hover());
    let b = ui.painter();
    let today = chrono::Local::now().date_naive();
    let dates = (0..7)
        .rev()
        .map(|i| (today - chrono::Duration::days(i)).to_string())
        .collect::<Vec<_>>();
    let max = dates
        .iter()
        .filter_map(|day| data[day].as_u64())
        .max()
        .unwrap_or(0);
    let step = area.width() / dates.len() as f32;
    let baseline = area.bottom() - 25.;
    let grid_lines = if max == 0 { 0 } else { 3 };
    for i in 0..=grid_lines {
        b.hline(area.x_range(), baseline - i as f32 * 27., (1., p.line));
    }
    if max == 0 {
        b.text(
            area.center() - vec2(0., 12.),
            Align2::CENTER_CENTER,
            lang.pick("暂无数据", "No data"),
            FontId::proportional(14.),
            p.muted,
        );
    }
    for (i, date) in dates.iter().enumerate() {
        let x = area.left() + (i as f32 + 0.5) * step;
        let day = date.get(5..).unwrap_or(date);
        b.text(
            pos2(x, baseline + 15.),
            Align2::CENTER_CENTER,
            day,
            FontId::proportional(12.),
            p.muted,
        );
        if let Some(count) = data[date].as_u64() {
            let height = 81. * count as f32 / max.max(1) as f32;
            let half = (step * 0.24).min(22.);
            let bar =
                Rect::from_min_max(pos2(x - half, baseline - height), pos2(x + half, baseline));
            b.rect_filled(
                bar,
                egui::CornerRadius {
                    nw: 4,
                    ne: 4,
                    ..Default::default()
                },
                p.accent,
            );
            let number = b.layout_no_wrap(count.to_string(), FontId::proportional(13.), p.ink);
            let rect = Align2::CENTER_BOTTOM.anchor_size(pos2(x, bar.top() - 3.), number.size());
            b.rect_filled(rect.expand(1.), 2, p.card);
            b.galley(rect.min, number, p.ink);
        }
    }
}

fn hourly_chart(ui: &mut Ui, data: &Value, lang: Language, p: Palette) {
    let Some(entries) = data.as_object().filter(|e| !e.is_empty()) else {
        ui.colored_label(p.muted, lang.pick("暂无数据", "No data"));
        return;
    };
    let max = entries
        .values()
        .filter_map(Value::as_u64)
        .max()
        .unwrap_or(1)
        .max(1);
    for (k, v) in entries {
        ui.horizontal(|ui| {
            ui.monospace(k);
            ui.add(
                egui::ProgressBar::new(v.as_u64().unwrap_or(0) as f32 / max as f32)
                    .desired_width(ui.available_width() - 68.)
                    .desired_height(8.)
                    .fill(p.accent),
            );
            ui.label(v.to_string());
        });
    }
}
