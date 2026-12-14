use super::*;
use crate::{policy::Config, storage::Query};
use serde_json::json;

#[derive(Default)]
pub(super) struct Console {
    stats: Value,
    health: Value,
    ai: Value,
    ai_draft: Value,
    confirm_ai: bool,
    edit_ai: bool,
    ai_notice: String,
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
        "apiUrl" => lang.pick("本机地址", "Local URL"),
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
            ui.add_sized([180., 24.], egui::Label::new(label(field, lang)));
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
                            .desired_width(430.),
                    )
                    .changed()
                {
                    *v = json!(input.split('\n').map(str::to_owned).collect::<Vec<_>>());
                }
            } else {
                let mut input = text(v).to_string();
                let edit = if matches!(field, "command" | "requirements" | "description") {
                    egui::TextEdit::multiline(&mut input).desired_rows(2)
                } else {
                    egui::TextEdit::singleline(&mut input)
                };
                if ui.add(edit.desired_width(460.)).changed() {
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
                    self.ai_draft = request(Admin::Config)?["ai"].take();
                }
                self.ai = request(Admin::AiStatus)?;
            }
            4 => {
                if self.kind.is_empty() {
                    self.kind = "commands".into()
                }
                self.reload()?;
            }
            5 => {
                if self.config.is_null() {
                    self.preview = None;
                    self.config = request(Admin::Config)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    pub(super) fn overview(&mut self, ui: &mut egui::Ui, lang: Language) -> Result<()> {
        let mut refresh = false;
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            refresh = ui
                .button(lang.pick("刷新指标", "Refresh metrics"))
                .clicked();
            if ui
                .button(lang.pick("验证并备份数据库", "Verify and back up database"))
                .clicked()
            {
                action = Some(Admin::Backup);
            }
        });
        if let Some(a) = action {
            self.sim_result = request(a)?;
            refresh = true;
        }
        if refresh {
            self.enter(3)?;
        }
        if self.sim_result["path"].is_string() {
            ui.label(ui_format!(
                lang,
                "备份已校验  {}",
                "Backup verified  {}",
                text(&self.sim_result["path"])
            ));
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            let cell = (ui.available_width() - ui.spacing().item_spacing.x * 6.) / 7.;
            for (label, key) in [
                (lang.pick("活动终端", "Active"), "activeSessionCount"),
                (lang.pick("待审批", "Approvals"), "pendingApprovalCount"),
                (lang.pick("今日命令", "Today"), "todayCommandCount"),
                (lang.pick("已通过", "Approved"), "todayApproved"),
                (lang.pick("已拒绝", "Rejected"), "todayRejected"),
                (lang.pick("超时", "Timeouts"), "todayTimeout"),
                (lang.pick("传输中", "Transfers"), "activeTransfers"),
            ] {
                egui::Frame::group(ui.style())
                    .fill(ui.visuals().window_fill)
                    .inner_margin(9)
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width((cell - 21.).max(55.));
                            ui.small(label);
                            ui.colored_label(
                                ui.visuals().hyperlink_color,
                                RichText::new(self.stats[key].to_string()).size(24.),
                            );
                        });
                    });
            }
        });
        ui.label(ui_format!(
            lang,
            "累计 {} 条  ·  平均执行 {:.1} ms  ·  系统负载 {}",
            "{} commands  ·  Average {:.1} ms  ·  System load {}",
            self.stats["commandCount"],
            self.stats["avgDurationMs"].as_f64().unwrap_or(0.),
            text(&self.stats["loadAverage"])
                .split_whitespace()
                .take(3)
                .collect::<Vec<_>>()
                .join("   ")
        ));
        ui.columns(2, |cols| {
            for (col, (name, key)) in cols.iter_mut().zip([
                (
                    lang.pick("风险分布", "Risk distribution"),
                    "riskDistribution",
                ),
                (lang.pick("近七日", "Last 7 days"), "daily"),
            ]) {
                egui::Frame::group(col.style())
                    .fill(col.visuals().window_fill)
                    .inner_margin(14)
                    .show(col, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(name).size(17.).strong());
                        chart(ui, &self.stats[key], lang);
                    });
            }
        });
        ui.collapsing(lang.pick("近 24 小时", "Last 24 hours"), |ui| {
            chart(ui, &self.stats["hourly"], lang)
        });
        ui.collapsing(lang.pick("网络计数", "Network counters"), |ui| {
            ui.monospace(text(&self.stats["network"]));
        });
        ui.collapsing(
            lang.pick("工作区与终端健康检查", "Workspace and terminal health"),
            |ui| show(ui, &self.health),
        );
        ui.separator();
        ui.heading(lang.pick("最近命令", "Recent commands"));
        if rows(&self.stats["recentCommands"]).is_empty() {
            ui.label(lang.pick("暂无命令记录", "No commands recorded"));
        }
        for row in rows(&self.stats["recentCommands"]) {
            ui.label(format!(
                "{}    {}    {}",
                text(&row["riskLevel"]),
                text(&row["status"]),
                short(text(&row["command"]))
            ));
        }
        Ok(())
    }
    pub(super) fn ai_settings(&mut self, ui: &mut egui::Ui, lang: Language) -> Result<()> {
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
        });
        ui.label(lang.pick("仅支持本机 HTTP 接口。启用后模型可审核非严重普通命令，创建终端仍需人工批准。", "A local HTTP model can review non-critical commands. Creating a terminal always requires human approval."));
        if self.ai_draft.is_null() {
            if ui
                .button(lang.pick("重新读取配置", "Reload configuration"))
                .clicked()
            {
                self.enter(6)?;
            }
            return Ok(());
        }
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
            if !self.edit_ai {
                ui.monospace(text(&self.ai_draft["apiUrl"]));
                ui.label(text(&self.ai_draft["model"]));
            }
        });
        if !self.edit_ai {
            return Ok(());
        }
        let previous = self.ai_draft.clone();
        for field in ["enabled", "apiUrl", "model", "requestFormat"] {
            editor(ui, field, &mut self.ai_draft[field], 6, lang);
        }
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
        let mut action = None;
        let mut reload = false;
        let mut save = false;
        ui.horizontal_wrapped(|ui| {
            if self.confirm_ai {
                save = ui
                    .button(lang.pick(
                        "确认保存并取消待批、排队及传输任务",
                        "Save and cancel pending requests, queued jobs and transfers",
                    ))
                    .clicked();
                if ui.button(lang.pick("取消", "Cancel")).clicked() {
                    self.confirm_ai = false;
                }
            } else {
                if ui
                    .button(lang.pick("保存 AI 配置", "Save AI settings"))
                    .clicked()
                {
                    self.confirm_ai = true;
                }
                reload = ui
                    .button(lang.pick("放弃修改", "Discard changes"))
                    .clicked();
                if ui
                    .button(lang.pick("测试已保存接口", "Test saved API"))
                    .clicked()
                {
                    action = Some(Admin::AiTest);
                }
                if ui.button(lang.pick("刷新状态", "Refresh status")).clicked() {
                    action = Some(Admin::AiStatus);
                }
                if ui
                    .button(lang.pick("恢复审核队列", "Resume queue"))
                    .clicked()
                {
                    action = Some(Admin::AiReset);
                }
            }
        });
        if reload {
            self.ai_draft = request(Admin::Config)?["ai"].take();
            self.ai_notice.clear();
        }
        if save {
            self.confirm_ai = false;
            let mut cfg: Config = serde_json::from_value(request(Admin::Config)?)?;
            cfg.ai = serde_json::from_value(self.ai_draft.clone())?;
            cfg.ai.validate()?;
            request(Admin::Configure {
                config: Box::new(cfg),
            })?;
            self.ai_notice = lang.pick("AI 配置已保存", "AI settings saved").into();
            action = Some(Admin::AiStatus);
        }
        if let Some(a) = action {
            self.ai = request(a)?;
            match self.ai["lastTest"]["status"].as_str() {
                Some("testing") => {
                    self.ai_notice = lang
                        .pick(
                            "正在测试已保存的接口，请刷新状态查看结果。",
                            "Testing the saved endpoint. Refresh status for results.",
                        )
                        .into()
                }
                Some("success") => {
                    self.ai_notice = lang
                        .pick("接口连接测试成功", "Connection test passed")
                        .into()
                }
                Some("failed") => {
                    self.ai_notice = ui_format!(
                        lang,
                        "接口连接测试失败  {}",
                        "Connection test failed  {}",
                        text(&self.ai["lastTest"]["error"])
                    )
                }
                _ => {}
            }
        }
        if !self.ai_notice.is_empty() {
            ui.colored_label(ui.visuals().hyperlink_color, &self.ai_notice);
        }
        ui.collapsing(
            lang.pick(
                "审核队列与连接测试结果",
                "Review queue and connection test results",
            ),
            |ui| show(ui, &self.ai),
        );
        Ok(())
    }
    pub(super) fn policy(&mut self, ui: &mut egui::Ui, root: &str, lang: Language) -> Result<()> {
        let mut reload = false;
        let mut save = false;
        ui.horizontal_wrapped(|ui| {
            for (i, title) in [
                lang.pick("服务", "Service"),
                lang.pick("评分", "Scoring"),
                lang.pick("风险与名单", "Risk & lists"),
                lang.pick("命令模板", "Templates"),
                lang.pick("脱密", "Redaction"),
                lang.pick("工作区", "Workspace"),
            ]
            .iter()
            .enumerate()
            {
                ui.selectable_value(&mut self.group, i, *title);
            }
        });
        ui.horizontal_wrapped(|ui| {
            reload = ui
                .button(lang.pick("放弃更改并刷新", "Discard changes and reload"))
                .clicked();
            if self.confirm {
                save = ui
                    .button(lang.pick(
                        "确认保存并取消待批及传输",
                        "Save and cancel pending requests and transfers",
                    ))
                    .clicked();
                if ui.button(lang.pick("取消", "Cancel")).clicked() {
                    self.confirm = false;
                }
            } else if ui
                .button(lang.pick("校验并保存策略", "Validate and save policy"))
                .clicked()
            {
                self.confirm = true;
            }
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
        if self.group == 4 {
            if self.sample_workspace.is_empty() && self.preview_root != root {
                self.preview = None;
            }
            ui.strong(lang.pick("脱密测试", "Redaction preview"));
            ui.label(lang.pick(
                "使用当前草稿中启用的规则，不保存配置、不执行命令。测试内容只在管理窗口中处理。",
                "Preview enabled draft rules locally. This does not save changes or run commands.",
            ));
            ui.horizontal(|ui| {
                ui.label(lang.pick("工作区", "Workspace"));
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.sample_workspace).hint_text(
                            if root.is_empty() {
                                lang.pick("留空仅测试全局规则", "Blank for global rules only")
                            } else {
                                root
                            },
                        ),
                    )
                    .changed()
                {
                    self.preview = None;
                }
            });
            if ui
                .add(
                    egui::TextEdit::multiline(&mut self.sample)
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
            ui.horizontal_wrapped(|ui| {
                ui.label(lang.pick("模拟已保存策略", "Simulate saved policy"));
                ui.text_edit_singleline(&mut self.simulation);
                ui.checkbox(&mut self.sim_raw, lang.pick("直发", "Raw input"));
            });
            if ui
                .button(lang.pick("仅评估，不执行", "Evaluate only"))
                .clicked()
            {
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
        ui.separator();
        if self.config.is_null() {
            return Ok(());
        }
        if self.group == 0 {
            ui.label(lang.pick("人工模式逐条审批，半自动模式放行低危或白名单操作，自动模式放行非严重操作。创建终端始终由人批准。", "Manual mode requires approval for each command. Assisted mode allows low-risk or allowlisted actions. Automatic mode allows non-critical actions. New terminals always need human approval."));
            for (k, v) in self.config.as_object_mut().unwrap() {
                if !v.is_object() && !v.is_array() {
                    editor(ui, k, v, self.group, lang)
                }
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
                ui.label(
                    lang.pick("内置风险评分默认生效。导入后可编辑，硬拒绝始终保留。低危白名单需要手动导入。", "Built-in risk rules are active by default. Import them to edit. Hard blocks always apply. Import the low-risk allowlist separately."),
                );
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
            }
            let previous =
                (key == "redaction" && self.preview.is_some()).then(|| self.config[key].clone());
            let records = self.config[key].as_array_mut().unwrap();
            if ui.button(lang.pick("添加一项", "Add item")).clicked() {
                records.insert(0, new);
            }
            let mut remove = None;
            for (i, row) in records.iter_mut().enumerate() {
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
                        if ui.button(lang.pick("移除这一项", "Remove item")).clicked() {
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
    }
    pub(super) fn records(&mut self, ui: &mut egui::Ui, lang: Language) -> Result<()> {
        let mut refresh = false;
        ui.horizontal_wrapped(|ui| {
            for (key, title) in [
                ("commands", lang.pick("命令", "Command")),
                ("audit", lang.pick("审计", "Audit")),
                ("sessions", lang.pick("会话", "Sessions")),
                ("frames", lang.pick("输出录制", "Output")),
                ("ai", lang.pick("AI 审核", "AI reviews")),
            ] {
                if ui
                    .selectable_value(&mut self.kind, key.into(), title)
                    .clicked()
                {
                    self.selected.clear();
                    self.batch.clear();
                    self.recording = Value::Null;
                    refresh = true;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (name, value, width) in [
                (lang.pick("搜索", "Search"), &mut self.search, 180.),
                (lang.pick("终端 ID", "Terminal ID"), &mut self.session, 240.),
                (
                    lang.pick("状态或事件", "Status or event"),
                    &mut self.status,
                    100.,
                ),
                (lang.pick("风险等级", "Risk level"), &mut self.level, 75.),
            ] {
                ui.add(
                    egui::TextEdit::singleline(value)
                        .hint_text(name)
                        .desired_width(width),
                );
            }
            refresh |= ui.button(lang.pick("查询", "Search")).clicked();
        });
        if refresh {
            self.offset = 0;
            self.reload()?;
        }
        let mut page_changed = false;
        ui.horizontal_wrapped(|ui| {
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
            ui.label(ui_format!(
                lang,
                "第 {} 页",
                "Page {}",
                self.offset / 30 + 1
            ));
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
        });
        if page_changed {
            self.reload()?;
        }
        let mut export = false;
        let mut recording = false;
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.output)
                    .desired_width(360.)
                    .hint_text(
                        lang.pick("保存到新文件，支持 .json 或 .csv", "New .json or .csv file"),
                    ),
            );
            export = ui
                .button(lang.pick("导出全部匹配记录", "Export matches"))
                .clicked();
            recording = ui
                .add_enabled(
                    !self.session.is_empty(),
                    egui::Button::new(lang.pick("导出指定会话时间线", "Export timeline")),
                )
                .clicked();
        });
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
        if !self.batch.is_empty() && !matches!(self.batch.as_str(), "close" | "purge" | "revoke") {
            ui.label(&self.batch);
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
                            lang.pick("清除已关闭会话及历史", "Purge closed sessions and history"),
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
                lang.pick("会话时间线与执行结果", "Session timeline and results"),
                |ui| show(ui, &self.recording),
            );
        }
        ui.separator();
        if rows(&self.page["items"]).is_empty() {
            ui.add_space(20.);
            ui.vertical_centered(|ui| {
                ui.label(lang.pick("暂无匹配的记录", "No matching records"));
            });
        }
        let mut view = None;
        for (i, row) in rows(&self.page["items"]).iter().enumerate() {
            let id = text(&row["id"]);
            let summary = [
                "createdAt",
                "at",
                "atMs",
                "alias",
                "riskLevel",
                "status",
                "event",
                "command",
                "output",
            ]
            .iter()
            .filter_map(|k| match &row[k] {
                Value::Null => None,
                Value::String(s) => Some(short(s)),
                v => Some(v.to_string()),
            })
            .collect::<Vec<_>>()
            .join("   ");
            ui.push_id((self.kind.clone(), i, self.offset), |ui| {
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
                ui.collapsing(summary, |ui| show(ui, row));
            });
        }
        if let Some(id) = view {
            self.session = id.clone();
            self.recording = request(Admin::Recording { id })?;
        }
        Ok(())
    }
}
fn chart(ui: &mut egui::Ui, data: &Value, lang: Language) {
    if let Some(entries) = data.as_object() {
        if entries.is_empty() {
            ui.label(lang.pick("暂无数据", "No data"));
            return;
        }
        let max = entries
            .values()
            .filter_map(Value::as_u64)
            .max()
            .unwrap_or(1)
            .max(1);
        for (k, v) in entries {
            ui.add(
                egui::ProgressBar::new(v.as_u64().unwrap_or(0) as f32 / max as f32)
                    .text(format!("{k}    {v}"))
                    .fill(ui.visuals().selection.bg_fill),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn render_management_pages() {
        let ctx = egui::Context::default();
        let mut config = Config::default();
        config.seed("risk").unwrap();
        let mut console = Console {
            ai_draft: json!(config.ai),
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
                        console.policy(ui, "/tmp", lang).unwrap();
                        console.ai_settings(ui, lang).unwrap();
                        console.overview(ui, lang).unwrap();
                        console.records(ui, lang).unwrap();
                    });
                });
                assert!(!frame.shapes.is_empty());
            }
        }
    }
}
