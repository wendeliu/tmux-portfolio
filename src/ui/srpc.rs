//! 2026-12-22
//! 目的 让 S-RPC 审批和管理界面跨窗口重建，同时保留已经交接的终端。
//! 思路 Panel 持有到后台的 Client 以及上次收到的 State，另存路径输入和指纹核对等界面状态。
//! 定时刷新读取后台快照；用户点击时将操作与对应会话 ID 一起发给后台。
//! 后端对目标进行校验并返回新快照。窗口释放时只关闭管理连接，终端由后台的 Manager 保存。
use super::{chrome, App, Language, Theme};
use crate::srpc::{
    desktop::{Action, Client, Decision, State},
    Identity, Stage, Status,
};
use eframe::egui::{self, RichText};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Panel {
    client: Option<Client>,
    state: State,
    last_poll: Option<Instant>,
    pending_id: Option<String>,
    error: String,
    path: String,
    verified: bool,
}

impl App {
    // 2026-12-22 目的 保留设置页的手动登录入口与应用信任列表。
    // 思路 快照已有手动条目时先展示它的进度或结束结果。当前没有条目时，
    // 用户可选择可执行文件，Open 只提交路径，后台负责校验文件、生成指纹和开启登录终端。
    pub(super) fn trusted_program(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let panel = &mut self.srpc;
        panel.manage_trust(ui, lang);
        panel.application_sessions(ui, lang, self.theme);
        chrome::card(self.theme.colors()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(lang.pick("S-RPC · 受信任程序", "S-RPC · Trusted program")).size(18.).strong());
            ui.label(lang.pick(
                "授权后，程序可直接读写本次 SSH 登录。桌面关闭后，已交接的会话由后台继续运行。",
                "Once authorized, the program can read and write this SSH stream. The background service keeps handed-off sessions running when the desktop closes.",
            ));
            if panel.state.manual.is_some() {
                panel.manual_session(ui, lang);
                return;
            }
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::TextEdit::singleline(&mut panel.path).desired_width((ui.available_width()-210.).max(160.)).hint_text(lang.pick("S-RPC 程序绝对路径", "Absolute S-RPC executable path")));
                if ui.button(lang.pick("选择程序", "Browse")).clicked() {
                    match std::process::Command::new("/usr/bin/zenity").args(["--file-selection","--title","S-RPC"]).output() {
                        Ok(out) if out.status.success() => panel.path = String::from_utf8_lossy(&out.stdout).trim_end().to_string(),
                        Err(_) => self.message = lang.pick("请手动输入路径","Enter the path manually").into(),
                        _ => {}
                    }
                }
                if ui.add_enabled(panel.client.is_some() && !panel.path.is_empty(),egui::Button::new(lang.pick("打开登录终端","Open login terminal"))).clicked() {
                    panel.send(Action::Open(panel.path.clone().into()));
                }
            });
        });
    }
}

impl Panel {
    // 2026-12-22 目的 让终端页基于后台状态决定是否显示 S-RPC 区域。
    // 思路 应用申请列表和手动条目都来自快照，其中近期结束的会话也保留，以便查看结果或重连。
    pub(super) fn has_sessions(&self) -> bool {
        self.state.manual.is_some() || !self.state.requests.is_empty()
    }

    // 2026-12-22 目的 在后台拒绝操作或管理连接断开时保持界面与会话状态一致。
    // 思路 首次发送时建立连接，成功回复以完整快照更新界面。手动会话 ID 变化时清除
    // “已核对指纹”勾选，避免一次勾选影响另一条会话。业务错误显示在界面并保留连接。
    // 传输失败时清空本地快照并放下失效连接，下一次定时刷新重新连接并查询状态。
    fn send(&mut self, action: Action) {
        let result = (|| {
            if self.client.is_none() {
                self.client = Some(Client::connect()?);
            }
            self.client.as_mut().unwrap().call(action)
        })();
        match result {
            Ok(Ok(state)) => {
                if self.state.manual.as_ref().map(|s| &s.identity.id)
                    != state.manual.as_ref().map(|s| &s.identity.id)
                {
                    self.verified = false;
                }
                self.state = state;
            }
            Ok(Err(err)) => self.error = err,
            Err(err) => {
                self.client = None;
                self.state = State::default();
                self.error = format!("{err:#}");
            }
        }
    }

