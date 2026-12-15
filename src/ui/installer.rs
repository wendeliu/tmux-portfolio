use super::egui;
use super::Language;
use crate::skill::{self, Outcome};
use std::{
    env,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct Installer {
    pub open: bool,
    custom: String,
    legacy: bool,
    confirm: Option<(PathBuf, String)>,
    message: Option<(bool, String)>,
}

impl Installer {
    pub(super) fn dismiss(&mut self) {
        self.open = false;
        self.confirm = None;
        self.message = None;
    }
    fn run(&mut self, root: PathBuf, url: &str, overwrite: bool, lang: Language) {
        self.confirm = None;
        let path = root.join("tmux-portfolio/SKILL.md");
        let result = match skill::install(&root, url, overwrite) {
            Ok(Outcome::Installed) => (
                true,
                ui_format!(lang, "安装完成  {}", "Installed  {}", path.display()),
            ),
            Ok(Outcome::Current) => (
                true,
                ui_format!(
                    lang,
                    "已是最新内容  {}",
                    "Already up to date  {}",
                    path.display()
                ),
            ),
            Ok(Outcome::Conflict) => {
                self.message = None;
                self.confirm = Some((root, url.to_owned()));
                return;
            }
            Err(e) => (
                false,
                ui_format!(
                    lang,
                    "安装失败  {}\n{}",
                    "Installation failed  {}\n{}",
                    path.display(),
                    lang.error(&e)
                ),
            ),
        };
        self.message = Some(result);
    }
    fn choice(&mut self, ui: &mut egui::Ui, label: &str, root: &Path, url: &str, lang: Language) {
        ui.horizontal_wrapped(|ui| {
            if ui.button(label).clicked() {
                self.run(root.to_owned(), url, false, lang);
            }
            ui.label(root.join("tmux-portfolio/SKILL.md").display().to_string());
        });
    }
    pub(super) fn show(&mut self, ctx: &egui::Context, url: &str, lang: Language) {
        if !self.open {
            return;
        }
        let mut open = true;
        let url = if url.is_empty() {
            skill::DEFAULT_URL
        } else {
            url
        };
        if self.confirm.as_ref().is_some_and(|(_, old)| old != url) {
            self.confirm = None;
            self.message = Some((
                false,
                lang.pick(
                    "MCP 地址已变化，请重新选择目标",
                    "The MCP address changed. Select the target again.",
                )
                .into(),
            ));
        }
        egui::Window::new(lang.pick("安装 Skill", "Install Skill"))
            .open(&mut open)
            .collapsible(false)
            .default_width(560.)
            .vscroll(true)
            .show(ctx, |ui| {
                ui.heading(crate::NAME);
                ui.label(lang.pick("选择目标后将写入 tmux-portfolio/SKILL.md。安装不会修改 Agent 的 MCP 配置。", "Pick a target to write tmux-portfolio/SKILL.md. Your MCP client settings stay unchanged."));
                ui.horizontal_wrapped(|ui| {
                    ui.monospace(url);
                    if ui.button(lang.pick("复制 MCP 地址", "Copy MCP URL")).clicked() {
                        ctx.copy_text(url.to_owned());
                    }
                });
                ui.separator();
                let home = env::home_dir().filter(|p| p.is_absolute());
                if let Some((root, _)) = &self.confirm {
                    let root = root.clone();
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        lang.pick("已有同名文件，内容不同。覆盖将替换原有修改。", "A different SKILL.md already exists. Overwriting will replace your changes."),
                    );
                    ui.label(root.join("tmux-portfolio/SKILL.md").display().to_string());
                    ui.horizontal(|ui| {
                        if ui.button(lang.pick("取消", "Cancel")).clicked() {
                            self.confirm = None;
                        }
                        if ui.button(lang.pick("确认覆盖", "Overwrite")).clicked() {
                            self.run(root, url, true,lang);
                        }
                    });
                } else {
                    if let Some(home) = home.as_deref() {
                        let claude = env::var_os("CLAUDE_CONFIG_DIR")
                            .map(PathBuf::from)
                            .filter(|p| p.is_absolute())
                            .unwrap_or_else(|| home.join(".claude"));
                        self.choice(ui, lang.pick("安装到 Claude", "Install for Claude"), &claude.join("skills"), url, lang);
                        let codex = env::var_os("CODEX_HOME")
                            .map(PathBuf::from)
                            .filter(|p| p.is_absolute())
                            .unwrap_or_else(|| home.join(".codex"));
                        let root = if self.legacy {
                            codex.join("skills")
                        } else {
                            home.join(".agents/skills")
                        };
                        self.choice(ui, lang.pick("安装到 Codex", "Install for Codex"), &root, url,lang);
                        ui.checkbox(
                            &mut self.legacy,
                            ui_format!(lang, "Codex 改用 {}", "Use {} for Codex", codex.join("skills").display()),
                        );
                    } else {
                        ui.label(lang.pick("未找到主目录，请使用自定义目录。", "Home directory unavailable. Choose a custom directory."));
                    }
                    ui.separator();
                    ui.strong(lang.pick("自定义目录", "Custom directory"));
                    ui.label(lang.pick("选择存放各个 Skill 的父目录，程序会创建 tmux-portfolio 子目录。", "Select the parent skills directory. A tmux-portfolio subdirectory will be created."));
                    ui.horizontal_wrapped(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.custom)
                                .desired_width(330.)
                                .hint_text(lang.pick("绝对路径或 ~/ 开头的路径", "Absolute path or path starting with ~/")),
                        );
                        if ui.button(lang.pick("选择目录", "Browse")).clicked() {
                            match super::pick_directory(lang.pick("选择 skills 父目录", "Choose a skills directory"),lang) {
                                Ok(Some(path)) => self.custom = path,
                                Ok(None) => {}
                                Err(e) => self.message = Some((false, e.to_string())),
                            }
                        }
                    });
                    match skill::custom_root(&self.custom, home.as_deref()) {
                        Ok(root) => self.choice(ui, lang.pick("安装到此目录", "Install here"), &root, url,lang),
                        Err(e) if !self.custom.is_empty() => {
                            ui.label(lang.error(&e));
                        }
                        _ => {}
                    }
                }
                if let Some((ok, msg)) = &self.message {
                    ui.separator();
                    ui.colored_label(
                        if *ok {
                            ui.visuals().hyperlink_color
                        } else {
                            ui.visuals().warn_fg_color
                        },
                        msg,
                    );
                    if *ok {
                        ui.label(
                            lang.pick("重新加载 Agent 或打开新会话。连接 MCP 后可调用 relay.help 查阅指南。", "Reload the agent or open a new session. Call relay.help after connecting to MCP."),
                        );
                    }
                }
            });
        if !open {
            self.dismiss();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, PointerButton, RawInput, Shape};
    #[test]
    fn install_from_window() {
        // Use a child with an isolated home so even a misplaced click cannot touch real skills.
        if env::var_os("TMUX_PORTFOLIO_SKILL_TEST_HOME").is_none() {
            let temp = tempfile::tempdir().unwrap();
            let exit = std::process::Command::new(env::current_exe().unwrap())
                .args(["--exact", "ui::installer::tests::install_from_window"])
                .env("HOME", temp.path())
                .env("TMUX_PORTFOLIO_SKILL_TEST_HOME", temp.path())
                .env_remove("CLAUDE_CONFIG_DIR")
                .env_remove("CODEX_HOME")
                .status()
                .unwrap();
            assert!(exit.success());
            return;
        }
        let home = PathBuf::from(env::var_os("TMUX_PORTFOLIO_SKILL_TEST_HOME").unwrap());
        assert_eq!(env::home_dir().unwrap(), home);
        let ctx = egui::Context::default();
        let mut panel = Installer {
            open: true,
            custom: home.join("custom").display().to_string(),
            ..Default::default()
        };
        let mut frame = |events| {
            ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| panel.show(ctx, skill::DEFAULT_URL, Language::Zh),
            )
        };
        let mut click = |label: &str| {
            frame(vec![]);
            let output = frame(vec![]);
            let pos = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == label => {
                        Some(t.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing button {label}"));
            for pressed in [true, false] {
                frame(vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ]);
            }
        };
        for (button, folder) in [
            ("安装到 Claude", ".claude/skills"),
            ("安装到 Codex", ".agents/skills"),
            ("安装到此目录", "custom"),
        ] {
            click(button);
            assert!(
                home.join(folder).join("tmux-portfolio/SKILL.md").is_file(),
                "{button}"
            );
        }
        let path = home.join("custom/tmux-portfolio/SKILL.md");
        std::fs::write(&path, "mine").unwrap();
        click("安装到此目录");
        click("取消");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine");
        click("安装到此目录");
        click("确认覆盖");
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains(skill::DEFAULT_URL));
    }
}
