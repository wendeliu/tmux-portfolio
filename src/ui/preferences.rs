use super::{chrome, egui, request, Admin, App, Language, RichText, Theme};
use egui::{vec2, Rect, StrokeKind, Ui};

fn prompt(url: &str, lang: Language) -> String {
    if lang == Language::En {
        return format!(
            r#"Use the installed tmux-portfolio Skill to connect to the local Streamable HTTP MCP service at {url}. Request a dedicated terminal for this task. First call relay.help and relay.status to check tools and access. Use the canonical absolute path of the current project on the server as workspace. If unsure, ask me for the path first. Replace <project-path> with that path and call shell.open exactly once with {{"workspace":"<project-path>","purpose":"Create a dedicated terminal for this task","reuse":false}}. Keep the same MCP session and poll relay.status with the returned requestId while approval is pending. Do not submit duplicate requests. After approval, verify ownership with shell.list_sessions and report the sessionId, alias and workspace. Wait for my instructions before running any commands. If MCP is not configured, tell me which URL to configure. If the request is rejected, expires or fails, stop and explain why."#
        );
    }
    format!(
        r#"请使用已安装的 tmux-portfolio Skill，连接本机 Streamable HTTP MCP 服务 {url}，为本次工作申请一个新的独立终端。先调用 relay.help 和 relay.status 核对工具与接入状态，将服务器上当前项目目录的规范绝对路径填入 workspace。若无法确定，请先向我询问路径。替换下方的 <项目路径> 后调用一次 shell.open，参数为 {{"workspace":"<项目路径>","purpose":"为本次工作创建独立终端","reuse":false}}。保留同一个 MCP 逻辑连接，用返回的 requestId 轮询 relay.status，等待审批结果，不要重复创建。获批后用 shell.list_sessions 核实归属，告诉我 sessionId、别名和工作区，先不要执行其他命令。若未配置此 MCP 服务，请告知我需要配置的地址。若被拒绝、过期或失败，请停止并说明原因。"#
    )
}

fn agent_actions(ui: &mut Ui, url: &str, open: &mut bool, lang: Language) -> Option<&'static str> {
    let mut notice = None;
    ui.horizontal_wrapped(|ui| {
        if ui
            .button(lang.pick("安装 Skill", "Install Skill"))
            .clicked()
        {
            *open = true;
        }
        if ui
            .add_enabled(
                !url.is_empty(),
                egui::Button::new(lang.pick("复制提示词", "Copy prompt")),
            )
            .on_hover_text(lang.pick(
                "发给 Agent，申请创建一个新终端",
                "Send this to your agent to request a new terminal",
            ))
            .clicked()
        {
            ui.ctx().copy_text(prompt(url, lang));
            notice = Some(lang.pick(
                "已复制提示词，粘贴给 Agent 后等待创建申请。",
                "Prompt copied. Paste it into your agent chat to request a terminal.",
            ));
        }
        if ui
            .add_enabled(
                !url.is_empty(),
                egui::Button::new(lang.pick("复制 MCP 地址", "Copy MCP URL")),
            )
            .clicked()
        {
            ui.ctx().copy_text(url.to_owned());
            notice = Some(lang.pick("已复制 MCP 地址", "MCP URL copied"));
        }
    });
    notice
}

