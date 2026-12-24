use super::{chrome, rows, App, Language};
use crate::service::{self, Compatibility, Notice, VERSION};
use eframe::egui::{self, Ui};
use serde_json::Value;
use std::{sync::mpsc, thread, time::Duration};

#[derive(Default)]
pub(super) struct Panel {
    confirm: bool,
    worker: Option<mpsc::Receiver<anyhow::Result<Value>>>,
}

pub(super) fn notice(notice: Option<Notice>, lang: Language) -> String {
    match notice {
        None => String::new(),
        Some(Notice::Upgraded(old)) => {
            let old = if old.is_empty() {
                lang.pick("旧版", "legacy")
            } else {
                &old
            };
            ui_format!(lang, "后台版本或协议不匹配，已在空闲时更新服务（{old} → {VERSION}）。", "Service version or protocol mismatch. Updated the idle service ({old} → {VERSION}).")
        }
        Some(Notice::Failed(err)) => ui_format!(
            lang,
            "后台服务未能完成更新，请检查设置后重试。{err}",
            "Service update did not complete. Check Settings and retry. {err}"
        ),
    }
}

fn versions(state: &Value, lang: Language) -> String {
    let unknown = lang.pick("未上报", "unreported");
    let version = state["serviceVersion"].as_str().unwrap_or(unknown);
    let protocol = state["protocolVersion"]
        .as_u64()
        .map(|n| n.to_string())
        .unwrap_or_else(|| unknown.into());
    ui_format!(
        lang,
        "桌面 {VERSION}   ·   后台 {version}   ·   管理协议 {protocol}",
        "Desktop {VERSION}   ·   Service {version}   ·   Admin protocol {protocol}"
    )
}

