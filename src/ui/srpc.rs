use super::{chrome, App, Language, Theme};
use crate::srpc::incoming::{Inbox, Request};
use crate::srpc::{Connection, Identity, Stage, Status};
use eframe::egui::{self, RichText};
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct Panel {
    inbox: Option<Inbox>,
    requests: Vec<Request>,
    error: String,
    db: Option<PathBuf>,
    path: String,
    session: Option<Connection>,
    verified: bool,
}

impl App {
    pub(super) fn trusted_program(&mut self, ui: &mut egui::Ui) {
        self.srpc.manage_trust(ui, self.lang);
        self.srpc.application_sessions(ui, self.lang, self.theme);
        chrome::card(self.theme.colors()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(self.lang.pick("S-RPC · 受信任程序", "S-RPC · Trusted program")).size(18.).strong());
            ui.label(self.lang.pick(
                "授权后，程序可直接读写本次 SSH 登录。关闭管理窗口将断开传输。",
                "Once authorized, the program can read and write this SSH stream. Closing the management window disconnects it.",
            ));
            if self.srpc.session.is_some() {
                self.srpc.manual_session(ui, self.lang);
                return;
            }
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.srpc.path).desired_width((ui.available_width()-210.).max(160.)).hint_text(self.lang.pick("S-RPC 程序绝对路径", "Absolute S-RPC executable path")));
                if ui.button(self.lang.pick("选择程序", "Browse")).clicked() {
                    match std::process::Command::new("/usr/bin/zenity").args(["--file-selection","--title","S-RPC"]).output() {
                        Ok(out) if out.status.success() => self.srpc.path = String::from_utf8_lossy(&out.stdout).trim_end().to_string(),
                        Err(_) => self.message = self.lang.pick("请手动输入路径","Enter the path manually").into(),
                        _ => {}
                    }
                }
                if ui.add_enabled(self.srpc.db.is_some() && !self.srpc.path.is_empty(),egui::Button::new(self.lang.pick("打开登录终端","Open login terminal"))).clicked() {
                    self.srpc.start(self.srpc.path.clone().into(), None);
                }
            });
        });
    }
}

impl Panel {
    pub(super) fn new(url: &str) -> Self {
        let mut panel = Self::default();
        match crate::local::data() {
            Ok(data) => panel.db = Some(data.join("state.sqlite3")),
            Err(err) => panel.error = err.to_string(),
        }
        let port = reqwest::Url::parse(url)
            .ok()
            .and_then(|u| u.port_or_known_default());
        if let Some(port) = port {
            match Inbox::listen(port) {
                Ok(inbox) => panel.inbox = Some(inbox),
                Err(err) => panel.error = err.to_string(),
            }
        }
        panel
    }

    pub(super) fn has_sessions(&self) -> bool {
        self.session.is_some() || !self.requests.is_empty()
    }

