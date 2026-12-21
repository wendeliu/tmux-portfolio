use crate::{reviewer::AiConfig, terminal::clean};
use anyhow::{ensure, Context, Result};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    path::{Component, Path},
    sync::LazyLock,
};

fn yes() -> bool {
    true
}
fn exact() -> String {
    "exact".into()
}
fn literal() -> String {
    "literal".into()
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Copy, Default)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    #[default]
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Rule {
    pub name: String,
    pub pattern: String,
    pub kind: String,
    #[serde(default = "exact")]
    pub match_type: String,
    #[serde(default)]
    pub weight: u32,
    #[serde(default)]
    pub level: Option<Level>,
    #[serde(default)]
    pub reason: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub target_ids: Vec<String>,
    #[serde(default)]
    pub sort_order: i32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Mask {
    pub keyword: String,
    pub label: String,
    #[serde(default = "literal")]
    pub match_type: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default = "yes")]
    pub case_sensitive: bool,
    #[serde(default)]
    pub whole_word: bool,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub target: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Template {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub target_ids: Vec<String>,
    #[serde(default)]
    pub allow_direct_send: bool,
    #[serde(default = "yes")]
    pub enabled: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Thresholds {
    medium: u32,
    high: u32,
    critical: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scores {
    low: u32,
    medium: u32,
    high: u32,
    critical: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Scoring {
    segment_penalty_per_segment: u32,
    background_penalty: u32,
    no_match_score: u32,
    thresholds: Thresholds,
    level_scores: Scores,
}
impl Default for Scoring {
    fn default() -> Self {
        Self {
            segment_penalty_per_segment: 3,
            background_penalty: 5,
            no_match_score: 5,
            thresholds: Thresholds {
                medium: 15,
                high: 35,
                critical: 60,
            },
            level_scores: Scores {
                low: 5,
                medium: 20,
                high: 40,
                critical: 80,
            },
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Workspace {
    pub path: String,
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub review_mode: Option<String>,
    #[serde(default)]
    pub denied_tools: Vec<String>,
    #[serde(default)]
    pub description: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Config {
    pub review_mode: String,
    pub direct_send_mode: String,
    pub transfer_review_mode: String,
    pub delegation_enabled: bool,
    pub delegation_window_min: u64,
    pub max_sessions: usize,
    pub approval_timeout_sec: u64,
    pub idle_timeout_min: u64,
    pub recording: bool,
    pub rules: Vec<Rule>,
    pub templates: Vec<Template>,
    pub redaction: Vec<Mask>,
    pub scoring: Scoring,
    pub workspaces: Vec<Workspace>,
    pub ai: AiConfig,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            review_mode: "manual".into(),
            direct_send_mode: "require".into(),
            transfer_review_mode: "require".into(),
            delegation_enabled: false,
            delegation_window_min: 5,
            max_sessions: 8,
            approval_timeout_sec: 120,
            idle_timeout_min: 0,
            recording: true,
            rules: vec![],
            templates: vec![],
            redaction: vec![],
            workspaces: vec![],
            scoring: Scoring::default(),
            ai: AiConfig::default(),
        }
    }
}
pub fn defaults(which: &str) -> Result<Vec<Rule>> {
    Ok(serde_json::from_str(match which {
        "risk" => include_str!("../defaults/risk.json"),
        "whitelist" => include_str!("../defaults/whitelist.json"),
        "paths" => include_str!("../defaults/paths.json"),
        _ => anyhow::bail!("unknown defaults"),
    })?)
}
impl Config {
    pub fn seed(&mut self, which: &str) -> Result<usize> {
        let prev = self.rules.len();
        for r in defaults(which)? {
            if !self
                .rules
                .iter()
                .any(|old| old.kind == r.kind && old.name == r.name)
            {
                self.rules.push(r);
            }
        }
        Ok(self.rules.len() - prev)
    }
    pub fn workspace(&self, path: &str) -> Option<&Workspace> {
        self.workspaces.iter().find(|w| w.path == path)
    }
    pub fn mode(&self, path: &str) -> &str {
        self.workspace(path)
            .and_then(|w| w.review_mode.as_deref())
            .unwrap_or(&self.review_mode)
    }
    pub fn allowed(&self, path: &str, tool: &str) -> bool {
        self.workspace(path)
            .is_none_or(|w| w.enabled && !w.denied_tools.iter().any(|t| t == tool))
    }
}
#[derive(Debug, Serialize, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Verdict {
    pub level: Level,
    pub score: u32,
    pub reasons: Vec<String>,
    pub decision: &'static str,
    pub matched_whitelist: Option<String>,
    pub matched_template: Option<String>,
}
impl Verdict {
    fn new(score: u32, level: Level, decision: &'static str, reason: &str) -> Self {
        Self {
            score,
            level,
            decision,
            reasons: vec![reason.to_owned()],
            matched_whitelist: None,
            matched_template: None,
        }
    }
    fn denied(reason: &str) -> Self {
        Self::new(100, Level::Critical, "deny", reason)
    }
    pub fn admission() -> Self {
        Self::new(100, Level::Critical, "pending", "需要逐次审批")
    }
}
fn applies(ids: &[String], root: &str) -> bool {
    ids.is_empty() || ids.iter().any(|v| v == root)
}
pub struct Policy {
    pub config: Config,
    rules: Vec<(Rule, Option<Regex>)>,
    masks: Vec<(Mask, Regex)>,
}
fn compile(pattern: &str, ci: bool) -> Result<Regex> {
    ensure!(
        !pattern.is_empty() && pattern.len() <= 4096,
        "invalid pattern length"
    );
    Ok(RegexBuilder::new(pattern)
        .case_insensitive(ci)
        .size_limit(1024 * 1024)
        .build()?)
}
impl Policy {
    pub fn new(config: Config) -> Result<Self> {
        let c = &config;
        let mode = |s: &str| matches!(s, "manual" | "semi" | "auto");
        ensure!(
            mode(&c.review_mode)
                && matches!(c.direct_send_mode.as_str(), "require" | "deny" | "auto")
                && matches!(c.transfer_review_mode.as_str(), "require" | "deny"),
            "invalid review mode"
        );
        ensure!(
            (1..=128).contains(&c.max_sessions)
                && (1..=3600).contains(&c.approval_timeout_sec)
                && c.idle_timeout_min <= 525600
                && (1..=1440).contains(&c.delegation_window_min),
            "invalid quota or timeout"
        );
        let cfg = &c.scoring;
        let t = &cfg.thresholds;
        let l = &cfg.level_scores;
        ensure!(
            0 < t.medium
                && t.medium < t.high
                && t.high < t.critical
                && t.critical <= 100
                && [
                    cfg.segment_penalty_per_segment,
                    cfg.background_penalty,
                    cfg.no_match_score,
                    l.low,
                    l.medium,
                    l.high,
                    l.critical
                ]
                .iter()
                .all(|v| *v <= 100),
            "invalid scoring"
        );
        c.ai.validate()?;
        let mut seen = HashSet::new();
        for w in &c.workspaces {
            ensure!(
                Path::new(&w.path).is_absolute()
                    && !w.name.trim().is_empty()
                    && !w.name.contains('/')
                    && seen.insert(w.path.clone())
                    && seen.insert(w.name.clone())
                    && w.review_mode.as_deref().is_none_or(mode),
                "invalid or duplicate workspace"
            );
        }
        seen.clear();
        for tpl in &c.templates {
            ensure!(
                !tpl.name.trim().is_empty()
                    && !tpl.command.trim().is_empty()
                    && seen.insert(tpl.name.clone()),
                "invalid or duplicate template"
            );
        }
        ensure!(
            c.rules.len() <= 512 && c.redaction.len() <= 256 && c.templates.len() <= 512,
            "too many rules"
        );
        let mut input = defaults("paths")?;
        for r in defaults("risk")? {
            if r.kind == "hard_blacklist"
                || !c.rules.iter().any(|v| v.kind == r.kind && v.name == r.name)
            {
                input.push(r);
            }
        }
        seen.clear();
        for r in &c.rules {
            ensure!(
                matches!(
                    r.kind.as_str(),
                    "whitelist" | "blacklist" | "hard_blacklist" | "risk"
                ) && !r.name.is_empty()
                    && seen.insert(format!("{}:{}", r.kind, r.name))
                    && r.weight <= 100,
                "invalid or duplicate rule {}",
                r.name
            );
            input.push(r.clone());
        }
        input.sort_by_key(|r| r.sort_order);
        let mut rules = vec![];
        for r in input {
            ensure!(!r.pattern.trim().is_empty(), "empty pattern");
            let re = match r.match_type.as_str() {
                "regex" => Some(
                    compile(&r.pattern, !r.kind.starts_with("path"))
                        .with_context(|| format!("invalid rule {}", r.name))?,
                ),
                "exact" | "prefix" => None,
                _ => anyhow::bail!("invalid matchType"),
            };
            if r.enabled {
                rules.push((r, re));
            }
        }
        let mut masks: Vec<(Mask, Regex)> = vec![];
        for m in &c.redaction {
            let label = m.label.to_lowercase();
            let key = m.keyword.to_lowercase();
            ensure!(
                !label.trim().is_empty()
                    && label.len() <= 128
                    && !key.trim().is_empty()
                    && !label.contains(['«', '»'])
                    && key != label
                    && !label.chars().chain(key.chars()).any(char::is_control),
                "invalid redaction label or keyword"
            );
            let mut pat = match m.match_type.as_str() {
                "literal" => regex::escape(&m.keyword),
                "regex" => m.keyword.clone(),
                _ => anyhow::bail!("invalid redaction type"),
            };
            if m.whole_word {
                pat = format!(r"\b(?:{pat})\b");
            }
            let re = compile(&pat, !m.case_sensitive)
                .map_err(|_| anyhow::anyhow!("invalid redaction expression for {}", m.label))?;
            ensure!(!re.is_match(""), "redaction expression matches empty input");
            if !m.enabled {
                continue;
            }
            for (other, _) in &masks {
                if other.target.is_some() && m.target.is_some() && other.target != m.target {
                    continue;
                }
                let l = other.label.to_lowercase();
                let k = other.keyword.to_lowercase();
                ensure!(
                    !label.contains(&l)
                        && !l.contains(&label)
                        && k != label
                        && l != key
                        && k != key,
                    "conflicting label {}",
                    m.label
                );
            }
            masks.push((m.clone(), re));
        }
        masks.sort_by_key(|(m, _)| std::cmp::Reverse(m.priority));
        Ok(Self {
            config,
            rules,
            masks,
        })
    }
    fn active_masks<'a>(&'a self, root: &'a str) -> impl Iterator<Item = &'a (Mask, Regex)> {
        self.masks
            .iter()
            .filter(move |(m, _)| m.target.as_deref().is_none_or(|t| t == root))
    }
    pub fn labels(&self, root: &str) -> Value {
        let labels: Vec<_> = self
            .active_masks(root)
            .map(|(m, _)| json!({"label":m.label,"description":self.redact(root,&m.description)}))
            .collect();
        json!({"count":labels.len(),"labels":labels,"rules":labels})
    }
    pub fn redact(&self, root: &str, data: &str) -> String {
        self.preview(root, data)
            .map_or_else(|_| "[REDACTED]".into(), |(out, _)| out)
    }
    pub fn preview(&self, root: &str, data: &str) -> Result<(String, usize)> {
        let mut count = 0;
        let mut hits = vec![];
        for (m, re) in self.active_masks(root) {
            for found in re.find_iter(data) {
                if hits.len() >= 200000 {
                    anyhow::bail!("匹配数或输出过大，请分段测试");
                }
                hits.push((found.start(), std::cmp::Reverse(found.end()), &m.label));
            }
        }
        hits.sort_by_key(|h| (h.0, h.1));
        let mut out = String::new();
        let mut pos = 0;
        for (start, std::cmp::Reverse(end), label) in hits {
            if start < pos || end <= start {
                continue;
            }
            out.push_str(&data[pos..start]);
            out.push('«');
            out.push_str(label);
            out.push('»');
            count += 1;
            pos = end;
            if out.len() > 16 * 1024 * 1024 {
                anyhow::bail!("匹配数或输出过大，请分段测试");
            }
        }
        out.push_str(&data[pos..]);
        Ok((out, count))
    }
    pub fn file_bytes(&self, root: &str, data: &[u8]) -> Vec<u8> {
        let mut result = Vec::new();
        for chunk in data.utf8_chunks() {
            let text = crate::terminal::credentials(chunk.valid());
            result.extend_from_slice(self.redact(root, &text).as_bytes());
            result.extend_from_slice(chunk.invalid());
        }
        result
    }
    pub fn output(&self, root: &str, data: &str) -> String {
        self.redact(root, &clean(data))
    }
    pub fn restore(&self, root: &str, input: &str) -> String {
        static LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new("«([^«»]+)»").unwrap());
        LABEL
            .replace_all(input, |cap: &regex::Captures<'_>| {
                self.active_masks(root)
                    .find(|(m, _)| m.label == cap[1])
                    .map_or_else(|| cap[0].to_owned(), |(m, _)| m.keyword.clone())
            })
            .into_owned()
    }
    pub fn templates(&self, roots: &[&str]) -> Value {
        let mut values = vec![];
        for t in &self.config.templates {
            if !t.enabled || !roots.iter().any(|p| applies(&t.target_ids, p)) {
                continue;
            }
            let scrub = |text: &str| {
                roots
                    .iter()
                    .fold(text.to_owned(), |s, p| self.redact(p, &s))
            };
            values.push(json!({"id":t.name,"name":t.name,"category":t.category,"command":scrub(&t.command),"description":scrub(&t.description),"allowDirectSend":t.allow_direct_send}));
        }
        json!({"count":values.len(),"templates":values})
    }
    pub fn assess(&self, root: &str, tool: &str, a: &Value) -> Result<Verdict> {
        self.assess_with_trust(root, tool, a, false)
    }
    pub fn assess_with_trust(
        &self,
        root: &str,
        tool: &str,
        a: &Value,
        trusted_command: bool,
    ) -> Result<Verdict> {
        if !self.config.allowed(root, tool) {
            return Ok(Verdict::denied("工作区禁止此操作"));
        }
        if matches!(
            tool,
            "shell.open" | "shell.attach" | "shell.signal" | "shell.raw"
        ) {
            let operation = match tool {
                "shell.open" | "shell.attach" => format!("{tool} {root}"),
                "shell.signal" => format!("{tool} {}", a["signal"].as_str().unwrap_or_default()),
                _ => tool.to_owned(),
            };
            let verdict = self.score(root, &operation, None, false);
            if verdict.decision == "deny" {
                return Ok(verdict);
            }
            if tool != "shell.raw" {
                return Ok(Verdict::admission());
            }
        }
        if tool == "shell.raw" || a["raw"] == true {
            let mode = self.config.direct_send_mode.as_str();
            if mode == "deny" {
                return Ok(Verdict::denied("禁止直发"));
            }
            if tool == "shell.raw" {
                return Ok(Verdict::admission());
            }
            let input = a["data"].as_str().unwrap_or_default();
            let normalized = input.replace("\r\n", "\n");
            // Raw mode and direct-send templates must not bypass command denials.
            let verdict = self.command_verdict(root, &normalized.replace('\r', "\n"), false);
            if verdict.decision == "deny" {
                return Ok(verdict);
            }
            if !input
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            {
                for t in &self.config.templates {
                    if t.enabled
                        && t.allow_direct_send
                        && applies(&t.target_ids, root)
                        && !normalized.ends_with("\n\n")
                        && normalized.trim_end_matches('\n')
                            == t.command.replace("\r\n", "\n").trim_end_matches('\n')
                    {
                        let mut v = Verdict::new(5, Level::Low, "allow", "允许直发模板");
                        v.matched_template = Some(t.name.clone());
                        return Ok(v);
                    }
                }
            }
            return Ok(Verdict::new(
                100,
                Level::Critical,
                if mode == "auto" { "allow" } else { "pending" },
                "终端原始输入",
            ));
        }
        if tool.starts_with("fs.") {
            let path = Path::new(root).join(a["path"].as_str().context("INVALID_PATH")?);
            ensure!(
                path.starts_with(root)
                    && !path.components().any(|c| matches!(c, Component::ParentDir)),
                "INVALID_PATH"
            );
            let path = path
                .components()
                .collect::<std::path::PathBuf>()
                .to_string_lossy()
                .into_owned();
            let recursive = a["recursive"] == true;
            let pseudo = format!("{tool}{} {path}", if recursive { " -r" } else { "" });
            let mut v = self.score(root, &pseudo, Some((&path, tool, recursive)), false);
            if (recursive || a["overwrite"] == true) && v.decision != "deny" {
                v.level = Level::Critical;
                v.score = v.score.max(80);
                v.decision = "pending";
                v.reasons.push("递归删除或覆盖已有文件".into());
            }
            return Ok(v);
        }
        let payload = a["command"]
            .as_str()
            .or_else(|| a["data"].as_str())
            .context("INVALID_COMMAND")?;
        ensure!(!payload.contains("{SUDOPWD}"), "INVALID_COMMAND");
        let mut verdict = self.command_verdict(root, payload, trusted_command);
        if trusted_command && verdict.decision != "deny" {
            verdict.decision = "allow";
        }
        Ok(verdict)
    }
    fn command_verdict(&self, root: &str, payload: &str, trusted_command: bool) -> Verdict {
        let mut v = self.score(root, payload.trim(), None, trusted_command);
        for line in payload.lines().filter(|s| !s.trim().is_empty()) {
            let line = self.score(root, line.trim(), None, trusted_command);
            if line.decision == "deny" {
                return line;
            }
            if v.decision == "deny" {
                return v;
            }
            if line.level > v.level || (line.decision == "pending" && v.decision == "allow") {
                v = line
            }
        }
        v
    }
    fn score(
        &self,
        root: &str,
        cmd: &str,
        file: Option<(&str, &str, bool)>,
        trusted_command: bool,
    ) -> Verdict {
        let cfg = &self.config.scoring;
        let mut reasons = vec![];
        let mut score = 0;
        let mut floor = Level::Low;
        let mut white = None;
        let mut force = false;
        for (r, re) in &self.rules {
            if (trusted_command && r.kind == "blacklist") || !applies(&r.target_ids, root) {
                continue;
            }
            let subject = if r.kind.starts_with("path") {
                let Some((path, _, _)) = file else { continue };
                path
            } else {
                cmd
            };
            let matched = match &re {
                Some(re) => re.is_match(subject),
                None if r.match_type == "prefix" => subject.starts_with(&r.pattern),
                None => subject == r.pattern,
            };
            if !matched {
                continue;
            }
            let reason = if r.reason.is_empty() {
                &r.name
            } else {
                &r.reason
            };
            match r.kind.as_str() {
                "blacklist" | "hard_blacklist" | "path_deny" => return Verdict::denied(reason),
                "whitelist" => {
                    white.get_or_insert(r);
                }
                "risk" if file.is_some() => {}
                _ => {
                    score += r.weight;
                    floor = floor.max(r.level.unwrap_or_default());
                    reasons.push(reason.clone());
                }
            }
        }
        if let Some((_, op, recursive)) = file {
            if matches!(op, "fs.list" | "fs.stat") {
                return Verdict::new(5, Level::Low, "allow", "只读元数据");
            }
            if matches!(op, "fs.download" | "fs.upload") {
                if self.config.transfer_review_mode == "deny" {
                    return Verdict::denied("禁止传输");
                }
                force = true;
                floor = Level::Critical;
                score += 80;
            } else {
                score += if matches!(op, "fs.get" | "fs.mkdir") {
                    15
                } else {
                    20
                };
            }
            if recursive {
                score += 15;
            }
            reasons.push(op.to_owned());
        } else {
            static SEG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"&&|;|\|\|").unwrap());
            static BLOB: LazyLock<Regex> =
                LazyLock::new(|| Regex::new(r"[A-Za-z0-9+/]{6,}={0,2}").unwrap());
            static CTX: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(r"(?i)\bbase64\s+(-d|--decode)\b|\bopenssl\s+enc\s+[^|]*-d\b|\bpython\d?\s+(-m\s+base64|--decode)|\bperl\s+(-M|use\s+MIME)|\|\s*(sh|bash|zsh|fish|python\d?|perl|ruby)\b|\beval\s*\$?\(|\$\(\s*[^)]*base64").unwrap()
            });
            let n = SEG.split(cmd).filter(|s| !s.trim().is_empty()).count() as u32;
            if n > 1 {
                score += n * cfg.segment_penalty_per_segment;
                reasons.push(format!("复合命令 {n} 段"));
            }
            if cmd.ends_with('&') && !cmd.ends_with("&&") {
                score += cfg.background_penalty;
                reasons.push("后台执行".into());
            }
            if BLOB.is_match(cmd) && CTX.is_match(cmd) {
                score += 25;
                floor = floor.max(Level::Medium);
                reasons.push("可能包含编码混淆".into());
            }
        }
        let t = &cfg.thresholds;
        if reasons.is_empty() {
            score = cfg.no_match_score;
            reasons.push("无危险特征".into());
        }
        let mut level = floor.max(if score >= t.critical {
            Level::Critical
        } else if score >= t.high {
            Level::High
        } else if score >= t.medium {
            Level::Medium
        } else {
            Level::Low
        });
        let mut matched = None;
        if let Some(rule) = white.filter(|_| level != Level::Critical && !force) {
            matched = Some(rule.name.clone());
            level = rule.level.unwrap_or_default();
            let scores = &cfg.level_scores;
            score = match level {
                Level::Low => scores.low,
                Level::Medium => scores.medium,
                Level::High => scores.high,
                Level::Critical => scores.critical,
            };
            reasons = vec![format!("白名单 {}", rule.name)];
        }
        let allow = match self.config.mode(root) {
            "auto" => true,
            "semi" => matched.is_some() || level == Level::Low,
            _ => false,
        };
        Verdict {
            level,
            score: score.min(100),
            reasons,
            decision: if allow && !force && level != Level::Critical {
                "allow"
            } else {
                "pending"
            },
            matched_whitelist: matched,
            matched_template: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn policy(v: Value) -> Policy {
        Policy::new(serde_json::from_value(v).unwrap()).unwrap()
    }
    #[test]
    fn builtins_and_order() {
        let mut config = Config::default();
        assert_eq!(config.seed("risk").unwrap(), 43);
        assert_eq!(config.seed("whitelist").unwrap(), 25);
        assert_eq!(config.seed("risk").unwrap(), 0);
        config.review_mode = "auto".into();
        let p = Policy::new(config).unwrap();
        for (cmd, d) in [
            ("pwd", "allow"),
            ("shutdown", "pending"),
            ("rm -rf /", "deny"),
            ("echo hi\nrm -rf /", "deny"),
        ] {
            assert_eq!(
                p.assess("/tmp", "shell.exec", &json!({"command":cmd}))
                    .unwrap()
                    .decision,
                d
            );
        }
        assert_eq!(
            p.assess("/etc", "fs.get", &json!({"path":"./shadow"}))
                .unwrap()
                .decision,
            "deny"
        );
        assert_eq!(
            p.assess("/tmp", "fs.upload", &json!({"path":"x"}))
                .unwrap()
                .decision,
            "pending"
        );
        assert_eq!(
            p.assess("/tmp", "shell.open", &json!({})).unwrap().decision,
            "pending"
        );
    }
    #[test]
    fn scoped_rules() {
        let p = policy(
            json!({"reviewMode":"semi","rules":[{"name":"deny","pattern":"echo withheld","kind":"blacklist","targetIds":["/a"]},
            {"name":"allow","pattern":"echo","matchType":"prefix","kind":"whitelist"}]}),
        );
        assert_eq!(
            p.assess("/a", "shell.exec", &json!({"command":"echo withheld"}))
                .unwrap()
                .decision,
            "deny"
        );
        assert_eq!(
            p.assess("/b", "shell.exec", &json!({"command":"echo withheld"}))
                .unwrap()
                .decision,
            "allow"
        );
        assert!(Policy::new(
            serde_json::from_value(
                json!({"rules":[{"kind":"risk","name":"bad","pattern":"[","matchType":"regex"}]})
            )
            .unwrap()
        )
        .is_err());
    }
    #[test]
    fn explicit_denials_precede_ai_and_raw_templates() {
        let p = policy(json!({
            "ai":{"enabled":true},"reviewMode":"auto","directSendMode":"auto","transferReviewMode":"deny",
            "templates":[{"name":"example","command":"echo forbidden","allowDirectSend":true}],
            "rules":[
                {"name":"raw","kind":"blacklist","pattern":"echo forbidden"},
                {"name":"access","kind":"blacklist","pattern":"shell.open /work/blocked"},
                {"name":"signal","kind":"blacklist","pattern":"shell.signal EOF"}
            ]
        }));
        for (tool, args) in [
            ("shell.open", json!({})),
            ("shell.signal", json!({"signal":"EOF"})),
            (
                "shell.send",
                json!({"raw":true,"data":"echo forbidden\r\n"}),
            ),
            (
                "shell.send",
                json!({"raw":true,"data":"pwd\recho forbidden\r"}),
            ),
            ("fs.upload", json!({"path":"item"})),
            ("fs.download", json!({"path":"item"})),
        ] {
            assert_eq!(
                p.assess("/work/blocked", tool, &args).unwrap().decision,
                "deny",
                "{tool}"
            );
        }
        assert_eq!(
            p.assess("/work/allowed", "shell.open", &json!({}))
                .unwrap()
                .decision,
            "pending"
        );
    }
    #[test]
    fn longest_scoped_and_binary() {
        let p = policy(
            json!({"redaction":[{"keyword":"kit","label":"SHORT"},{"keyword":"kitten","label":"ANIMAL","target":"/a"},
            {"keyword":"abc[0-9]+","matchType":"regex","label":"NUM","caseSensitive":false}]}),
        );
        assert_eq!(p.redact("/a", "kitten ABC123"), "«ANIMAL» «NUM»");
        assert_eq!(p.restore("/a", "«ANIMAL»"), "kitten");
        assert_eq!(p.redact("/b", "kitten"), "«SHORT»ten");
        assert_eq!(
            p.file_bytes("/a", b"\xffkit\0"),
            [&[0xff], "«SHORT»".as_bytes(), &[0]].concat()
        );
        assert!(!p.labels("/a").to_string().contains("kitten"));
    }
}
