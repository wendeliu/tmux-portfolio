use super::theme::{rgb, Palette};
use super::*;
use egui::{vec2, Color32, Frame, Margin, Ui};
mod overview;
use crate::{policy::Config, storage::Query};
use serde_json::json;

#[derive(Default)]
pub(super) struct Console {
    stats: Value,
    health: Value,
    ai: Value,
    ai_draft: Value,
    saved_ai_url: String,
    confirm_ai: bool,
    edit_ai: bool,
    ai_notice: String,
    model_key: String,
    clear_model_key: bool,
    ai_refresh: Option<Instant>,
    agent_draft: Value,
    config: Value,
    group: usize,
    search: String,
    session: String,
    status: String,
    level: String,
    kind: String,
    page: Value,
    offset: usize,
    output: String,
    simulation: String,
    sample: String,
    sample_workspace: String,
    preview: Option<Result<(String, usize), String>>,
    preview_root: String,
    sim_raw: bool,
    sim_result: Value,
    confirm: bool,
    selected: Vec<String>,
    batch: String,
    recording: Value,
    pub(super) reasons: std::collections::HashMap<String, String>,
}
fn panel<R>(ui: &mut Ui, p: Palette, body: impl FnOnce(&mut Ui) -> R) -> R {
    chrome::card(p)
        .inner_margin(Margin::symmetric(15, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            body(ui)
        })
        .inner
}

fn title(ui: &mut Ui, name: &str) {
    ui.label(RichText::new(name).size(17.).strong());
}

fn tab(ui: &mut Ui, selected: bool, name: &str, p: Palette) -> bool {
    let color = if selected { p.accent } else { p.muted };
    let r = ui.selectable_label(selected, RichText::new(name).color(color));
    if selected {
        ui.painter().hline(
            r.rect.shrink(9.).x_range(),
            r.rect.bottom() - 1.,
            (2., color),
        );
    }
    r.clicked()
}

fn button_width(ui: &Ui, label: &str) -> f32 {
    ui.painter()
        .layout_no_wrap(
            label.into(),
            egui::TextStyle::Button.resolve(ui.style()),
            Color32::WHITE,
        )
        .size()
        .x
        .ceil()
        + 2. * ui.spacing().button_padding.x
}

fn tone(ui: &Ui, value: &str) -> Color32 {
    let v = ui.visuals();
    match value {
        "low" | "active" | "approved" | "completed" => {
            if v.dark_mode {
                rgb(0x62d9b5)
            } else {
                rgb(0x087860)
            }
        }
        "medium" | "pending" | "expired" => v.warn_fg_color,
        "high" => {
            if v.dark_mode {
                rgb(0xff9969)
            } else {
                rgb(0xb44510)
            }
        }
        "critical" | "rejected" | "denied" | "failed" => v.error_fg_color,
        _ => v.weak_text_color(),
    }
}

fn badge(ui: &mut Ui, value: &str, width: f32) {
    let color = tone(ui, value);
    ui.allocate_ui_with_layout(
        vec2(width, 25.),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_width(width);
            Frame::new()
                .fill(color.gamma_multiply(0.12))
                .corner_radius(6)
                .inner_margin(Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.label(RichText::new(value).color(color).size(13.));
                });
        },
    );
}

fn command_summary(ui: &mut Ui, row: &Value) {
    if let Some(alias) = row["alias"].as_str() {
        ui.label(short(alias));
    }
    badge(ui, text(&row["riskLevel"]), 70.);
    badge(ui, text(&row["status"]), 92.);
    ui.add(egui::Label::new(RichText::new(short(text(&row["command"]))).monospace()).wrap());
}

fn show(ui: &mut egui::Ui, v: &Value) {
    ui.add(
        egui::Label::new(RichText::new(serde_json::to_string_pretty(v).unwrap()).monospace())
            .wrap()
            .selectable(true),
    );
}
fn optional(v: &str) -> Option<String> {
    (!v.is_empty()).then(|| v.trim().to_owned())
}
fn short(v: &str) -> String {
    v.chars().take(72).collect()
}
fn label(field: &str, lang: Language) -> &str {
    match field {
        "enabled" => lang.pick("启用", "Enabled"),
        "autoReview" => lang.pick("AI 自动审批", "AI auto-review"),
        "copilotEnabled" => "Terminal Copilot",
        "advancedCopilotEnabled" => "Advanced Copilot",
        "reviewMode" => lang.pick("审查模式", "Review mode"),
        "directSendMode" => lang.pick("直发策略", "Raw input policy"),
        "transferReviewMode" => lang.pick("传输策略", "Transfer policy"),
        "idleTimeoutMin" => lang.pick("空闲回收（分钟，0 关闭）", "Idle minutes (0 disables)"),
        "approvalTimeoutSec" => lang.pick("审批有效期（秒）", "Approval timeout (s)"),
        "maxSessions" => lang.pick("最大会话数", "Session limit"),
        "recording" => lang.pick("录制 Agent 会话输出", "Record agent output"),
        "delegationEnabled" => lang.pick("相同命令短期免复审", "Reuse recent approvals"),
        "delegationWindowMin" => lang.pick("免复审时长（分钟）", "Reuse window (min)"),
        "level" => lang.pick("等级", "Level"),
        "pattern" => lang.pick("匹配内容", "Pattern"),
        "matchType" => lang.pick("匹配方式", "Match type"),
        "weight" => lang.pick("分数", "Weight"),
        "name" => lang.pick("名称", "Name"),
        "reason" => lang.pick("原因", "Reason"),
        "description" => lang.pick("说明", "Description"),
        "command" => lang.pick("命令", "Command"),
        "allowDirectSend" => lang.pick("允许直发", "Allow direct input"),
        "category" => lang.pick("分类", "Category"),
        "kind" => lang.pick("类型", "Type"),
        "targetIds" => lang.pick(
            "工作区路径（每行一条，空为全局）",
            "Workspaces (one per line, blank for all)",
        ),
        "target" => lang.pick("工作区路径（空为全局）", "Workspace (blank for all)"),
        "path" => lang.pick("绝对路径", "Absolute path"),
        "keyword" => lang.pick("关键词", "Keyword"),
        "wholeWord" => lang.pick("完整单词", "Whole words"),
        "caseSensitive" => lang.pick("区分大小写", "Case sensitive"),
        "label" => lang.pick("标签", "Label"),
        "priority" => lang.pick("优先级", "Priority"),
        "sortOrder" => lang.pick("排序", "Sort order"),
        "deniedTools" => lang.pick("禁止工具（每行一个）", "Blocked tools (one per line)"),
        "apiUrl" => lang.pick("模型接口地址", "Model endpoint"),
        "requestFormat" => lang.pick("接口格式", "API format"),
        "requirements" => lang.pick("审核要求", "Review instructions"),
        "model" => lang.pick("模型", "Model"),
        "historyCount" => lang.pick("上下文记录数", "History entries"),
        "failureThreshold" => lang.pick("连续失败暂停次数", "Pause after failures"),
        "retryCount" => lang.pick("失败重试次数", "Retries"),
        "timeoutSec" => lang.pick("超时（秒）", "Timeout (s)"),
        "scoring" => lang.pick("评分", "Scoring"),
        "thresholds" => lang.pick("风险阈值", "Risk thresholds"),
        "levelScores" => lang.pick("各等级分值", "Scores by level"),
        "segmentPenaltyPerSegment" => lang.pick("复合命令每段加分", "Points per segment"),
        "backgroundPenalty" => lang.pick("后台执行加分", "Background penalty"),
        "noMatchScore" => lang.pick("未匹配时分值", "Unmatched score"),
        "low" => lang.pick("低", "Low"),
        "medium" => lang.pick("中", "Medium"),
        "high" => lang.pick("高", "High"),
        "critical" => lang.pick("严重", "Critical"),
        _ => field,
    }
}
fn option_label(option: &str, lang: Language) -> &str {
    match option {
        "" => lang.pick("继承", "Inherit"),
        "manual" => lang.pick("人工", "Manual"),
        "semi" => lang.pick("半自动", "Assisted"),
        "auto" => lang.pick("自动", "Automatic"),
        "require" => lang.pick("需审批", "Require approval"),
        "deny" => lang.pick("拒绝", "Deny"),
        "risk" => lang.pick("风险", "Risk"),
        "whitelist" => lang.pick("白名单", "Allowlist"),
        "blacklist" => lang.pick("黑名单", "Blocklist"),
        "hard_blacklist" => lang.pick("强制禁止", "Hard block"),
        "literal" => lang.pick("字面文本", "Literal"),
        "regex" => lang.pick("正则表达式", "Regex"),
        "prefix" => lang.pick("前缀", "Prefix"),
        "exact" => lang.pick("精确匹配", "Exact"),
        "low" | "medium" | "high" | "critical" => label(option, lang),
        _ => option,
    }
}