    fn start(&mut self, path: PathBuf, previous: Option<String>) {
        if let Some(db) = self.db.clone() {
            self.verified = false;
            self.session = Some(Connection::start(db, path, previous));
        }
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context, lang: Language) {
        let Some(inbox) = &mut self.inbox else { return };
        // Keep recent completed requests visible after their workers exit.
        // Older attempts remain searchable by session ID in the audit log.
        let mut finished = self
            .requests
            .iter()
            .filter(|r| r.status.borrow().stage.finished())
            .count();
        self.requests.retain(|r| {
            if finished > 8 && r.status.borrow().stage.finished() {
                finished -= 1;
                return false;
            }
            true
        });
        while let Some(request) = inbox.next_request() {
            if request.pending() {
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                    egui::UserAttentionType::Informational,
                ));
            }
            self.requests.push(request);
        }
        let Some(r) = self.requests.iter_mut().find(|r| r.pending()) else {
            return;
        };
        egui::Window::new(lang.pick("S-RPC · 申请登录终端", "S-RPC · Login request"))
            .collapsible(false)
            .resizable(false)
            .default_width(490.)
            .anchor(egui::Align2::CENTER_CENTER, [0., 0.])
            .show(ctx, |ui| {
                ui.label(lang.pick("以下程序申请专用登录终端。用 srpc-ssh 登录后，在该程序点击「已连接」交接终端。", "This application requests a dedicated terminal. Log in with srpc-ssh, then click Connected in the application to hand it over."));
                ui.monospace(r.identity.path.display().to_string());
                ui.monospace(format!("SHA-256  {}", r.digest));
                ui.label(lang.pick("加入信任后，同一路径和指纹的程序可免审批创建新终端。可在设置中移除信任。", "Trust skips approval for future terminals with this exact path and digest. Revoke in Settings."));
                if !self.error.is_empty() { ui.label(&self.error); }
                ui.horizontal_wrapped(|ui| {
                    if ui.button(lang.pick("拒绝","Deny")).clicked() {
                        r.decide(false);
                    }
                    if ui.button(lang.pick("仅本次允许","Allow once")).clicked() {
                        r.decide(true);
                    }
                    if ui.button(lang.pick("允许并加入信任","Allow and trust")).clicked() {
                        if let Err(e) = inbox.remember(r) {
                            self.error = e.to_string();
                        }
                    }
                });
            });
    }

    fn manage_trust(&mut self, ui: &mut egui::Ui, lang: Language) {
        if !self.error.is_empty() {
            ui.label(format!("S-RPC · {}", self.error));
        }
        let Some(inbox) = &mut self.inbox else { return };
        ui.heading(lang.pick("S-RPC · 应用申请", "S-RPC · Application requests"));
        if inbox.trust.paths().next().is_none() {
            ui.label(lang.pick(
                "可在 TraceQt 输入本机 MCP 地址，申请专用登录终端。",
                "Enter this local MCP URL in TraceQt to request a dedicated login.",
            ));
        }
        for path in inbox.trust.paths().cloned().collect::<Vec<_>>() {
            ui.push_id(&path, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.monospace(path.display().to_string());
                    if ui.button(lang.pick("移除信任", "Remove trust")).clicked() {
                        if let Err(e) = inbox.forget(&path) {
                            self.error = e.to_string();
                        }
                    }
                });
            });
        }
    }

    pub(super) fn terminals(&mut self, ui: &mut egui::Ui, lang: Language, theme: Theme) {
        if !self.has_sessions() {
            return;
        }
        ui.heading(lang.pick("S-RPC 终端", "S-RPC terminals"));
        if self.session.is_some() {
            chrome::card(theme.colors()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.manual_session(ui, lang);
            });
        }
        self.application_sessions(ui, lang, theme);
    }

    fn application_sessions(&mut self, ui: &mut egui::Ui, lang: Language, theme: Theme) {
        let can_reconnect = self.db.is_some()
            && self
                .session
                .as_ref()
                .is_none_or(|s| s.status.borrow().stage.finished());
        let mut reconnect = None;
        for request in self.requests.iter_mut().rev() {
            let status = request.status.borrow().clone();
            let id = request.identity.id.clone();
            ui.push_id(id, |ui| {
                chrome::card(theme.colors()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    session_status(ui, lang, &request.identity, &status);
                    if status.stage.finished() {
                        if reconnect_button(ui, lang, status.stage, can_reconnect) {
                            reconnect = Some(request.identity.clone());
                        }
                    } else if ui.button(lang.pick("结束登录", "End login")).clicked() {
                        request.cancel();
                    }
                });
            });
        }
        if let Some(identity) = reconnect {
            self.start(identity.path, Some(identity.id));
        }
    }

    fn manual_session(&mut self, ui: &mut egui::Ui, lang: Language) {
        let Some(session) = &mut self.session else {
            return;
        };
        let status = session.status.borrow().clone();
        session_status(ui, lang, &session.identity, &status);
        match status.stage {
            Stage::Login => {
                ui.label(lang.pick(
                    "用 srpc-ssh 登录目标机并准备远端程序，再按 Ctrl+b、d 分离。",
                    "Log in with srpc-ssh, prepare the remote peer, then detach with Ctrl+b, d.",
                ));
            }
            Stage::Ready => {
                ui.checkbox(
                    &mut self.verified,
                    lang.pick(
                        "已核对指纹并信任此程序",
                        "I verified the digest and trust this program",
                    ),
                );
                if ui
                    .add_enabled(
                        self.verified,
                        egui::Button::new(lang.pick("仅授权这一次", "Authorize once")),
                    )
                    .clicked()
                {
                    session.approve();
                    self.verified = false;
                }
            }
            _ => {}
        }
        let mut reconnect = None;
        let mut dismiss = false;
        ui.horizontal_wrapped(|ui| {
            if status.stage.finished() {
                if reconnect_button(ui, lang, status.stage, self.db.is_some()) {
                    reconnect = Some(session.identity.clone());
                }
                dismiss = ui.button(lang.pick("清除条目", "Dismiss")).clicked();
            } else if ui.button(lang.pick("结束登录", "End login")).clicked() {
                session.cancel();
            }
        });
        if let Some(identity) = reconnect {
            self.start(identity.path, Some(identity.id));
        } else if dismiss {
            self.session = None;
        }
    }
}