    // 2026-12-22 目的 在不依赖窗口存活来维持终端的前提下，及时呈现新的审批。
    // 思路 每 500 毫秒向后台读取一次快照，选出第一条仍待批的请求。
    // 对比上一条待批 ID，仅在申请变化时提醒。弹窗显示后台校验过的路径和指纹，
    // 用户的三种决定都带回同一个 ID，后台再检查该申请是否仍可审批。
    pub(super) fn poll(&mut self, ctx: &egui::Context, lang: Language) {
        if self
            .last_poll
            .is_none_or(|last| last.elapsed() >= Duration::from_millis(500))
        {
            self.last_poll = Some(Instant::now());
            if self.client.is_none() {
                self.error.clear();
            }
            self.send(Action::Status);
        }
        let request = self.state.requests.iter().find(|r| r.pending).cloned();
        let pending_id = request.as_ref().map(|r| r.identity.id.clone());
        if pending_id.is_some() && self.pending_id != pending_id {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Informational,
            ));
        }
        self.pending_id = pending_id;
        let Some(r) = request else { return };
        egui::Window::new(lang.pick("S-RPC · 申请登录终端", "S-RPC · Login request"))
            .collapsible(false)
            .resizable(false)
            .default_width(490.)
            .anchor(egui::Align2::CENTER_CENTER, [0., 0.])
            .show(ctx, |ui| {
                ui.label(lang.pick("以下程序申请专用登录终端。用 srpc-ssh 登录后，在该程序点击「已连接」交接终端。", "This application requests a dedicated terminal. Log in with srpc-ssh, then click Connected in the application to hand it over."));
                ui.monospace(r.identity.path.display().to_string());
                ui.monospace(format!("SHA-256  {}", r.status.digest));
                ui.label(lang.pick("加入信任后，同一路径和指纹的程序可免审批创建新终端。可在设置中移除信任。", "Trust skips approval for future terminals with this exact path and digest. Revoke in Settings."));
                if !self.error.is_empty() { ui.label(&self.error); }
                ui.horizontal_wrapped(|ui| {
                    for (label, decision) in [
                        (lang.pick("拒绝", "Deny"), Decision::Deny),
                        (lang.pick("仅本次允许", "Allow once"), Decision::Allow),
                        (lang.pick("允许并加入信任", "Allow and trust"), Decision::Trust),
                    ] {
                        if ui.button(label).clicked() {
                            self.error.clear();
                            self.send(Action::Decide(r.identity.id.clone(), decision));
                        }
                    }
                });
            });
    }

    // 2026-12-22 目的 保留原设置入口里的信任管理，并显示后台监听错误。
    // 思路 信任列表从快照读取。点击移除时把路径发给后台更新信任文件，
    // 操作完成后以返回的列表重绘，保证两个窗口看到同一份已保存的信任。
    fn manage_trust(&mut self, ui: &mut egui::Ui, lang: Language) {
        for error in [&self.error, &self.state.error] {
            if !error.is_empty() {
                ui.label(format!("S-RPC · {error}"));
            }
        }
        ui.heading(lang.pick("S-RPC · 应用申请", "S-RPC · Application requests"));
        if self.state.trusted.is_empty() {
            ui.label(lang.pick(
                "可在 TraceQt 输入本机 MCP 地址，申请专用登录终端。",
                "Enter this local MCP URL in TraceQt to request a dedicated login.",
            ));
        }
        for path in self.state.trusted.clone() {
            ui.push_id(&path, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.monospace(path.display().to_string());
                    if ui.button(lang.pick("移除信任", "Remove trust")).clicked() {
                        self.error.clear();
                        self.send(Action::Forget(path.clone()));
                    }
                });
            });
        }
    }

    // 2026-12-22 目的 让终端页在重开后继续显示原有手动和应用会话。
    // 思路 从同一份已刷新快照先绘制当前手动条目，再列出应用申请；
    // 页面切换只影响绘制。管理连接仍由 Panel 保持，终端句柄仍在后台。
    pub(super) fn terminals(&mut self, ui: &mut egui::Ui, lang: Language, theme: Theme) {
        if !self.has_sessions() {
            return;
        }
        ui.heading(lang.pick("S-RPC 终端", "S-RPC terminals"));
        if self.state.manual.is_some() {
            chrome::card(theme.colors()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.manual_session(ui, lang);
            });
        }
        self.application_sessions(ui, lang, theme);
    }

    // 2026-12-22 目的 保留应用终端的结束和重连入口。
    // 思路 活动条目提交 End，已结束且满足规则的条目提交 Reconnect。
    // 存在另一个活动手动登录时禁用重连按钮，因为重连会进入手动登录流程。
    // 遍历时收集所选操作，待渲染完毕再发送，避免后台返回新列表时改动正在遍历的快照。
    fn application_sessions(&mut self, ui: &mut egui::Ui, lang: Language, theme: Theme) {
        let can_reconnect = self
            .state
            .manual
            .as_ref()
            .is_none_or(|s| s.status.stage.finished());
        let mut action = None;
        for request in self.state.requests.iter().rev() {
            let id = &request.identity.id;
            ui.push_id(id, |ui| {
                chrome::card(theme.colors()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    session_status(ui, lang, &request.identity, &request.status);
                    if request.status.stage.finished() {
                        if reconnect_button(ui, lang, request.status.stage, can_reconnect) {
                            action = Some(Action::Reconnect(id.clone()));
                        }
                    } else if ui.button(lang.pick("结束登录", "End login")).clicked() {
                        action = Some(Action::End(id.clone()));
                    }
                });
            });
        }
        if let Some(action) = action {
            self.error.clear();
            self.send(action);
        }
    }

    // 2026-12-22 目的 保留手动登录从登录提示、核对指纹到结束的界面流程。
    // 思路 Login 展示分离指引；Ready 才允许在用户核对后提交 ApproveManual。
    // 进行中的会话可结束，已结束的会话可重连或清除条目。这些操作始终传入当前快照的会话 ID，
    // 后台执行时用最新状态确认操作仍然适用。
    fn manual_session(&mut self, ui: &mut egui::Ui, lang: Language) {
        let Some(session) = self.state.manual.clone() else {
            return;
        };
        let stage = session.status.stage;
        let id = session.identity.id.clone();
        session_status(ui, lang, &session.identity, &session.status);
        match stage {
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
                    self.send(Action::ApproveManual(id.clone()));
                    self.verified = false;
                }
            }
            _ => {}
        }
        ui.horizontal_wrapped(|ui| {
            if stage.finished() {
                if reconnect_button(ui, lang, stage, true) {
                    self.send(Action::Reconnect(id.clone()));
                }
                if ui.button(lang.pick("清除条目", "Dismiss")).clicked() {
                    self.send(Action::DismissManual(id.clone()));
                }
            } else if ui.button(lang.pick("结束登录", "End login")).clicked() {
                self.send(Action::End(id));
            }
        });
    }
}

// 2026-12-22 目的 避免界面显示后台会拒绝的重连入口。
// 思路 can_reconnect 与后台采用同一个状态判断。调用方另传入按钮是否可用，用来反映别的手动会话占用入口。
fn reconnect_button(ui: &mut egui::Ui, lang: Language, stage: Stage, enabled: bool) -> bool {
    if !stage.can_reconnect() {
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
        // 2026-12-22 目的 显示后台记录的状态变化时刻。
        // 思路 将快照中的 Unix 秒数转换为桌面本地时间，重开窗口时仍使用原时刻。
        // 时间值无法转换时，界面仍显示会话状态和 ID。
        if let Some(updated) = chrono::DateTime::from_timestamp(status.updated, 0) {
            ui.monospace(
                updated
                    .with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M:%S")
                    .to_string(),
            );
        }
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