fn editor(ui: &mut egui::Ui, field: &str, v: &mut Value, group: usize, lang: Language) {
    ui.push_id(field, |ui| {
        let choices: &[&str] = match field {
            "reviewMode" if group == 5 => &["", "manual", "semi", "auto"],
            "reviewMode" => &["manual", "semi", "auto"],
            "directSendMode" => &["require", "deny", "auto"],
            "transferReviewMode" => &["require", "deny"],
            "kind" => &["risk", "whitelist", "blacklist", "hard_blacklist"],
            "level" => &["", "low", "medium", "high", "critical"],
            "matchType" if group == 4 => &["literal", "regex"],
            "matchType" => &["exact", "prefix", "regex"],
            "requestFormat" => &["custom-json", "openai-chat", "anthropic-messages"],
            _ => &[],
        };
        if v.is_object() {
            egui::CollapsingHeader::new(label(field, lang))
                .default_open(true)
                .show(ui, |ui| {
                    for (k, value) in v.as_object_mut().unwrap() {
                        editor(ui, k, value, group, lang)
                    }
                });
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if group == 6 {
                ui.add_sized([180., 24.], egui::Label::new(label(field, lang)));
            } else {
                ui.allocate_ui_with_layout(
                    vec2(200., 30.),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_width(200.);
                        ui.add(egui::Label::new(label(field, lang)).wrap());
                    },
                );
            }
            let width = if group == 6 {
                460.
            } else {
                ui.available_size_before_wrap().x - 12.
            };
            if !choices.is_empty() {
                let mut value = text(v).to_string();
                for &option in choices {
                    if ui
                        .selectable_value(&mut value, option.into(), option_label(option, lang))
                        .changed()
                    {
                        *v = if value.is_empty() {
                            Value::Null
                        } else {
                            json!(value)
                        };
                    }
                }
            } else if let Some(flag) = v.as_bool() {
                let mut checked = flag;
                if ui.checkbox(&mut checked, "").changed() {
                    *v = json!(checked);
                }
            } else if let Some(i) = v.as_i64() {
                let mut n = i;
                if ui.add(egui::DragValue::new(&mut n)).changed() {
                    *v = json!(n);
                }
            } else if let Some(items) = v.as_array() {
                let mut input = items.iter().map(text).collect::<Vec<_>>().join("\n");
                if ui
                    .add(
                        egui::TextEdit::multiline(&mut input)
                            .desired_rows(2)
                            .desired_width(if group == 6 { 430. } else { width }),
                    )
                    .changed()
                {
                    *v = json!(input.split('\n').map(str::to_owned).collect::<Vec<_>>());
                }
            } else {
                let mut input = text(v).to_string();
                let edit = if matches!(field, "command" | "requirements" | "description") {
                    egui::TextEdit::multiline(&mut input).desired_rows(2)
                } else if field == "apiUrl" {
                    egui::TextEdit::singleline(&mut input)
                        .hint_text("https://api.example.com/v1/chat/completions")
                } else if field == "model" {
                    egui::TextEdit::singleline(&mut input)
                        .hint_text(lang.pick("服务商提供的模型 ID", "Provider model ID"))
                } else {
                    egui::TextEdit::singleline(&mut input)
                };
                if ui.add(edit.desired_width(width)).changed() {
                    *v = if field == "target" && input.trim().is_empty() {
                        Value::Null
                    } else {
                        json!(input)
                    };
                }
            }
        });
    });
}
fn test_masks(masks: &Value, workspace: &str, sample: &str) -> Result<(String, usize)> {
    let config = Config {
        redaction: serde_json::from_value(masks.clone())?,
        ..Default::default()
    };
    crate::policy::Policy::new(config)?.preview(workspace, sample)
}
impl Console {
    pub(super) fn clear_notices(&mut self) {
        self.batch.clear();
        if matches!(self.preview, Some(Err(_))) {
            self.preview = None;
        }
        self.ai_notice.clear();
        self.sim_result = Value::Null;
    }
    fn query(&self) -> Query {
        Query {
            kind: self.kind.clone(),
            search: optional(&self.search),
            session_id: optional(&self.session),
            status: optional(&self.status),
            risk: optional(&self.level),
            limit: 30,
            offset: self.offset,
            ..Default::default()
        }
    }
    fn reload(&mut self) -> Result<()> {
        self.page = request(Admin::Query {
            query: self.query(),
        })?;
        Ok(())
    }
    pub(super) fn enter(&mut self, page: usize) -> Result<()> {
        self.confirm = false;
        self.confirm_ai = false;
        match page {
            3 => {
                self.stats = request(Admin::Stats)?;
                self.health = request(Admin::Health)?;
            }
            6 => {
                if self.ai_draft.is_null() {
                    self.load_ai_config()?;
                }
                self.ai = request(Admin::AiStatus)?;
            }
            4 => {
                if self.kind.is_empty() {
                    self.kind = "commands".into()
                }
                self.reload()?;
            }
            5 if self.config.is_null() => {
                self.preview = None;
                self.config = request(Admin::Config)?;
            }
            _ => {}
        }
        Ok(())
    }
    pub(super) fn open_ai_history(&mut self) -> Result<()> {
        self.kind = "ai".into();
        self.offset = 0;
        self.search.clear();
        self.session.clear();
        self.status.clear();
        self.level.clear();
        self.enter(4)
    }

