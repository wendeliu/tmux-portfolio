use super::{chrome, App};
use crate::srpc::{Connection, Stage};
use eframe::egui::{self, RichText};

#[derive(Default)]
pub(super) struct Panel {
    path: String,
    session: Option<Connection>,
    verified: bool,
}

impl App {
    pub(super) fn trusted_program(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let colors = self.theme.colors();
        let panel = &mut self.srpc;
        chrome::card(colors).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(lang.pick("S-RPC · 受信任程序", "S-RPC · Trusted program")).size(18.).strong());
            ui.label(lang.pick("仅限专用程序。授权后可直接读写本次 SSH 登录，不审批、不脱密、不录制。关闭管理窗口将断开传输。", "Dedicated clients only. The program gets direct access to this SSH login without review, redaction or recording. Closing this window disconnects the stream."));
            let Some(session) = &mut panel.session else {
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut panel.path).desired_width((ui.available_width()-210.).max(160.)).hint_text(lang.pick("S-RPC 程序绝对路径", "Absolute S-RPC executable path")));
                    if ui.button(lang.pick("选择程序", "Browse")).clicked() {
                        match std::process::Command::new("/usr/bin/zenity").args(["--file-selection","--title","S-RPC"]).output() {
                            Ok(out) if out.status.success() => panel.path = String::from_utf8_lossy(&out.stdout).trim_end().to_string(),
                            Err(_) => self.message = lang.pick("请手动输入路径","Enter the path manually").into(),
                            _ => {}
                        }
                    }
                    if ui.add_enabled(!panel.path.is_empty(),egui::Button::new(lang.pick("打开登录终端","Open login terminal"))).clicked() {
                        panel.verified = false;
                        panel.session = Some(Connection::start(panel.path.clone()));
                    }
                });
                return;
            };
            let (stage, digest) = session.status.borrow().clone();
            ui.monospace(&panel.path);
            if !digest.is_empty() { ui.monospace(format!("SHA-256  {digest}")); }
            ui.label(match stage {
                Stage::Checking => lang.pick("正在校验程序并打开终端…","Checking the program and opening a terminal…"),
                Stage::Login => lang.pick("手动 SSH 登录到目标机，停在空闲提示符。按 Ctrl+b 再按 d 分离。","Log in over SSH. At the idle target prompt, press Ctrl+b then d to detach."),
                Stage::Ready => lang.pick("已分离。请核对发布方提供的 SHA-256。","Detached. Verify SHA-256 against the publisher’s digest."),
                Stage::Running => lang.pick("S-RPC 正在独占此终端。","S-RPC has exclusive access to this terminal."),
                Stage::Ended => lang.pick("传输已结束。若程序未启动，请检查程序依赖及系统执行权限。","Stream ended. If the program did not start, check its dependencies and execution permissions."),
                Stage::Invalid => lang.pick("请选择本人或 root 所有、组和其他用户不可写的 S-RPC v1 原生可执行文件，最大 256 MiB。","Choose an S-RPC v1 native executable owned by you or root, up to 256 MiB, without group or world write access."),
                Stage::Failed => lang.pick("终端已关闭或交接失败。检查 GNOME Terminal、tmux 及独占状态后重试。","Terminal closed or handoff failed. Check GNOME Terminal, tmux and exclusive access, then try again."),
            });
            let mut close = false;
            ui.horizontal_wrapped(|ui| {
                if stage == Stage::Ready {
                    ui.checkbox(&mut panel.verified, lang.pick("已核对指纹并信任此程序","I verified the digest and trust this program"));
                    if ui.add_enabled(panel.verified,egui::Button::new(lang.pick("仅授权这一次","Authorize once"))).clicked() {
                        session.approve();
                        panel.verified = false;
                    }
                }
                let done = matches!(stage,Stage::Invalid|Stage::Failed|Stage::Ended);
                close = ui.button(if done {lang.pick("返回","Back")} else {lang.pick("断开并结束登录","End login")}).clicked();
            });
            if close { panel.session = None; }
        });
    }
}