impl App {
    pub(super) fn version_warning(&mut self, ui: &mut Ui) {
        if self.state.is_null() {
            return;
        }
        let lang = self.lang;
        let status = service::compatibility(&self.state);
        let summary = match status {
            Compatibility::Current => return,
            Compatibility::Newer => lang.pick(
                "后台服务较新，请更新桌面程序。",
                "The service is newer. Update the desktop app.",
            ),
            Compatibility::Unknown => lang.pick(
                "无法验证后台服务，请检查服务来源及版本。",
                "Cannot identify the service. Check its source and version.",
            ),
            Compatibility::Upgrade => lang.pick(
                "后台版本或协议能力不匹配，部分功能可能不可用。",
                "Service version or capabilities differ. Some features may be unavailable.",
            ),
        };
        chrome::card(self.theme.colors()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.colored_label(ui.visuals().warn_fg_color, summary);
            ui.horizontal_wrapped(|ui| {
                ui.label(versions(&self.state, lang));
                if status == Compatibility::Upgrade
                    && ui
                        .button(lang.pick("平滑重启…", "Restart safely…"))
                        .clicked()
                {
                    self.service.confirm = true;
                }
            });
            let missing = service::missing(&self.state);
            if !missing.is_empty() {
                ui.label(format!(
                    "{}  {}",
                    lang.pick("未报告的能力", "Unreported capabilities"),
                    missing.join(", ")
                ));
            }
        });
    }

    pub(super) fn service_settings(&mut self, ui: &mut Ui) {
        let lang = self.lang;
        chrome::card(self.theme.colors()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.heading(lang.pick("后台服务", "Background service"));
                if self.state.is_null() {
                    if ui
                        .button(lang.pick("启动后台服务", "Start service"))
                        .clicked()
                    {
                        self.begin_restart();
                    }
                } else {
                    let capabilities = rows(&self.state["capabilities"])
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n");
                    let versions = ui.label(versions(&self.state, lang));
                    if !capabilities.is_empty() {
                        versions.on_hover_text(capabilities);
                    }
                    let supported = matches!(
                        service::compatibility(&self.state),
                        Compatibility::Current | Compatibility::Upgrade
                    );
                    if ui
                        .add_enabled(
                            supported,
                            egui::Button::new(
                                lang.pick("重启后台服务", "Restart background service"),
                            ),
                        )
                        .clicked()
                    {
                        self.service.confirm = true;
                    }
                }
            });
            ui.label(lang.pick(
                "重启保留 tmux 任务和 MCP 地址，Agent 需要重新连接。",
                "Restart keeps tmux tasks and the MCP URL. Agents must reconnect.",
            ));
        });
    }

    pub(super) fn restart_dialog(&mut self, ctx: &egui::Context) {
        if !self.service.confirm {
            return;
        }
        let lang = self.lang;
        let modal = egui::Modal::new("restart-service".into()).show(ctx, |ui| {
            ui.set_width(430.);
            ui.heading(lang.pick("平滑重启后台服务？", "Restart the service safely?"));
            ui.label(versions(&self.state, lang));
            let count = rows(&self.state["sessions"]).len();
            let agents = rows(&self.state["agents"]).len();
            ui.label(ui_format!(
                lang,
                "保留 {count} 个 tmux 终端及运行中的任务。{agents} 个 Agent 将断开，原授权失效，需重新申请接入。",
                "Keep {count} tmux terminals and their tasks. {agents} agents will disconnect and must request access again."
            ));
            // 2026-12-22 目的 让用户确认重启之前知道哪些连接会结束。
            // 思路 使用后台上报的 activeSrpcSessions 单独提示受影响的 S-RPC 会话数。
            // 普通终端会在后台重启后恢复；已交接的 S-RPC 数据管道随当前后台结束，需要重新登录。
            let srpc = self.state["activeSrpcSessions"].as_u64().unwrap_or(0);
            if srpc > 0 {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    ui_format!(
                        lang,
                        "确认后将结束 {srpc} 个 S-RPC 会话。",
                        "Confirming will end {srpc} S-RPC sessions."
                    ),
                );
            }
            let busy = !rows(&self.state["pending"]).is_empty()
                || self.state["activeTransfers"].as_u64().unwrap_or(0) > 0;
            if busy {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    lang.pick(
                        "请先处理待审批请求或等待文件传输结束。",
                        "Resolve pending requests and wait for file transfers to finish.",
                    ),
                );
            }
            ui.horizontal(|ui| {
                if ui.button(lang.pick("取消", "Cancel")).clicked() {
                    self.service.confirm = false;
                }
                let supported = matches!(
                    service::compatibility(&self.state),
                    Compatibility::Current | Compatibility::Upgrade
                );
                let confirm = egui::Button::new(lang.pick("确认重启", "Confirm restart"));
                if ui.add_enabled(!busy && supported, confirm).clicked() {
                    self.begin_restart();
                }
            });
        });
        if modal.should_close() {
            self.service.confirm = false;
        }
    }

    fn begin_restart(&mut self) {
        self.service.confirm = false;
        let (tx, rx) = mpsc::channel();
        self.service.worker = Some(rx);
        let state = self.state.clone();
        thread::spawn(move || {
            let result = if state.is_null() {
                service::startup().and_then(|(state, notice)| match notice {
                    Some(Notice::Failed(detail)) => anyhow::bail!("{detail}"),
                    _ => Ok(state),
                })
            } else {
                service::restart(&state, false)
            };
            let _ = tx.send(result);
        });
    }

    pub(super) fn poll_restart(&mut self, ctx: &egui::Context) -> bool {
        let Some(rx) = &self.service.worker else {
            return false;
        };
        let lang = self.lang;
        match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {
                if ctx.input(|i| i.viewport().close_requested()) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                }
                ctx.request_repaint_after(Duration::from_millis(100));
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.centered_and_justified(|ui| {
                        ui.heading(lang.pick(
                            "正在启动后台服务并核验 tmux 终端…",
                            "Starting the service and checking tmux sessions…",
                        ))
                    });
                });
                return true;
            }
            Ok(Ok(state)) => {
                self.state = state;
                self.message = lang
                    .pick(
                        "后台服务已启动，终端核验完成。",
                        "Service started. Terminal checks complete.",
                    )
                    .into();
            }
            Ok(Err(e)) => {
                // Keep the specific handoff error visible even if the next
                // status poll also fails.
                self.state = Value::Null;
                let detail = format!("{e:#}");
                self.message = if detail.contains("SERVICE_BUSY") {
                    lang.pick(
                        "后台仍有待审批请求或文件传输，请完成后再试。",
                        "Resolve pending requests or finish transfers before retrying.",
                    )
                    .into()
                } else if detail.contains("SERVICE_CHANGED") {
                    lang.pick(
                        "后台实例已更换，请核对版本后重试。",
                        "Service changed. Check its version and retry.",
                    )
                    .into()
                } else {
                    notice(Some(Notice::Failed(detail)), lang)
                };
            }
            Err(_) => {
                self.message = lang
                    .pick(
                        "重启未完成，请检查后台状态。",
                        "Restart interrupted. Check service status.",
                    )
                    .into()
            }
        }
        self.service.worker = None;
        self.last = None;
        false
    }
}
