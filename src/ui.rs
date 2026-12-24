macro_rules! ui_format {
    ($lang:expr, $zh:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        match $lang {
            $crate::ui::Language::Zh => format!($zh $(, $arg)*),
            $crate::ui::Language::En => format!($en $(, $arg)*),
        }
    };
}
mod language;
use crate::settings::{Appearance, Language, Theme};
mod chrome;
mod console;
mod installer;
mod preferences;
mod service;
#[cfg(target_os = "linux")]
mod srpc;
mod theme;
use crate::{connect, core::Admin, directory, request};
use anyhow::Result;
use eframe::egui::{self, RichText};
use serde_json::Value;
use std::{
    path::Path,
    process::Command,
    sync::mpsc,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub fn run(
    root: String,
    state: Value,
    notice: Option<crate::service::Notice>,
) -> eframe::Result<()> {
    let appearance: Appearance =
        serde_json::from_value(state["appearance"].clone()).unwrap_or_default();
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../packaging/tmux-portfolio.png"))
        .map_err(|error| eframe::Error::AppCreation(Box::new(error)))?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id(env!("CARGO_PKG_NAME"))
            .with_icon(icon)
            .with_inner_size([1040., 720.])
            .with_min_inner_size([740., 480.]),
        ..Default::default()
    };
    eframe::run_native(
        crate::NAME,
        options,
        Box::new(move |cc| {
            let mut fonts = egui::FontDefinitions::default();
            #[cfg(target_os = "linux")]
            let font_paths = [
                "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
                "/usr/share/fonts/truetype/arphic/uming.ttc",
            ];
            #[cfg(target_os = "macos")]
            let font_paths = [
                "/System/Library/Fonts/Hiragino Sans GB.ttc",
                "/System/Library/Fonts/STHeiti Medium.ttc",
            ];
            for path in font_paths {
                if let Ok(bytes) = std::fs::read(path) {
                    let mut data = egui::FontData::from_owned(bytes);
                    if path.contains("Noto") {
                        data.index = 2;
                    }
                    fonts.font_data.insert("CJK".into(), data.into());
                    for names in fonts.families.values_mut() {
                        names.insert(1, "CJK".into());
                    }
                    break;
                }
            }
            cc.egui_ctx.set_fonts(fonts);
            let theme = appearance.theme;
            theme.apply(&cc.egui_ctx);
            let (tx, rx) = mpsc::channel();
            Ok(Box::new(App {
                root,
                theme,
                lang: appearance.language,
                tx,
                rx,
                last: None,
                message: service::notice(notice, appearance.language),
                service: Default::default(),
                page: 0,
                console: Default::default(),
                installer: Default::default(),
                #[cfg(target_os = "linux")]
                // 2026-12-22 目的 保留 Wayland 回退前后台已经交接的终端。
                // 思路 创建空面板；更新循环负责连接后台并读取原有会话，构造窗口时无需重新启动监听器。
                srpc: Default::default(),
                state,
                confirm: None,
            }))
        }),
    )
}
struct App {
    theme: Theme,
    lang: Language,
    root: String,
    state: Value,
    message: String,
    service: service::Panel,
    last: Option<Instant>,
    page: usize,
    console: console::Console,
    installer: installer::Installer,
    #[cfg(target_os = "linux")]
    srpc: srpc::Panel,
    tx: mpsc::Sender<String>,
    rx: mpsc::Receiver<String>,
    confirm: Option<String>,
}
fn open(tx: mpsc::Sender<String>, id: String, readonly: bool, lang: Language) {
    thread::spawn(move || {
        let msg = match connect(&id, true, readonly) {
            Ok(()) => ui_format!(lang, "已连接 {id}", "Connected to {id}"),
            Err(e) => lang.error(&e),
        };
        let _ = tx.send(msg);
    });
}
fn pick_directory(title: &str, lang: Language) -> Result<Option<String>> {
    #[cfg(target_os = "linux")]
    let output = Command::new("/usr/bin/zenity")
        .args(["--file-selection", "--directory", "--title", title])
        .output();
    #[cfg(target_os = "macos")]
    let output = Command::new("/usr/bin/osascript")
        .args([
            "-e",
            r#"
on run argv
    return POSIX path of (choose folder with prompt (item 1 of argv))
end run
"#,
            "--",
            title,
        ])
        .output();
    let output = output.map_err(|_| {
        anyhow::anyhow!(lang.pick(
            "无法打开目录选择器，请直接输入目录路径",
            "Could not open the directory picker. Enter the directory path manually."
        ))
    })?;
    if !output.status.success() {
        return Ok(None);
    }
    Ok(Some(
        String::from_utf8(output.stdout)?
            .trim_end_matches('\n')
            .into(),
    ))
}
fn rows(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

impl App {
    fn perform(&mut self, action: Admin) {
        let lang = self.lang;
        self.message = match request(action) {
            Ok(v) => ui_format!(lang, "操作完成  {}", "Done  {}", text(&v["status"])),
            Err(e) => lang.error(&e),
        };
        self.last = None;
    }
    fn workspace(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        ui.horizontal_wrapped(|ui| {
            ui.strong(lang.pick("工作区", "Workspace"));
            ui.spacing_mut().interact_size.y = 34.;
            let width = (ui.available_width() - lang.pick(361., 427.)).max(145.);
            ui.add(
                egui::TextEdit::singleline(&mut self.root)
                    .desired_width(width)
                    .font(egui::TextStyle::Monospace)
                    .margin(egui::Margin::symmetric(9, 7)),
            );
            if ui.button(lang.pick("选择目录", "Browse")).clicked() {
                match pick_directory(lang.pick("选择项目目录", "Choose project directory"), lang)
                {
                    Ok(Some(path)) => self.root = path,
                    Err(e) => self.message = self.lang.error(&e),
                    Ok(None) => {}
                }
            }
            ui.menu_button(lang.pick("最近", "Recent"), |ui| {
                for p in rows(&self.state["workspaces"]) {
                    if ui.button(text(p)).clicked() {
                        self.root = text(p).into();
                        ui.close_menu();
                    }
                }
            });
            if self
                .primary(ui, lang.pick("＋ 新建并连接", "+ New & connect"))
                .clicked()
            {
                match directory(Path::new(&self.root)).and_then(|workspace| {
                    request(Admin::Create {
                        workspace,
                        alias: None,
                    })
                }) {
                    Ok(v) => {
                        self.message = lang
                            .pick(
                                "已新建，正在打开系统终端",
                                "Terminal created. Opening a system terminal…",
                            )
                            .into();
                        open(self.tx.clone(), text(&v["sessionId"]).into(), false, lang);
                        self.last = None;
                    }
                    Err(e) => self.message = self.lang.error(&e),
                }
            }
        });
    }
    fn terminals(&mut self, ui: &mut egui::Ui, state: &Value) {
        let lang = self.lang;
        #[cfg(target_os = "linux")]
        let has_srpc = self.srpc.has_sessions();
        #[cfg(not(target_os = "linux"))]
        let has_srpc = false;
        if rows(&state["sessions"]).is_empty() && !has_srpc {
            chrome::empty(
                ui,
                self.theme,
                0,
                lang.pick("还没有终端", "No terminals yet"),
                lang.pick(
                    "选择工作区后新建终端，或等待 Agent 提交申请。",
                    "Choose a workspace and create a terminal, or wait for an agent request.",
                ),
            );
        }
        #[cfg(target_os = "linux")]
        self.srpc.terminals(ui, lang, self.theme);
        for s in rows(&state["sessions"]) {
            let id = text(&s["sessionId"]);
            chrome::card(self.theme.colors()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    let p = self.theme.colors();
                    ui.label(RichText::new(text(&s["alias"])).size(18.).color(p.ink));
                    let kind = if s["personal"] == true {
                        lang.pick("个人", "Personal")
                    } else if s["owner"].is_null() {
                        lang.pick("已收回", "Revoked")
                    } else {
                        "Agent"
                    };
                    egui::Frame::new()
                        .fill(p.tint)
                        .corner_radius(p.radius.min(6))
                        .inner_margin(egui::Margin::symmetric(8, 2))
                        .show(ui, |ui| {
                            ui.label(RichText::new(kind).size(13.).color(p.accent));
                        });
                    if s["exclusive"] == true {
                        ui.colored_label(
                            self.theme.colors().accent,
                            lang.pick("人工接管中", "Human control"),
                        );
                    }
                    ui.colored_label(
                        p.muted,
                        ui_format!(
                            lang,
                            "可写 {}   ·   只读 {}",
                            "Writers {}   ·   Viewers {}",
                            s["writers"],
                            s["readers"]
                        ),
                    );
                });
                ui.add(egui::Label::new(RichText::new(text(&s["workspace"])).monospace()).wrap());
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    let owner = text(&s["owner"]);
                    let info = if owner.is_empty() {
                        ui_format!(lang, "终端 {id}", "Terminal {id}")
                    } else {
                        ui_format!(
                            lang,
                            "终端 {id}    Agent {owner}",
                            "Terminal {id}    Agent {owner}"
                        )
                    };
                    let reserve = if self.confirm.as_deref() == Some(id) {
                        lang.pick(394., 438.)
                    } else {
                        lang.pick(253., 290.)
                    } + if owner.is_empty() { 0. } else { 95. };
                    let width = (ui.available_width() - reserve).max(100.);
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 34.),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_width(width);
                            let label = egui::Label::new(
                                RichText::new(&info)
                                    .size(13.)
                                    .color(self.theme.colors().muted),
                            )
                            .truncate()
                            .sense(egui::Sense::click());
                            if ui
                                .add(label)
                                .on_hover_text(ui_format!(
                                    lang,
                                    "{info}\n点击复制终端 ID",
                                    "{info}\nClick to copy terminal ID"
                                ))
                                .clicked()
                            {
                                ui.ctx().copy_text(id.to_owned());
                            }
                        },
                    );
                    for (label, readonly) in [
                        (lang.pick("连接", "Connect"), false),
                        (lang.pick("只读旁观", "Watch"), true),
                    ] {
                        let btn = if readonly {
                            ui.button(label)
                        } else {
                            self.primary(ui, label)
                        };
                        if btn.clicked() {
                            open(self.tx.clone(), id.into(), readonly, lang)
                        }
                    }
                    if s["owner"].is_string()
                        && ui.button(lang.pick("收回授权", "Revoke")).clicked()
                    {
                        self.perform(Admin::Revoke { id: id.into() });
                    }
                    if self.confirm.as_deref() == Some(id) {
                        if ui
                            .button(lang.pick("确认结束终端及任务", "End terminal and jobs"))
                            .clicked()
                        {
                            self.perform(Admin::Close { id: id.into() });
                            self.confirm = None;
                        }
                        if ui.button(lang.pick("取消", "Cancel")).clicked() {
                            self.confirm = None;
                        }
                    } else if ui
                        .button(
                            RichText::new(lang.pick("结束会话", "End session"))
                                .color(ui.visuals().error_fg_color),
                        )
                        .clicked()
                    {
                        self.confirm = Some(id.into());
                    }
                });
            });
        }
    }
    fn approvals(&mut self, ui: &mut egui::Ui, state: &Value) {
        let lang = self.lang;
        ui.label(lang.pick(
            "客户端名称由对方提供。批准后将以当前系统账号操作本机。",
            "Clients supply their own names. Approved actions run under your local account.",
        ));
        if rows(&state["pending"]).is_empty() {
            chrome::empty(
                ui,
                self.theme,
                1,
                lang.pick("暂无待审批请求", "No pending approvals"),
                lang.pick(
                    "Agent 提交的申请会显示在这里。",
                    "New agent requests will appear here.",
                ),
            );
        }
        for r in rows(&state["pending"]) {
            let id = text(&r["requestId"]);
            let tool = text(&r["tool"]);
            let root = r["args"]["workspace"]
                .as_str()
                .or_else(|| r["workspace"].as_str())
                .unwrap_or_default()
                .to_owned();
            let left = r["deadline"].as_u64().unwrap_or_default().saturating_sub(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
            );
            ui.push_id(id, |ui| {
                chrome::card(self.theme.colors()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(self.theme.colors().accent, RichText::new(tool).strong());
                        ui.strong(ui_format!(
                            lang,
                            "{}   剩余 {left} 秒",
                            "{}   {left}s left",
                            r["client"]
                        ));
                    });
                    ui.label(ui_format!(
                        lang,
                        "申请 {id}  ·  接入 {}  ·  连接时间 {}",
                        "Request {id}  ·  Agent {}  ·  Connected {}",
                        text(&r["agent"]),
                        r["connected"]
                    ));
                    ui.label(ui_format!(lang, "工作区 {root}", "Workspace {root}"));
                    ui.colored_label(
                        if r["risk"]["level"] == "critical" {
                            ui.visuals().error_fg_color
                        } else {
                            ui.visuals().warn_fg_color
                        },
                        ui_format!(
                            lang,
                            "{}   {} 分   {}   AI {}",
                            "{}   Score {}   {}   AI {}",
                            text(&r["risk"]["level"]),
                            r["risk"]["score"],
                            lang.reasons(&r["risk"]["reasons"]),
                            text(&r["aiReviewState"])
                        ),
                    );
                    ui.add(
                        egui::TextEdit::singleline(
                            self.console.reasons.entry(id.into()).or_default(),
                        )
                        .hint_text(
                            lang.pick("拒绝原因（选填）", "Reason for rejection (optional)"),
                        ),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(serde_json::to_string_pretty(&r["args"]).unwrap())
                                .monospace(),
                        )
                        .wrap(),
                    );
                    let label = match tool {
                        "shell.open" => lang.pick("允许接入并创建 Bash", "Approve and create Bash"),
                        "shell.attach" => lang.pick("允许恢复归属", "Approve reassignment"),
                        "fs.download" => lang.pick("允许下载原始文件", "Approve raw download"),
                        _ => lang.pick("仅批准本次", "Approve once"),
                    };
                    ui.horizontal_wrapped(|ui| {
                        if self.primary(ui, label).clicked() {
                            self.perform(Admin::Decide {
                                id: id.into(),
                                approve: true,
                                workspace: (tool == "shell.open").then_some(root),
                            });
                        }
                        if ui.button(lang.pick("拒绝", "Reject")).clicked() {
                            let reason = self.console.reasons.remove(id).unwrap_or_default();
                            self.perform(Admin::Reject {
                                id: id.into(),
                                reason,
                            });
                        }
                    });
                })
            });
        }
    }
}
impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let lang = self.lang;
        ctx.request_repaint_after(Duration::from_millis(500));
        for msg in self.rx.try_iter() {
            self.message = msg
        }
        if self.poll_restart(ctx) {
            return;
        }
        if self
            .last
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(800))
        {
            match request(Admin::Status) {
                Ok(v) => self.state = v,
                Err(e) => {
                    if !self.state.is_null() || self.message.is_empty() {
                        self.message = self.lang.error(&e);
                    }
                    self.state = Value::Null;
                }
            }
            self.last = Some(Instant::now());
        }
        // 2026-12-22 目的 让新桌面能在旧后台仍运行时正常显示升级提示。
        // 思路 先用现有 Status 查询判断版本，双方一致时才轮询新的 S-RPC 管理连接。
        // 对旧后台继续使用原界面更新与升级流程，避免把新握手送给只支持旧请求格式的服务。
        #[cfg(target_os = "linux")]
        if self.state["serviceVersion"] == crate::service::VERSION {
            self.srpc.poll(ctx, lang);
        }
        let state = self.state.clone();
        let narrow = ctx.screen_rect().width() < 900.;
        self.sidebar(ctx, &state, narrow);
        self.toolbar(ctx);
        self.footer(ctx, &state);
        let p = self.theme.colors();
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p.bg)
                    .inner_margin(if narrow { 14 } else { 22 }),
            )
            .show(ctx, |ui| {
                self.version_warning(ui);
                if !self.message.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        if ui.small_button(lang.pick("关闭", "Dismiss")).clicked() {
                            self.message.clear();
                        }
                        ui.colored_label(ui.visuals().warn_fg_color, &self.message);
                    });
                }
                egui::ScrollArea::vertical()
                    .id_salt(self.page)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if matches!(self.page, 0 | 5) {
                            chrome::card(p).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                self.workspace(ui);
                            });
                            ui.add_space(5.);
                        }
                        match self.page {
                            0 => self.terminals(ui, &state),
                            1 => self.approvals(ui, &state),
                            2 => {
                                if rows(&state["agents"]).is_empty() {
                                    chrome::empty(
                                        ui,
                                        self.theme,
                                        2,
                                        lang.pick("暂无 Agent 接入", "No agents connected"),
                                        lang.pick("连接本机 MCP 服务后，可在这里管理 Agent 授权。", "Manage agent access here once clients connect to the local MCP service."),
                                    );
                                } else {
                                    ui.label(lang.pick("断开接入会撤销全部授权，保留运行任务。", "Disconnecting revokes all access and keeps running jobs alive."));
                                }
                                for a in rows(&state["agents"]) {
                                    chrome::card(p).show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal_wrapped(|ui| {
                                            ui.strong(text(&a["name"]));
                                            ui.monospace(text(&a["id"]));
                                            if let Some(trusted) = a["trusted"].as_bool() {
                                                ui.label(if trusted {
                                                    lang.pick("已信任", "Trusted")
                                                } else {
                                                    lang.pick("未信任", "Untrusted")
                                                });
                                                let (label, hint) = if trusted {
                                                    (
                                                        lang.pick("取消信任", "Revoke trust"),
                                                        lang.pick("新命令恢复按当前策略审批。", "Apply the configured review policy to new commands."),
                                                    )
                                                } else {
                                                    (
                                                        lang.pick("信任", "Trust"),
                                                        lang.pick("当前连接在已授权终端提交的新命令自动通过，硬黑名单仍会拦截。", "Auto-approve new commands on this connection's authorized terminals. Hard blocklist rules still apply."),
                                                    )
                                                };
                                                if ui.button(label).on_hover_text(hint).clicked() {
                                                    self.perform(Admin::AgentTrust {
                                                        agent: text(&a["id"]).into(),
                                                        trusted: !trusted,
                                                    });
                                                }
                                            }
                                            if ui.button(lang.pick("断开接入", "Disconnect")).clicked() {
                                                self.perform(Admin::Disconnect {
                                                    agent: text(&a["id"]).into(),
                                                });
                                            }
                                        });
                                    });
                                }
                            }
                            6 => self.preferences(ui, text(&state["url"])),
                            other => {
                                let result = match other {
                                    3 => self.console.overview(ui,lang,self.theme),
                                    4 => self.console.records(ui,lang,self.theme),
                                    _ => self.console.policy(ui, &self.root,lang,self.theme),
                                };
                                if let Err(e) = result {
                                    self.message = self.lang.error(&e);
                                }
                            }
                        }
                    });
            });
        self.restart_dialog(ctx);
        if self.page == 6 {
            self.installer.show(ctx, text(&state["url"]), self.lang);
        } else {
            self.installer.dismiss();
        }
    }
}