fn reconnect_button(ui: &mut egui::Ui, lang: Language, stage: Stage, enabled: bool) -> bool {
    if matches!(stage, Stage::Denied | Stage::Invalid | Stage::AuditFailed) {
        return false;
    }
    ui.add_enabled(enabled, egui::Button::new(lang.pick("重新登录并连接", "Reconnect with a new login")))
        .on_hover_text(lang.pick(
            "重新登录并核对程序指纹。待确认的操作需要在应用中核实。",
            "Log in again and verify the program digest. Check unresolved operations in the application.",
        ))
        .clicked()
}

fn session_status(ui: &mut egui::Ui, lang: Language, identity: &Identity, status: &Status) {
    ui.horizontal_wrapped(|ui| {
        ui.strong(match status.stage {
            Stage::Checking => lang.pick("正在校验程序", "Checking program"),
            Stage::Pending => lang.pick("等待审批", "Pending"),
            Stage::Opening => lang.pick("正在打开终端", "Opening terminal"),
            Stage::Login => lang.pick("等待手动登录", "Manual login"),
            Stage::Ready => lang.pick("等待核对指纹", "Verify digest"),
            Stage::Running => lang.pick("已交接 · 独占传输", "Handed off · exclusive stream"),
            Stage::Ended => lang.pick("应用数据流已结束", "Application stream ended"),
            Stage::Disconnected => lang.pick("终端连接已断开", "Terminal disconnected"),
            Stage::Denied => lang.pick("审批拒绝或过期", "Request denied or expired"),
            Stage::Cancelled => lang.pick("登录已取消", "Login cancelled"),
            Stage::Invalid => lang.pick("程序校验失败", "Program verification failed"),
            Stage::Failed => lang.pick("终端启动或交接失败", "Terminal startup or handoff failed"),
            Stage::AuditFailed => lang.pick("无法写入 S-RPC 审计", "Could not write S-RPC audit"),
        });
        ui.monospace(status.updated.format("%Y-%m-%d %H:%M:%S").to_string());
        if ui
            .small_button(&identity.id)
            .on_hover_text(lang.pick("复制终端 ID", "Copy terminal ID"))
            .clicked()
        {
            ui.ctx().copy_text(identity.id.clone());
        }
    });
    ui.add(egui::Label::new(RichText::new(identity.path.display().to_string()).monospace()).wrap());
    if !status.digest.is_empty() {
        ui.add(
            egui::Label::new(RichText::new(format!("SHA-256  {}", status.digest)).monospace())
                .wrap(),
        );
    }
}