impl App {
    pub(super) fn preferences(&mut self, ui: &mut Ui, url: &str) {
        let lang = self.lang;
        let p = self.theme.colors();
        self.service_settings(ui);
        chrome::card(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(lang.pick("Agent 连接", "Agent connection")).size(18.).strong());
                if !url.is_empty() {
                    ui.monospace(url);
                } else {
                    ui.colored_label(ui.visuals().warn_fg_color, lang.pick("服务未连接，暂时无法复制提示词", "Connect to the service to copy the prompt."));
                }
            });
            ui.colored_label(
                p.muted,
                lang.pick("安装后把提示词发给 Agent，让它通过 MCP 申请新终端。获批后自动创建。", "After installation, send the prompt to your agent. The terminal opens after approval."),
            );
            if let Some(notice) = agent_actions(ui, url, &mut self.installer.open,lang) {
                self.message = notice.into();
            }
        });
        chrome::card(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(lang.pick("外观", "Appearance"))
                        .size(18.)
                        .strong(),
                );
                ui.add_space(18.);
                ui.label("语言 / Language");
                let mut next = lang;
                ui.selectable_value(&mut next, Language::Zh, "简体中文");
                ui.selectable_value(&mut next, Language::En, "English");
                if next != lang {
                    self.lang = next;
                    self.message.clear();
                    self.console.clear_notices();
                    self.installer.dismiss();
                    if let Err(e) = request(Admin::Appearance {
                        language: Some(next),
                        theme: None,
                    }) {
                        self.message = ui_format!(
                            next,
                            "语言已切换，无法保存偏好  {e:#}",
                            "Language changed but the preference could not be saved  {e:#}"
                        );
                    }
                    ui.ctx().request_repaint();
                }
            });
            let current = self.theme;
            ui.columns(4, |cols| {
                for (col, t) in cols.iter_mut().zip(Theme::ALL) {
                    let tp = t.colors();
                    let (r, resp) = col.allocate_exact_size(
                        vec2(col.available_width(), 86.),
                        egui::Sense::click(),
                    );
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                    let b = col.painter();
                    let chosen = t == current;
                    let line = if chosen || resp.hovered() || resp.has_focus() {
                        p.accent
                    } else {
                        p.line
                    };
                    b.rect(
                        r,
                        p.radius.min(8),
                        if chosen { p.tint } else { p.bg },
                        (if chosen { 2. } else { 1. }, line),
                        StrokeKind::Inside,
                    );
                    let demo =
                        Rect::from_min_size(r.min + vec2(10., 9.), vec2(r.width() - 20., 44.));
                    b.rect_filled(demo, 4, tp.bg);
                    let w = demo.width() * 0.31;
                    let part = |x, y, width, height, color| {
                        b.rect_filled(
                            Rect::from_min_size(demo.min + vec2(x, y), vec2(width, height)),
                            2,
                            color,
                        );
                    };
                    part(
                        0.,
                        0.,
                        w,
                        44.,
                        if t == Theme::Xp {
                            super::theme::rgb(0x7795da)
                        } else {
                            tp.side
                        },
                    );
                    part(4., 7., w - 8., 7., tp.primary);
                    part(4., 20., w - 12., 3., tp.line);
                    part(4., 29., w - 16., 3., tp.line);
                    if t == Theme::Xp {
                        part(w, 0., demo.width() - w, 10., tp.accent);
                    }
                    part(w + 6., 14., demo.width() - w - 12., 23., tp.card);
                    part(w + 11., 20., (demo.width() - w) * 0.45, 3., tp.muted);
                    part(w + 11., 28., (demo.width() - w) * 0.29, 4., tp.primary);
                    b.rect_stroke(demo, 4, (1., tp.line), StrokeKind::Inside);
                    b.text(
                        r.center_bottom() - vec2(0., 17.),
                        egui::Align2::CENTER_CENTER,
                        t.label(lang),
                        egui::FontId::proportional(14.),
                        if chosen { p.accent } else { p.ink },
                    );
                    if resp.clicked() && !chosen {
                        self.theme = t;
                        t.apply(col.ctx());
                        if let Err(e) = request(Admin::Appearance {
                            theme: Some(t),
                            language: None,
                        }) {
                            self.message = ui_format!(
                                lang,
                                "主题已切换，无法保存偏好  {e:#}",
                                "Theme applied but the preference could not be saved  {e:#}"
                            );
                        }
                    }
                }
            });
        });
        chrome::card(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            match self.console.ai_settings(ui, lang) {
                Ok(true) => {
                    self.page = 4;
                    if let Err(e) = self.console.open_ai_history() {
                        self.message = self.lang.error(&e);
                    }
                }
                Ok(false) => {}
                Err(e) => self.message = self.lang.error(&e),
            }
        });
        #[cfg(target_os = "linux")]
        self.trusted_program(ui);
        if let Some(path) = self.state["configPath"].as_str() {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(p.muted, lang.pick("配置文件", "Settings file"));
                ui.add(
                    egui::Label::new(egui::RichText::new(path).monospace())
                        .wrap()
                        .selectable(true),
                );
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, OutputCommand, PointerButton, RawInput, Shape};
    #[test]
    fn prompt_copies_live_endpoint_and_requests_one_terminal() {
        for lang in [Language::Zh, Language::En] {
            let ctx = egui::Context::default();
            let mut open = false;
            let url = "http://127.0.0.1:45678/api/mcp";
            let mut frame = |events| {
                ctx.run(
                    RawInput {
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            agent_actions(ui, url, &mut open, lang);
                        });
                    },
                )
            };
            let output = frame(vec![]);
            let pos = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == lang.pick("复制提示词", "Copy prompt") => {
                        Some(t.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .unwrap();
            let mut copied = Vec::new();
            for pressed in [true, false] {
                let out = frame(vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ]);
                for command in out.platform_output.commands {
                    if let OutputCommand::CopyText(v) = command {
                        copied.push(v)
                    }
                }
            }
            assert!(!open);
            assert_eq!(copied.len(), 1);
            for part in [
                url,
                "tmux-portfolio Skill",
                "shell.open",
                r#""reuse":false"#,
                r#""workspace":"#,
                lang.pick("规范绝对路径", "canonical absolute path"),
                "relay.status",
                lang.pick("等待审批结果", "approval is pending"),
            ] {
                assert!(copied[0].contains(part));
            }
        }
    }
}