    pub(super) fn ai_settings(&mut self, ui: &mut egui::Ui, lang: Language) -> Result<bool> {
        if self
            .ai_refresh
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(2))
        {
            self.ai_refresh = Some(Instant::now());
            // Rendering and editing remain available when the background service is offline.
            if let Ok(status) = request(Admin::AiStatus) {
                self.ai = status;
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(lang.pick("AI 审核 API", "AI review API"))
                    .size(18.)
                    .strong(),
            );
            ui.label(if self.ai["enabled"] == true {
                lang.pick("已开启", "Enabled")
            } else {
                lang.pick("未开启", "Disabled")
            });
            if self.ai["copilotEnabled"] == true {
                ui.label(if self.ai["advancedCopilotEnabled"] == true {
                    lang.pick("Advanced Copilot 已开启", "Advanced Copilot on")
                } else {
                    lang.pick("终端 Copilot 已开启", "Terminal Copilot on")
                });
            }
            if let Some(origin) = self.ai["endpointOrigin"].as_str() {
                let kind = if self.ai["external"] == true {
                    lang.pick("外部 HTTPS", "External HTTPS")
                } else {
                    lang.pick("本机", "Local")
                };
                let saved = lang.pick("已保存", "Saved");
                ui.weak(format!("{saved}  ·  {kind}  ·  {origin}"));
            }
        });
        ui.label(lang.pick(
            "启用后，AI 可审批所有待批请求，包括终端授权、严重风险命令和文件传输。黑名单始终拦截。",
            "AI can decide all pending requests, including access, critical commands and transfers. Blocklists always apply.",
        ));
        if self.ai_draft.is_null() {
            if ui
                .button(lang.pick("重新读取配置", "Reload configuration"))
                .clicked()
            {
                self.enter(6)?;
            }
            return Ok(false);
        }
        let mut history = false;
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(if self.edit_ai {
                    lang.pick("收起配置", "Hide settings")
                } else {
                    lang.pick("配置 API", "Configure API")
                })
                .clicked()
            {
                self.edit_ai = !self.edit_ai;
                self.confirm_ai = false;
            }
            history = ui
                .button(lang.pick("查看 AI 审核历史", "AI review history"))
                .clicked();
        });
        if self.edit_ai {
            self.ai_form(ui, lang)?;
        }
        if !self.ai_notice.is_empty() {
            ui.colored_label(ui.visuals().hyperlink_color, &self.ai_notice);
        }
        self.ai_status(ui, lang)?;
        Ok(history)
    }

    fn load_ai_config(&mut self) -> Result<()> {
        self.ai_draft = request(Admin::Config)?["ai"].take();
        self.saved_ai_url = text(&self.ai_draft["apiUrl"]).to_owned();
        Ok(())
    }

    fn select_ai_service(&mut self, external: bool) {
        let default = crate::reviewer::AiConfig::default();
        self.ai_draft["apiUrl"] = if external {
            json!("")
        } else {
            json!(default.api_url)
        };
        self.ai_draft["model"] = if external {
            json!("")
        } else {
            json!(default.model)
        };
        if !external {
            self.ai_draft["requestFormat"] = json!(default.request_format);
        }
        self.model_key.clear();
        self.clear_model_key = false;
        self.confirm_ai = false;
    }

    fn ai_form(&mut self, ui: &mut egui::Ui, lang: Language) -> Result<()> {
        let previous = self.ai_draft.clone();
        let external = !matches!(
            crate::reviewer::destination(text(&previous["apiUrl"])),
            Ok((_, false))
        );
        ui.horizontal_wrapped(|ui| {
            ui.add_sized(
                [180., 24.],
                egui::Label::new(lang.pick("模型服务", "Model service")),
            );
            if ui
                .selectable_label(!external, lang.pick("本机", "Local"))
                .clicked()
                && external
            {
                self.select_ai_service(false);
            }
            if ui
                .selectable_label(external, lang.pick("外部 HTTPS", "External HTTPS"))
                .clicked()
                && !external
            {
                self.select_ai_service(true);
            }
        });
        editor(ui, "autoReview", &mut self.ai_draft["enabled"], 6, lang);
        editor(
            ui,
            "copilotEnabled",
            &mut self.ai_draft["copilotEnabled"],
            6,
            lang,
        );
        let copilot = self.ai_draft["copilotEnabled"] == true;
        ui.add_enabled_ui(copilot, |ui| {
            editor(
                ui,
                "advancedCopilotEnabled",
                &mut self.ai_draft["advancedCopilotEnabled"],
                6,
                lang,
            );
        });
        let sharing = copilot && self.ai_draft["advancedCopilotEnabled"] == true;
        let notice = lang.pick(
            "Advanced Copilot 会随命令生成和边栏提问发送主窗格脱密后的可见内容，包括 SSH 输出，最多 40 行、8 KiB。脱密规则可能遗漏敏感信息。",
            "Advanced Copilot sends redacted visible text from the main pane with each command request and chat question, including SSH output, up to 40 lines and 8 KiB. Redaction can miss sensitive data.",
        );
        if sharing {
            ui.colored_label(ui.visuals().warn_fg_color, notice);
        } else {
            ui.weak(notice);
        }
        for field in ["apiUrl", "model", "requestFormat"] {
            editor(ui, field, &mut self.ai_draft[field], 6, lang);
        }
        ui.weak(lang.pick(
            "Copilot 独立于自动审批。新终端中用 //需求 生成待确认的命令，用 ??问题 提问并保留焦点，单独输入 ?? 切换焦点。追问时会附带最近 6 轮对话。",
            "Copilot works independently of AI review. In a new terminal, use //request to draft a command or ??question to ask without moving focus. Enter ?? alone to switch panes. Follow-ups include up to six recent turns.",
        ));
        let url = text(&self.ai_draft["apiUrl"]).trim();
        let changed_endpoint = url != self.saved_ai_url.trim();
        if url != text(&previous["apiUrl"]).trim() {
            self.model_key.clear();
            self.clear_model_key = false;
        }
        let valid = match crate::reviewer::destination(url) {
            Ok((origin, true)) => {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    ui_format!(
                        lang,
                        "外部审核服务  {origin}",
                        "External reviewer  {origin}"
                    ),
                );
                true
            }
            Ok((_, false)) => true,
            Err(_) => {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    lang.pick(
                        "请输入完整接口地址。外部服务必须使用 HTTPS。",
                        "Enter the full endpoint URL. External services require HTTPS.",
                    ),
                );
                false
            }
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(lang.pick("模型 API 密钥", "Model API key"));
            let key = ui.add_enabled(
                !self.clear_model_key,
                egui::TextEdit::singleline(&mut self.model_key)
                    .password(true)
                    .hint_text(
                        if changed_endpoint && self.ai["credentialConfigured"] == true {
                            lang.pick(
                                "新接口需重新填写或清除密钥",
                                "Enter a new key or clear the saved key",
                            )
                        } else if self.ai["credentialConfigured"] == true {
                            lang.pick("已保存，留空沿用", "Saved. Leave blank to keep it.")
                        } else {
                            lang.pick("可选", "Optional")
                        },
                    ),
            );
            let clear = ui.checkbox(
                &mut self.clear_model_key,
                lang.pick("清除已保存密钥", "Clear saved key"),
            );
            if key.changed() || clear.changed() {
                self.confirm_ai = false;
            }
        });
        if !changed_endpoint && self.ai["usingEnvironmentKey"] == true {
            ui.label(lang.pick(
                "使用启动时的 AI_REVIEW_API_KEY，仅限原接口。",
                "Using AI_REVIEW_API_KEY for the original endpoint.",
            ));
        }
        ui.weak(lang.pick("自动审批仅发送脱密后的操作、相关路径、用途、风险、所选历史和审核要求，不附带文件内容和终端输出。","Auto-review sends filtered actions, relevant paths, purposes, risks, history and instructions. It excludes file contents and terminal output."));
        ui.collapsing(
            lang.pick(
                "审核要求、超时与重试",
                "Review instructions, timeout and retries",
            ),
            |ui| {
                for field in [
                    "requirements",
                    "historyCount",
                    "timeoutSec",
                    "retryCount",
                    "failureThreshold",
                ] {
                    editor(ui, field, &mut self.ai_draft[field], 6, lang);
                }
            },
        );
        if previous != self.ai_draft {
            self.ai_notice.clear();
            self.confirm_ai = false;
        }
        let mut test = false;
        let mut reload = false;
        let mut save = false;
        ui.horizontal_wrapped(|ui| {
            if self.confirm_ai {
                save = ui
                    .button(lang.pick(
                        "确认保存，现有 AI 请求转人工",
                        "Save and move current AI reviews to manual review",
                    ))
                    .clicked();
                if ui.button(lang.pick("取消", "Cancel")).clicked() {
                    self.confirm_ai = false;
                }
            } else {
                if ui
                    .add_enabled(
                        valid,
                        egui::Button::new(lang.pick("保存 AI 配置", "Save AI settings")),
                    )
                    .clicked()
                {
                    self.confirm_ai = true;
                }
                reload = ui
                    .button(lang.pick("放弃修改", "Discard changes"))
                    .clicked();
                test = ui
                    .add_enabled(
                        valid && self.ai["lastTest"]["status"] != "testing",
                        egui::Button::new(lang.pick("测试当前配置", "Test current settings")),
                    )
                    .clicked();
            }
        });
        if reload {
            self.load_ai_config()?;
            self.model_key.clear();
            self.clear_model_key = false;
            self.ai_notice.clear();
        }
        if save || test {
            let config = Box::new(serde_json::from_value(self.ai_draft.clone())?);
            let model_api_key = if self.clear_model_key {
                Some(String::new())
            } else if self.model_key.trim().is_empty() {
                None
            } else {
                Some(self.model_key.clone())
            };
            if test {
                self.ai = request(Admin::AiTestDraft {
                    config,
                    model_api_key,
                })?;
                self.ai_notice.clear();
            } else {
                request(Admin::AiConfigure {
                    config,
                    model_api_key,
                })?;
                self.model_key.clear();
                self.clear_model_key = false;
                self.confirm_ai = false;
                self.saved_ai_url = text(&self.ai_draft["apiUrl"]).to_owned();
                self.ai_notice = lang.pick("AI 配置已保存", "AI settings saved").into();
                self.ai = request(Admin::AiStatus)?;
            }
        }
        Ok(())
    }

    fn ai_status(&mut self, ui: &mut egui::Ui, lang: Language) -> Result<()> {
        let test = &self.ai["lastTest"];
        match test["status"].as_str() {
            Some("testing") => {
                ui.label(lang.pick("正在测试模型接口…", "Testing the model endpoint…"));
            }
            Some("success" | "failed") => {
                let title = if test["decisionParsed"] == true {
                    lang.pick("连接成功，决策可解析", "Connected. Decision parsed.")
                } else if test["ok"] == true {
                    lang.pick(
                        "接口可达，未收到有效审批决策",
                        "Endpoint reachable. No valid decision received.",
                    )
                } else {
                    lang.pick("接口测试失败", "Endpoint test failed")
                };
                ui.strong(title);
                ui.weak(format!(
                    "{}  ·  {}  ·  {}",
                    text(&test["apiUrl"]),
                    text(&test["model"]),
                    text(&test["requestFormat"])
                ));
                ui.label(format!(
                    "HTTP {}  ·  {} ms  ·  {}",
                    test["httpStatus"]
                        .as_u64()
                        .map_or("—".into(), |n| n.to_string()),
                    test["elapsedMs"].as_u64().unwrap_or(0),
                    test["decision"]
                        .as_str()
                        .or(test["errorCode"].as_str())
                        .unwrap_or("")
                ));
                if let Some(error) = test["error"].as_str() {
                    ui.label(if lang == Language::En {
                        error
                    } else {
                        match text(&test["errorCode"]) {
                            "AI_PARSE" => {
                                "请让模型返回包含 decision（approve 或 reject）的 JSON 对象。"
                            }
                            "AI_CONNECT" => "无法连接，请检查地址、网络及 TLS 证书。",
                            "AI_TIMEOUT" => "请求超时，请检查接口或增加超时时间。",
                            "AI_HTTP" => match test["httpStatus"].as_u64() {
                                Some(401 | 403) => "请检查模型密钥及调用权限。",
                                Some(404) => "请检查接口路径和模型名称。",
                                Some(429) => "请检查调用额度或稍后重试。",
                                Some(300..=399) => "禁止自动跳转，请填写最终接口地址。",
                                _ => "请检查模型、接口格式和服务状态。",
                            },
                            _ => error,
                        }
                    });
                }
            }
            _ => {}
        }
        let mut action = None;
        ui.collapsing(lang.pick("按 Agent 设置审核", "Per-agent review"), |ui| {
            let agents = rows(&self.ai["agents"]);
            if agents.is_empty() {
                ui.label(lang.pick("当前没有已连接的 Agent","No connected agents"));
                return;
            }
            ui.weak(lang.pick("仅当前连接有效。留空沿用全局要求，修改后该连接正在审核的请求转人工。",
                "Applies to this connection. Blank instructions inherit the global ones. Changes move its current reviews to manual review."));
            for agent in agents {
                let id = text(&agent["id"]);
                ui.push_id(id,|ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(text(&agent["name"]));
                        ui.monospace(id);
                        ui.label(if agent["enabled"] == true {lang.pick("跟随全局开关","Follow global switch")} else {lang.pick("停用 AI","AI off")});
                        if ui.button(lang.pick("编辑","Edit")).clicked() {
                            self.agent_draft=agent.clone();
                        }
                    });
                    if text(&self.agent_draft["id"])==id {
                        for field in ["enabled","requirements"] {
                            editor(ui,field,&mut self.agent_draft[field],6,lang);
                        }
                        ui.horizontal(|ui| {
                            if ui.button(lang.pick("保存连接设置","Save for connection")).clicked(){
                                action=Some(Admin::AiAgent{agent:id.to_owned(),enabled:self.agent_draft["enabled"]==true,
                                    requirements:text(&self.agent_draft["requirements"]).to_owned()});
                            }
                            if ui.button(lang.pick("取消","Cancel")).clicked(){self.agent_draft=Value::Null;}
                        });
                    }
                });
            }
        });
        ui.collapsing(lang.pick("实时审核队列", "Live review queue"), |ui| {
            let queue = rows(&self.ai["queue"]);
            if queue.is_empty() {
                ui.label(lang.pick("当前没有 AI 审核请求", "No AI reviews in progress"));
            }
            for row in queue {
                ui.push_id(text(&row["requestId"]), |ui| {
                    let state = match text(&row["state"]) {
                        "reviewing" => lang.pick("审核中", "Reviewing"),
                        "retry" => lang.pick("等待重试", "Retry pending"),
                        _ => lang.pick("排队中", "Queued"),
                    };
                    ui.label(format!(
                        "{state}   {}   {}   {}/{}   {} · {}",
                        text(&row["tool"]),
                        text(&row["alias"]),
                        row["attempt"],
                        row["maxAttempts"],
                        text(&row["riskLevel"]),
                        row["riskScore"]
                    ));
                    ui.weak(format!(
                        "{}   ·   {}",
                        text(&row["agent"]),
                        text(&row["requestId"])
                    ));
                    ui.monospace(text(&row["command"]));
                    ui.label(text(&row["purpose"]));
                    ui.separator();
                });
            }
        });
        ui.collapsing(lang.pick("熔断状态", "Circuit status"), |ui| {
            let Some(circuits) = self.ai["circuits"].as_object().filter(|c| !c.is_empty()) else {
                ui.label(lang.pick(
                    "没有连续失败的连接",
                    "No connections with consecutive failures",
                ));
                return;
            };
            if ui.button(lang.pick("复位全部", "Reset all")).clicked() {
                action = Some(Admin::AiReset);
            }
            for (agent, circuit) in circuits {
                ui.push_id(agent, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.monospace(agent);
                        if circuit["openedAt"].is_number() {
                            ui.label(lang.pick("已熔断，回退人工", "Paused. Manual review."));
                        }
                        ui.label(format!(
                            "{}/{}",
                            circuit["failures"], self.ai["failureThreshold"]
                        ));
                        if ui.button(lang.pick("复位", "Reset")).clicked() {
                            action = Some(Admin::AiResetAgent {
                                agent: agent.clone(),
                            });
                        }
                    });
                    ui.label(text(&circuit["lastError"]));
                });
            }
        });
        if let Some(action) = action {
            let edited = matches!(action, Admin::AiAgent { .. });
            self.ai = request(action)?;
            if edited {
                self.agent_draft = Value::Null;
            }
        }
        Ok(())
    }
    pub(super) fn policy(
        &mut self,
        ui: &mut Ui,
        root: &str,
        lang: Language,
        theme: Theme,
    ) -> Result<()> {
        let p = theme.colors();
        let groups = [
            lang.pick("服务", "Service"),
            lang.pick("评分", "Scoring"),
            lang.pick("风险与名单", "Risk & lists"),
            lang.pick("命令模板", "Templates"),
            lang.pick("脱密", "Redaction"),
            lang.pick("工作区", "Workspace"),
        ];
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 5.;
            for (i, name) in groups.iter().enumerate() {
                if tab(ui, self.group == i, name, p) {
                    self.group = i;
                }
            }
        });
        panel(ui, p, |ui| self.policy_preview(ui, root, lang, p))?;
        panel(ui, p, |ui| {
            let mut reload = false;
            let mut save = false;
            ui.horizontal_wrapped(|ui| {
                title(
                    ui,
                    match self.group {
                        0 => lang.pick("审批与权限", "Review and access"),
                        1 => lang.pick("风险评分", "Risk scoring"),
                        _ => groups[self.group],
                    },
                );
                if self.confirm && ui.available_size_before_wrap().x < lang.pick(435., 665.) {
                    ui.end_row();
                }
                ui.with_layout(
                    egui::Layout::right_to_left(egui::Align::Center).with_main_wrap(true),
                    |ui| {
                        if self.confirm {
                            if ui.button(lang.pick("取消", "Cancel")).clicked() {
                                self.confirm = false;
                            }
                            save = ui
                                .button(
                                    RichText::new(lang.pick(
                                        "确认保存并取消待批及传输",
                                        "Save and cancel pending requests and transfers",
                                    ))
                                    .color(ui.visuals().error_fg_color),
                                )
                                .clicked();
                        } else if theme
                            .primary(ui, lang.pick("校验并保存策略", "Validate and save policy"))
                            .clicked()
                        {
                            self.confirm = true;
                        }
                        reload = ui
                            .button(lang.pick("放弃更改并刷新", "Discard changes and reload"))
                            .clicked();
                    },
                );
            });
            if reload {
                self.preview = None;
                self.config = request(Admin::Config)?;
                self.confirm = false;
            }
            if save {
                let mut config: Config = serde_json::from_value(self.config.clone())?;
                for r in &mut config.rules {
                    r.target_ids.retain(|p| !p.is_empty())
                }
                for t in &mut config.templates {
                    t.target_ids.retain(|p| !p.is_empty())
                }
                for w in &mut config.workspaces {
                    w.denied_tools.retain(|p| !p.is_empty())
                }
                config.ai = serde_json::from_value(request(Admin::Config)?["ai"].take())?;
                request(Admin::Configure {
                    config: Box::new(config),
                })?;
                self.preview = None;
                self.config = request(Admin::Config)?;
                self.confirm = false;
                self.sim_result = json!({"status":lang.pick("已保存", "Saved")});
            }
            ui.separator();
            if self.config.is_null() {
                return Ok(());
            }
            if self.group == 0 {
                ui.colored_label(p.muted, lang.pick(
                    "默认逐条审批，半自动模式放行低危或白名单操作，自动模式放行符合条件的非严重操作。启用 AI 后，所有待批请求均可交给模型审批。",
                    "Assisted mode allows low-risk or allowlisted actions. Automatic mode allows eligible non-critical actions. An enabled AI reviewer can decide all pending requests in any mode.",
                ));

                for field in [
                    "reviewMode",
                    "directSendMode",
                    "transferReviewMode",
                    "approvalTimeoutSec",
                    "delegationEnabled",
                    "delegationWindowMin",
                ] {
                    editor(ui, field, &mut self.config[field], self.group, lang);
                }
                ui.separator();
                title(ui, lang.pick("会话与录制", "Sessions and recording"));
                for field in ["maxSessions", "idleTimeoutMin", "recording"] {
                    editor(ui, field, &mut self.config[field], self.group, lang);
                }
            } else if self.group == 1 {
                editor(ui, "scoring", &mut self.config["scoring"], self.group, lang);
            } else {
                let (key, new) = match self.group {
                    2 => (
                        "rules",
                        json!({"name":"","matchType":"exact","pattern":"","reason":"","kind":"blacklist","level":null,"weight":0,"enabled":true,"targetIds":[],"sortOrder":0}),
                    ),
                    3 => (
                        "templates",
                        json!({"name":"","category":"","description":"","command":"","allowDirectSend":false,"enabled":true,"targetIds":[]}),
                    ),
                    4 => (
                        "redaction",
                        json!({"label":"","keyword":"","description":"","matchType":"literal","caseSensitive":true,"wholeWord":false,"priority":0,"target":null,"enabled":true}),
                    ),
                    _ => (
                        "workspaces",
                        json!({"name":"","path":root,"reviewMode":null,"description":"","deniedTools":[],"enabled":true}),
                    ),
                };
                if key == "rules" {
                    ui.colored_label(p.muted, lang.pick(
                        "内置风险评分默认生效。导入后可编辑，硬拒绝始终保留。低危白名单需要手动导入。",
                        "Built-in risk rules are active by default. Import them to edit. Hard blocks always apply. Import the low-risk allowlist separately.",
                    ));
                    ui.horizontal_wrapped(|ui| -> Result<()> {
                        for (kind, label) in [
                            ("risk", lang.pick("导入内置风险规则", "Import risk rules")),
                            (
                                "whitelist",
                                lang.pick("导入低危白名单", "Import low-risk allowlist"),
                            ),
                        ] {
                            if ui.button(label).clicked() {
                                let mut cfg: Config = serde_json::from_value(self.config.clone())?;
                                cfg.seed(kind)?;
                                self.config = serde_json::to_value(cfg)?;
                            }
                        }
                        Ok(())
                    })
                    .inner?;
                }
                let previous = (key == "redaction" && self.preview.is_some())
                    .then(|| self.config[key].clone());
                let records = self.config[key].as_array_mut().unwrap();
                if ui.button(lang.pick("添加一项", "Add item")).clicked() {
                    records.insert(0, new);
                }
                let mut remove = None;
                for (i, row) in records.iter_mut().enumerate() {
                    ui.separator();
                    let name = row["name"]
                        .as_str()
                        .or_else(|| row["label"].as_str())
                        .unwrap_or("");
                    let title = format!(
                        "{}  {}  {}",
                        if row["enabled"] == true { "●" } else { "○" },
                        if key == "redaction" {
                            text(&row["keyword"])
                        } else {
                            option_label(text(&row["kind"]), lang)
                        },
                        if name.is_empty() {
                            lang.pick("新建", "New")
                        } else {
                            name
                        }
                    );
                    egui::CollapsingHeader::new(title)
                        .id_salt((key, i))
                        .default_open(name.is_empty())
                        .show(ui, |ui| {
                            for (k, val) in row.as_object_mut().unwrap() {
                                editor(ui, k, val, self.group, lang)
                            }
                            if ui
                                .button(
                                    RichText::new(lang.pick("移除这一项", "Remove item"))
                                        .color(ui.visuals().error_fg_color),
                                )
                                .clicked()
                            {
                                remove = Some(i);
                            }
                        });
                }
                if let Some(i) = remove {
                    records.remove(i);
                }
                if previous.is_some_and(|v| v != self.config[key]) {
                    self.preview = None;
                }
            }
            Ok(())
        })
    }

    fn policy_preview(
        &mut self,
        ui: &mut Ui,
        root: &str,
        lang: Language,
        p: Palette,
    ) -> Result<()> {
        if self.group == 4 {
            if self.sample_workspace.is_empty() && self.preview_root != root {
                self.preview = None;
            }
            title(ui, lang.pick("脱密测试", "Redaction preview"));
            ui.colored_label(p.muted,lang.pick(
                "使用当前草稿中启用的规则，不保存配置、不执行命令。测试内容只在管理窗口中处理。",
                "Preview enabled draft rules locally. This does not save changes or run commands.",
            ));
            ui.horizontal(|ui| {
                ui.label(lang.pick("工作区", "Workspace"));
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.sample_workspace)
                            .desired_width(f32::INFINITY)
                            .margin(Margin::symmetric(9, 6))
                            .hint_text(if root.is_empty() {
                                lang.pick("留空仅测试全局规则", "Blank for global rules only")
                            } else {
                                root
                            }),
                    )
                    .changed()
                {
                    self.preview = None;
                }
            });
            if ui
                .add(
                    egui::TextEdit::multiline(&mut self.sample)
                        .margin(Margin::symmetric(9, 6))
                        .desired_width(f32::INFINITY)
                        .desired_rows(3)
                        .hint_text(lang.pick(
                            "输入要测试的原文，可粘贴多行",
                            "Type or paste sample text here",
                        )),
                )
                .changed()
            {
                self.preview = None;
            }
            ui.horizontal(|ui| {
                if ui
                    .button(lang.pick("测试脱密", "Preview redaction"))
                    .clicked()
                {
                    let workspace = if self.sample_workspace.is_empty() {
                        root
                    } else {
                        &self.sample_workspace
                    };
                    self.preview_root = workspace.to_owned();
                    self.preview = Some(
                        test_masks(&self.config["redaction"], workspace, &self.sample)
                            .map_err(|e| lang.error(&e)),
                    );
                }
                if ui.button(lang.pick("清空测试", "Clear preview")).clicked() {
                    self.sample.clear();
                    self.preview = None;
                }
            });
            match &self.preview {
                Some(Ok((output, count))) => {
                    ui.label(ui_format!(
                        lang,
                        "脱密结果 · 替换 {count} 处",
                        "Redacted text · {count} replacements"
                    ));
                    ui.add(
                        egui::Label::new(egui::RichText::new(output).monospace())
                            .wrap()
                            .selectable(true),
                    );
                }
                Some(Err(e)) => {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        ui_format!(lang, "请检查脱密规则  {e}", "Check redaction rules  {e}"),
                    );
                }
                None => {}
            }
        } else {
            let evaluate = ui
                .horizontal_wrapped(|ui| {
                    ui.strong(lang.pick("模拟已保存策略", "Simulate saved policy"));
                    let evaluate = lang.pick("仅评估，不执行", "Evaluate only");
                    let raw = lang.pick("直发", "Raw input");
                    let width = ui.available_size_before_wrap().x
                        - 18.
                        - 2. * ui.spacing().item_spacing.x
                        - button_width(ui, evaluate)
                        - button_width(ui, raw);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.simulation)
                            .font(egui::TextStyle::Monospace)
                            .margin(Margin::symmetric(9, 7))
                            .hint_text(lang.pick("输入命令", "Enter a command"))
                            .desired_width(width),
                    );
                    ui.checkbox(&mut self.sim_raw, raw);
                    ui.button(evaluate).clicked()
                })
                .inner;
            if evaluate {
                let (tool, args) = if self.sim_raw {
                    ("shell.send", json!({"data":self.simulation,"raw":true}))
                } else {
                    ("shell.exec", json!({"command":self.simulation}))
                };
                self.sim_result = request(Admin::Simulate {
                    workspace: root.into(),
                    tool: tool.into(),
                    args,
                })?;
            }
        }
        if !self.sim_result.is_null() {
            let mut result = self.sim_result.clone();
            if let Some(reasons) = result.get_mut("reasons") {
                *reasons = lang.reasons(reasons);
            }
            ui.label(result.to_string());
        }
        Ok(())
    }
    pub(super) fn records(&mut self, ui: &mut Ui, lang: Language, theme: Theme) -> Result<()> {
        let p = theme.colors();
        let mut refresh = false;
        let mut export = false;
        let mut recording = false;
        panel(ui, p, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (key, title) in [
                    ("commands", lang.pick("命令", "Command")),
                    ("audit", lang.pick("审计", "Audit")),
                    ("sessions", lang.pick("会话", "Sessions")),
                    ("frames", lang.pick("输出录制", "Output")),
                    ("ai", lang.pick("AI 审核", "AI reviews")),
                ] {
                    if tab(ui, self.kind == key, title, p) {
                        self.kind = key.into();
                        self.selected.clear();
                        self.batch.clear();
                        self.recording = Value::Null;
                        refresh = true;
                    }
                }
            });

            ui.horizontal(|ui| {
                let search = lang.pick("查询", "Search");
                let width = (ui.available_width()
                    - button_width(ui, search)
                    - 4. * ui.spacing().item_spacing.x)
                    / 4.;
                for (name, value) in [
                    (lang.pick("搜索", "Search"), &mut self.search),
                    (lang.pick("终端 ID", "Terminal ID"), &mut self.session),
                    (lang.pick("状态或事件", "Status or event"), &mut self.status),
                    (lang.pick("风险等级", "Risk level"), &mut self.level),
                ] {
                    ui.add(
                        egui::TextEdit::singleline(value)
                            .hint_text(name)
                            .margin(Margin::symmetric(9, 7))
                            .desired_width(width - 18.),
                    );
                }
                refresh |= theme.primary(ui, search).clicked();
            });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(p.muted, lang.pick("导出到", "Export to"));
                let matches = lang.pick("导出全部匹配记录", "Export matches");
                let timeline = lang.pick("导出指定会话时间线", "Export timeline");
                let width = ui.available_size_before_wrap().x
                    - 20.
                    - 2. * ui.spacing().item_spacing.x
                    - button_width(ui, matches)
                    - button_width(ui, timeline);
                ui.add(
                    egui::TextEdit::singleline(&mut self.output)
                        .margin(Margin::symmetric(9, 7))
                        .desired_width(width)
                        .hint_text(
                            lang.pick("新文件路径（.json 或 .csv）", "New .json or .csv file"),
                        ),
                );
                export = ui.button(matches).clicked();
                recording = ui
                    .add_enabled(!self.session.is_empty(), egui::Button::new(timeline))
                    .clicked();
            });
        });
        if refresh {
            self.offset = 0;
            self.reload()?;
        }
        if export {
            let mut q = self.query();
            q.offset = 0;
            let n = crate::export::all(q, Path::new(&self.output))?;
            self.output.clear();
            self.batch = ui_format!(lang, "已导出 {n} 条", "Exported {n} records");
        }
        if recording {
            let v = request(Admin::Recording {
                id: self.session.clone(),
            })?;
            crate::export::save(Path::new(&self.output), &v)?;
            self.output.clear();
            self.batch = lang.pick("已导出时间线", "Timeline exported").into();
        }
        let mut view = None;
        panel(ui, p, |ui| -> Result<()> {
            let mut page_changed = false;
            ui.horizontal(|ui| {
                title(ui, lang.pick("查询结果", "Results"));
                ui.colored_label(
                    p.muted,
                    ui_format!(
                        lang,
                        "本页 {} 条",
                        "{} on this page",
                        rows(&self.page["items"]).len()
                    ),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            self.page["more"] == true,
                            egui::Button::new(lang.pick("下一页", "Next")),
                        )
                        .clicked()
                    {
                        self.offset += rows(&self.page["items"]).len();
                        page_changed = true;
                    }
                    ui.label(ui_format!(
                        lang,
                        "第 {} 页",
                        "Page {}",
                        self.offset / 30 + 1
                    ));
                    if ui
                        .add_enabled(
                            self.offset > 0,
                            egui::Button::new(lang.pick("上一页", "Previous")),
                        )
                        .clicked()
                    {
                        self.offset = self.offset.saturating_sub(30);
                        page_changed = true;
                    }
                });
            });
            if page_changed {
                self.reload()?;
            }
            if !self.batch.is_empty()
                && !matches!(self.batch.as_str(), "close" | "purge" | "revoke")
            {
                ui.colored_label(p.accent, &self.batch);
            }
            if self.kind == "sessions" && !self.selected.is_empty() {
                let action = ui
                    .horizontal_wrapped(|ui| {
                        ui.label(ui_format!(
                            lang,
                            "已选 {} 条",
                            "{} selected",
                            self.selected.len()
                        ));
                        let actions = [
                            ("revoke", lang.pick("批量收回", "Revoke selected")),
                            ("close", lang.pick("批量结束", "Close selected")),
                            (
                                "purge",
                                lang.pick(
                                    "清除已关闭会话及历史",
                                    "Purge closed sessions and history",
                                ),
                            ),
                        ];
                        for (op, label) in actions {
                            if ui.button(label).clicked() {
                                self.batch = op.into();
                            }
                        }
                        actions.into_iter().find(|(op, _)| *op == self.batch)
                    })
                    .inner;
                if action.is_some_and(|(_, label)| {
                    ui.button(ui_format!(lang, "确认执行 {}", "Confirm {}", label))
                        .clicked()
                }) {
                    let v = request(Admin::Batch {
                        operation: self.batch.clone(),
                        ids: self.selected.clone(),
                    })?;
                    self.selected.clear();
                    self.batch = v.to_string();
                    self.reload()?;
                }
            }
            if !self.recording.is_null() {
                ui.collapsing(
                    lang.pick("会话时间线与审批记录", "Session timeline and approvals"),
                    |ui| show(ui, &self.recording),
                );
            }
            if rows(&self.page["items"]).is_empty() {
                ui.separator();
                ui.add_space(22.);
                ui.vertical_centered(|ui| {
                    ui.colored_label(p.muted, lang.pick("暂无匹配的记录", "No matching records"));
                });
                ui.add_space(22.);
            }

            for (i, row) in rows(&self.page["items"]).iter().enumerate() {
                ui.separator();
                let id = text(&row["id"]);
                ui.push_id((self.kind.as_str(), i, self.offset), |ui| {
                    if self.kind == "sessions" {
                        ui.horizontal(|ui| {
                            let mut selected = self.selected.iter().any(|v| v == id);
                            if ui.checkbox(&mut selected, id).changed() {
                                if selected {
                                    self.selected.push(id.into())
                                } else {
                                    self.selected.retain(|v| v != id)
                                }
                            }
                            if ui
                                .button(lang.pick("查看时间线", "View timeline"))
                                .clicked()
                            {
                                view = Some(id.to_string());
                            }
                        });
                    }
                    history_row(ui, row, &self.kind, lang, p);
                });
            }
            Ok(())
        })?;
        if let Some(id) = view {
            self.session = id.clone();
            self.recording = request(Admin::Recording { id })?;
        }
        Ok(())
    }
}
fn record_time(row: &Value) -> String {
    let timestamp = if let Some(s) = row["createdAt"].as_str() {
        chrono::DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|ts| ts.to_utc())
    } else if let Some(ms) = row["atMs"].as_i64() {
        chrono::DateTime::from_timestamp_millis(ms)
    } else {
        row["at"]
            .as_i64()
            .or_else(|| row["createdAt"].as_i64())
            .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
    };
    timestamp
        .map(|ts| {
            ts.with_timezone(&chrono::Local)
                .format("%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| short(text(&row["createdAt"])))
}

fn history_row(ui: &mut Ui, row: &Value, kind: &str, lang: Language, p: Palette) {
    let at = record_time(row);
    let id = ui.make_persistent_id((&row["id"], &at, text(&row["sessionId"])));
    let mut state =
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
    ui.horizontal(|ui| {
        state.show_toggle_button(ui, egui::collapsing_header::paint_default_icon);
        let r = ui
            .horizontal(|ui| {
                ui.set_width(ui.available_width());
                // The entire summary toggles the selectable JSON below it.
                ui.style_mut().interaction.selectable_labels = false;
                ui.label(RichText::new(at).monospace().size(13.).color(p.muted));
                match kind {
                    "commands" => command_summary(ui, row),
                    "sessions" => {
                        badge(ui, text(&row["status"]), 76.);
                        ui.add(egui::Label::new(short(text(&row["alias"]))).wrap());
                    }
                    "frames" => {
                        ui.add(
                            egui::Label::new(
                                RichText::new(short(text(&row["output"]))).monospace(),
                            )
                            .wrap(),
                        );
                    }
                    "ai" => {
                        ui.add(egui::Label::new(ai_summary(row, lang)).wrap());
                    }
                    _ => {
                        ui.add(egui::Label::new(short(text(&row["event"]))).wrap());
                    }
                }
            })
            .response
            .interact(egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if r.hovered() {
            ui.painter()
                .rect_filled(r.rect.expand(3.), 5, p.accent.gamma_multiply(0.07));
        }
        if r.clicked() {
            state.toggle(ui);
        }
    });
    state.show_body_unindented(ui, |ui| {
        Frame::new()
            .fill(p.bg)
            .corner_radius(p.radius.min(6))
            .inner_margin(10)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                show(ui, row);
            });
    });
}

fn ai_summary(row: &Value, lang: Language) -> String {
    let detail = &row["detail"];
    let event = match text(&row["event"]) {
        "ai_started" => lang.pick("开始审核", "Started"),
        "ai_decision" => lang.pick("模型决策", "Decision"),
        "ai_applied" => lang.pick("已执行决策", "Applied"),
        "ai_skipped" => lang.pick("跳过", "Skipped"),
        "ai_error" => lang.pick("审核失败", "Review failed"),
        "ai_apply_error" => lang.pick("应用失败", "Apply failed"),
        "ai_test" => lang.pick("接口测试", "API test"),
        "ai_reset" => lang.pick("熔断复位", "Circuit reset"),
        "ai_agent_settings" => lang.pick("连接设置", "Agent settings"),
        e => e,
    };
    let mut parts = vec![event.to_owned()];
    if let Some(attempt) = detail["attempt"].as_u64() {
        parts.push(format!("#{attempt}"));
    }
    if let Some(ms) = detail["elapsedMs"].as_u64() {
        parts.push(format!("{ms} ms"));
    }
    for field in ["decision", "errorCode", "status", "command", "reason"] {
        if let Some(value) = detail[field].as_str().filter(|s| !s.is_empty()) {
            parts.push(short(value));
        }
    }
    parts.join("   ")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn switching_review_services_resets_the_destination_and_draft_key() {
        let mut c = Console {
            ai_draft: json!(crate::reviewer::AiConfig::default()),
            model_key: "draft-key".into(),
            confirm_ai: true,
            ..Default::default()
        };
        c.ai_draft["requirements"] = json!("Keep these instructions");
        c.select_ai_service(true);
        assert!(c.model_key.is_empty() && !c.confirm_ai);
        assert_eq!(c.ai_draft["model"], "");
        assert_eq!(c.ai_draft["apiUrl"], "");
        c.ai_draft["apiUrl"] = json!("https://review.example.test/v1/chat/completions");
        c.model_key = "different-key".into();
        c.select_ai_service(false);
        assert_eq!(
            c.ai_draft["apiUrl"],
            crate::reviewer::AiConfig::default().api_url
        );
        assert!(c.model_key.is_empty());
        assert_eq!(c.ai_draft["requirements"], "Keep these instructions");
    }

    #[test]
    fn mask_draft_preview() {
        let rules = json!([{"keyword":"key","label":"K"},{"keyword":"key-value","label":"FULL","target":"/test"},{"keyword":"a[0-9]+","matchType":"regex","label":"ID"}]);
        assert_eq!(
            test_masks(&rules, "/test", "key-value\na12").unwrap(),
            ("«FULL»\n«ID»".into(), 2)
        );
        assert_eq!(
            test_masks(&rules, "/other", "key-value").unwrap(),
            ("«K»-value".into(), 1)
        );
        assert!(test_masks(
            &json!([{"keyword":"[","label":"broken","matchType":"regex"}]),
            "",
            ""
        )
        .is_err());
    }
    #[test]
    fn management_pages_fit_narrow_window() {
        let ctx = egui::Context::default();
        let theme = Theme::Dark;
        theme.apply(&ctx);
        let command = json!({
            "id":"demo", "createdAt":"2026-01-01T08:00:00Z", "riskLevel":"medium",
            "status":"completed", "command":"cargo test --locked --workspace --all-features --verbose --all-targets"
        });
        let mut console = Console {
            config: json!(Config::default()),
            stats: json!({
                "commandCount":1, "riskDistribution":{"medium":1},
                "daily":{(chrono::Local::now().date_naive().to_string()):1},
                "recentCommands":[command]
            }),
            kind: "commands".into(),
            page: json!({"items":[command]}),
            ..Default::default()
        };
        for lang in [Language::Zh, Language::En] {
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    // Minimum window minus the compact sidebar and both margins.
                    let width = 740. - 68. - 2. * 14.;
                    ui.scope(|ui| {
                        ui.set_width(width);
                        console.overview(ui, lang, theme).unwrap();
                        console.records(ui, lang, theme).unwrap();
                        console.policy(ui, "/tmp", lang, theme).unwrap();
                        assert!(ui.min_rect().width() <= width + 1., "{:?}", ui.min_rect());
                    });
                });
            });
        }
    }

    #[test]
    fn render_management_pages() {
        let ctx = egui::Context::default();
        let mut config = Config::default();
        config.seed("risk").unwrap();
        let mut console = Console {
            ai_draft: json!(config.ai),
            ai_refresh: Some(Instant::now()),
            edit_ai: true,
            config: json!(config),
            kind: "commands".into(),
            ..Default::default()
        };
        for theme in Theme::ALL {
            theme.apply(&ctx);
            for (lang, group) in [Language::Zh, Language::En]
                .into_iter()
                .flat_map(|lang| (0..6).map(move |group| (lang, group)))
            {
                console.group = group;
                let frame = ctx.run(Default::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        console.policy(ui, "/tmp", lang, theme).unwrap();
                        console.ai_settings(ui, lang).unwrap();
                        console.overview(ui, lang, theme).unwrap();
                        console.records(ui, lang, theme).unwrap();
                    });
                });
                assert!(!frame.shapes.is_empty());
            }
        }
    }
}
