use super::*;
use crate::reviewer::{self, AiConfig, Report};
use std::collections::VecDeque;

struct Entry {
    id: String,
    agent: String,
    session: String,
    attempt: u8,
    enqueued_at: u64,
}
struct Job {
    entry: Entry,
    task: Call,
}
struct Call {
    endpoint: Value,
    task: tokio::task::JoinHandle<(Report, u128)>,
}
impl Call {
    fn start(cfg: AiConfig, key: String, input: Value) -> Self {
        let endpoint = json!({"apiUrl":reviewer::redact_key(&cfg.safe_url(), &key),"requestFormat":cfg.request_format,
            "model":reviewer::redact_key(&cfg.model,&key)});
        Self {
            endpoint,
            task: tokio::spawn(async move {
                let start = Instant::now();
                let report = cfg.run(input, &key).await;
                (report, start.elapsed().as_millis())
            }),
        }
    }
    async fn report(&mut self) -> (Report, Value) {
        let (result, elapsed) = (&mut self.task).await.unwrap_or_else(|_| {
            (
                Report::failed(
                    None,
                    "AI_WORKER",
                    "The AI review worker stopped unexpectedly.",
                ),
                0,
            )
        });
        let mut detail = self.endpoint.clone();
        detail["elapsedMs"] = json!(elapsed);
        detail["httpStatus"] = json!(result.status);
        (result, detail)
    }
}
impl Drop for Call {
    fn drop(&mut self) {
        self.task.abort();
    }
}
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Circuit {
    failures: u8,
    last_error: String,
    opened_at: Option<u64>,
}
#[derive(Default)]
pub(super) struct Queue {
    waiting: VecDeque<Entry>,
    job: Option<Job>,
    test: Option<Call>,
    circuits: BTreeMap<String, Circuit>,
    last_test: Value,
}
impl Queue {
    fn open(&self, agent: &str) -> bool {
        self.circuits
            .get(agent)
            .is_some_and(|c| c.opened_at.is_some())
    }
}

impl Core {
    pub(crate) fn copilot_target(&self, socket: &str) -> Result<(Record, AiConfig, String)> {
        ensure!(!self.stopping, "STOPPING");
        let session = self
            .sessions
            .values()
            .find(|s| s.info().socket == socket)
            .context("SESSION_GONE")?;
        ensure!(session.record.has_copilot(), "COPILOT_DISABLED");
        let mut cfg = self.policy.config.ai.clone();
        self.resolve_model(&mut cfg);
        Ok((session.record.clone(), cfg, self.review_key().to_owned()))
    }

    pub(crate) fn chat_slot(
        &self,
        id: &str,
    ) -> Result<(crate::copilot::chat::Slot, crate::settings::Language)> {
        Ok((
            self.sessions.get(id).context("SESSION_GONE")?.chat.clone(),
            self.settings.appearance.language,
        ))
    }

    pub(super) fn model_key_for(&self, cfg: &AiConfig, update: Option<String>) -> Result<String> {
        if let Some(key) = update {
            let key = key.trim().to_owned();
            reviewer::validate_key(&key)?;
            return Ok(key);
        }
        ensure!(
            self.settings.model_api_key.is_empty()
                || cfg.api_url.trim() == self.policy.config.ai.api_url.trim(),
            "AI_ENDPOINT_KEY"
        );
        Ok(self.settings.model_api_key.clone())
    }

    fn review_key(&self) -> &str {
        self.settings
            .effective_key(&self.policy.config.ai.api_url, &self.settings.model_api_key)
    }

    pub(super) fn enqueue(&mut self, id: &str) {
        let req = self.requests.get_mut(id).unwrap();
        if !self.policy.config.ai.enabled || req.verdict.decision != "pending" || !req.pending() {
            return;
        }
        if self.ai.open(&req.agent) || !self.agents.get(&req.agent).is_some_and(|a| a.ai_enabled) {
            req.ai = "manual".into();
            return;
        }
        req.ai = "queued".into();
        self.ai.waiting.push_back(Entry {
            id: id.into(),
            agent: req.agent.clone(),
            session: req.session().into(),
            attempt: 1,
            enqueued_at: now(),
        });
    }

    fn pending_entry(&self, entry: &Entry) -> bool {
        self.requests.get(&entry.id).is_some_and(Request::pending)
    }

    pub(crate) fn review_text(&self, root: &str, value: &str) -> String {
        let key = self.review_key();
        self.policy.output(root, &reviewer::redact_key(value, key))
    }

    // Admission requests have no owned session yet. Never reveal another
    // connection's terminal or a personal terminal to the review service.
    fn review_target<'a>(&'a self, req: &'a Request) -> Option<(&'a str, &'a str)> {
        self.active(&req.agent).ok()?;
        if req.tool == "shell.open" {
            return Some((
                requested_workspace(&req.args).ok()?,
                req.args["alias"].as_str().unwrap_or(""),
            ));
        }
        let session = if req.tool == "shell.attach" {
            self.sessions
                .get(req.session())
                .filter(|s| !s.record.personal && s.owner.is_none())?
        } else {
            self.owned(&req.agent, req.session()).ok()?
        };
        Some((&session.info().cwd, &session.info().title))
    }

    fn review_operation(&self, req: &Request, root: &str) -> String {
        match req.tool.as_str() {
            "shell.open" | "shell.attach" => {
                format!("{} {}", req.tool, self.review_text(root, root))
            }
            "shell.raw" => "shell.raw on".to_owned(),
            _ => self.review_text(root, &command_text(&req.tool, &req.args)),
        }
    }

    fn queue_row(&self, entry: &Entry) -> Option<Value> {
        let req = self.requests.get(&entry.id).filter(|r| r.pending())?;
        let (root, alias) = self.review_target(req)?;
        let summary = |s: &str| {
            self.review_text(root, s)
                .chars()
                .take(240)
                .collect::<String>()
        };
        Some(
            json!({"requestId":entry.id,"sessionId":entry.session,"agent":entry.agent,
            "alias":summary(alias),"tool":req.tool,"state":req.ai,"attempt":entry.attempt,
            "maxAttempts":self.policy.config.ai.retry_count + 1,"enqueuedAt":entry.enqueued_at,
            "command":self.review_operation(req,root).chars().take(240).collect::<String>(),
            "purpose":summary(text(&req.args,"purpose").unwrap_or("")),
            "riskLevel":req.verdict.level,"riskScore":req.verdict.score}),
        )
    }

    fn resolve_model(&self, cfg: &mut AiConfig) {
        if cfg.model.trim().is_empty() {
            cfg.model.clone_from(&self.settings.env_model);
        }
    }

    fn start_ai_test(&mut self, mut cfg: AiConfig, update: Option<String>) -> Result<()> {
        ensure!(self.ai.test.is_none(), "TEST_PENDING");
        self.resolve_model(&mut cfg);
        cfg.validate()?;
        let saved = self.model_key_for(&cfg, update)?;
        let key = self.settings.effective_key(&cfg.api_url, &saved).to_owned();
        let payload = json!({"tool":"shell.exec","command":"echo ai-review-connectivity-test",
            "purpose":"Verify the model endpoint without executing a command",
            "risk":{"level":"low","score":5,"reasons":["test"]},"history":[]});
        let call = Call::start(cfg, key, payload);
        self.ai.last_test = call.endpoint.clone();
        self.ai.last_test["attemptId"] = json!(uid());
        self.ai.last_test["status"] = json!("testing");
        self.ai.test = Some(call);
        Ok(())
    }

    pub(super) fn ai_admin(&mut self, action: Admin) -> Result<Value> {
        match action {
            Admin::AiAgent {
                agent,
                enabled,
                requirements,
            } => {
                self.active(&agent)?;
                ensure!(
                    requirements.len() <= 16000,
                    "AI instructions exceed 16000 bytes"
                );
                let current = self.agents.get_mut(&agent).context("AGENT_DISCONNECTED")?;
                current.ai_enabled = enabled;
                current.ai_requirements = requirements.trim().into();
                let custom = !current.ai_requirements.is_empty();
                // Changes only apply to future requests. Remove affected work before any fallible audit.
                let (mut cancelled, keep): (VecDeque<_>, _) =
                    self.ai.waiting.drain(..).partition(|e| e.agent == agent);
                self.ai.waiting = keep;
                if self.ai.job.as_ref().is_some_and(|j| j.entry.agent == agent) {
                    cancelled.push_front(self.ai.job.take().unwrap().entry);
                }
                for entry in cancelled {
                    self.skip_ai(&entry, "AGENT_POLICY_CHANGED")?;
                }
                self.db.audit(
                    "ai_agent_settings",
                    &agent,
                    "",
                    json!({"enabled":enabled,"custom":custom}),
                )?;
            }
            Admin::AiReset => {
                self.ai.circuits.clear();
                self.db.audit("ai_reset", "", "", json!({"scope":"all"}))?;
            }
            Admin::AiResetAgent { agent } => {
                self.ai.circuits.remove(&agent);
                self.db
                    .audit("ai_reset", &agent, "", json!({"scope":"agent"}))?;
            }
            Admin::AiTest => self.start_ai_test(self.policy.config.ai.clone(), None)?,
            Admin::AiTestDraft {
                config,
                model_api_key,
            } => self.start_ai_test(*config, model_api_key)?,
            _ => {}
        }
        let queue: Vec<_> = self
            .ai
            .job
            .iter()
            .map(|job| &job.entry)
            .chain(self.ai.waiting.iter())
            .filter_map(|entry| self.queue_row(entry))
            .collect();
        let agents:Vec<_> = self.agents.iter().filter(|(_,a)|!a.disabled && a.lease.strong_count()>0)
            .map(|(id,a)| {
                json!({"id":id,"name":a.name,"enabled":a.ai_enabled,"requirements":a.ai_requirements})
            }).collect();
        let (origin, external) = reviewer::destination(&self.policy.config.ai.api_url)?;
        Ok(
            json!({"enabled":self.policy.config.ai.enabled,"copilotEnabled":self.policy.config.ai.copilot_enabled,"agents":agents,
            "advancedCopilotEnabled":self.policy.config.ai.advanced_copilot_enabled,
            "endpointOrigin":reviewer::redact_key(&origin,self.review_key()),"external":external,
            "usingEnvironmentKey":self.settings.model_api_key.is_empty() && !self.review_key().is_empty(),
            "credentialConfigured":!self.settings.model_api_key.is_empty(),
            "circuitOpen":self.ai.circuits.values().any(|c| c.opened_at.is_some()),
            "failures":self.ai.circuits.values().map(|c|c.failures).max().unwrap_or(0),
            "failureThreshold":self.policy.config.ai.failure_threshold,
            "circuits":self.ai.circuits,"queue":queue,
            "running":self.ai.job.as_ref().map(|j|&j.entry.id),"lastTest":self.ai.last_test}),
        )
    }

    fn audit_ai(&self, event: &str, entry: &Entry, mut detail: Value) -> Result<()> {
        detail["requestId"] = json!(entry.id);
        detail["attemptId"] = json!(format!("{}-{}", entry.id, entry.attempt));
        detail["attempt"] = json!(entry.attempt);
        if let Some(req) = self.requests.get(&entry.id) {
            detail["tool"] = json!(req.tool);
            detail["riskLevel"] = json!(req.verdict.level);
            detail["riskScore"] = json!(req.verdict.score);
        }
        self.db.audit(event, &entry.agent, &entry.session, detail)
    }

    fn skip_ai(&mut self, entry: &Entry, code: &str) -> Result<()> {
        if let Some(req) = self.requests.get_mut(&entry.id) {
            req.ai = if req.pending() { "manual" } else { "skipped" }.into();
        }
        self.audit_ai("ai_skipped", entry, json!({"errorCode":code}))
    }

    pub(super) fn discard_reviews(&mut self) -> Result<()> {
        let queue = std::mem::take(&mut self.ai);
        for entry in queue
            .job
            .into_iter()
            .map(|job| job.entry)
            .chain(queue.waiting)
        {
            self.skip_ai(&entry, "POLICY_CHANGED")?;
        }
        Ok(())
    }

    async fn complete_review(&mut self, mut job: Job) -> Result<()> {
        let entry = &job.entry;
        if !self.pending_entry(entry) {
            return self.skip_ai(entry, "NOT_PENDING");
        }
        if !job.task.task.is_finished() {
            self.ai.job = Some(job);
            return Ok(());
        }
        let (result, mut detail) = job.task.report().await;
        if let Some(approve) = result.decision {
            self.ai.circuits.remove(&entry.agent);
            let req = &self.requests[&entry.id];
            let Some((root, _)) = self.review_target(req) else {
                return self.skip_ai(entry, "NOT_AVAILABLE");
            };
            let admission = req.admission();
            let reason = self.review_text(root, &result.reason);
            detail["decision"] = json!(if approve { "approve" } else { "reject" });
            detail["reason"] = json!(reason);
            self.audit_ai("ai_decision", entry, detail)?;
            if !admission {
                if let Err(e) = self.writable(&entry.agent, &entry.session).await {
                    let code = if e.to_string() == "SESSION_EXCLUSIVE" {
                        "SESSION_EXCLUSIVE"
                    } else {
                        "NOT_AVAILABLE"
                    };
                    return self.skip_ai(entry, code);
                }
            }
            self.expire()?;
            if !self.pending_entry(entry) {
                return self.skip_ai(entry, "NOT_PENDING");
            }
            match self.decide(&entry.id, approve, None, "ai", &reason).await {
                Ok(outcome) => {
                    self.requests.get_mut(&entry.id).unwrap().ai =
                        if approve { "approved" } else { "rejected" }.into();
                    self.audit_ai("ai_applied",entry,json!({"status":outcome["status"],"decision":if approve {"approve"} else {"reject"}}))?;
                }
                Err(e) => {
                    if let Some(req) = self.requests.get_mut(&entry.id) {
                        req.ai = if req.pending() { "manual" } else { "error" }.into();
                    }
                    self.audit_ai(
                        "ai_apply_error",
                        entry,
                        json!({"errorCode":crate::diagnostics::failure(&e)["error"]}),
                    )?;
                }
            }
        } else {
            let config = &self.policy.config.ai;
            let circuit = self.ai.circuits.entry(entry.agent.clone()).or_default();
            circuit.failures = circuit.failures.saturating_add(1);
            circuit.last_error = result.reason;
            if circuit.failures >= config.failure_threshold {
                circuit.opened_at = Some(now());
            }
            let retry = circuit.opened_at.is_none() && entry.attempt <= config.retry_count;
            detail["errorCode"] = json!(result.error);
            detail["reason"] = json!(circuit.last_error);
            detail["circuitOpen"] = json!(circuit.opened_at.is_some());
            detail["retry"] = json!(retry);
            self.requests.get_mut(&entry.id).unwrap().ai =
                if retry { "retry" } else { "manual" }.into();
            self.audit_ai("ai_error", entry, detail)?;
            if retry {
                self.ai.waiting.push_back(Entry {
                    attempt: entry.attempt + 1,
                    ..job.entry
                });
            }
        }
        Ok(())
    }

    pub(super) async fn review_tick(&mut self) -> Result<()> {
        if self
            .ai
            .test
            .as_ref()
            .is_some_and(|call| call.task.is_finished())
        {
            let mut call = self.ai.test.take().unwrap();
            let (report, mut detail) = call.report().await;
            detail["attemptId"] = self.ai.last_test["attemptId"].take();
            detail["status"] = json!(if report.decision.is_some() {
                "success"
            } else {
                "failed"
            });
            detail["ok"] = json!(report
                .status
                .is_some_and(|status| (200..300).contains(&status)));

            detail["decisionParsed"] = json!(report.decision.is_some());
            detail["decision"] =
                json!(report
                    .decision
                    .map(|approve| if approve { "approve" } else { "reject" }));
            detail["errorCode"] = json!(report.error);
            detail["error"] = json!(report.error.map(|_| report.reason));
            self.ai.last_test = detail;
            self.db
                .audit("ai_test", "", "", self.ai.last_test.clone())?;
        }
        if let Some(job) = self.ai.job.take() {
            self.complete_review(job).await?;
        }
        self.ai
            .circuits
            .retain(|agent, _| self.agents.contains_key(agent));
        if self.ai.job.is_some() {
            return Ok(());
        }
        while let Some(entry) = self.ai.waiting.pop_front() {
            if !self.pending_entry(&entry) {
                self.skip_ai(&entry, "NOT_PENDING")?;
                continue;
            }
            if self.ai.open(&entry.agent) {
                self.skip_ai(&entry, "AI_CIRCUIT_OPEN")?;
                continue;
            }
            let req = &self.requests[&entry.id];
            let Some((root, alias)) = self.review_target(req) else {
                self.skip_ai(&entry, "NOT_AVAILABLE")?;
                continue;
            };
            let Some(agent) = self.agents.get(&entry.agent).filter(|a| a.ai_enabled) else {
                self.skip_ai(&entry, "AGENT_POLICY_CHANGED")?;
                continue;
            };
            let mut cfg = self.policy.config.ai.clone();
            self.resolve_model(&mut cfg);
            let custom = !agent.ai_requirements.is_empty();
            if custom {
                cfg.requirements.clone_from(&agent.ai_requirements);
            }
            let key = self.review_key().to_owned();
            let mut history = if req.admission() {
                Vec::new()
            } else {
                self.db
                    .review_context(&entry.session, &entry.agent, cfg.history_count)?
            };
            for row in &mut history {
                *row = json!({"command":self.review_text(root,text(row,"command").unwrap_or("")),
                    "purpose":self.review_text(root,text(row,"purpose").unwrap_or("")),
                    "status":row["status"],"riskLevel":row["riskLevel"]});
            }
            let reasons: Vec<_> = req
                .verdict
                .reasons
                .iter()
                .map(|r| self.review_text(root, r))
                .collect();
            let mut payload = json!({"tool":req.tool,"command":self.review_operation(req,root),
                "purpose":self.review_text(root,text(&req.args,"purpose")?),
                "risk":{"level":req.verdict.level,"score":req.verdict.score,"reasons":reasons},"history":history});
            // Only allow reviewed metadata through. Never forward arbitrary arguments,
            // file content, task IDs, session IDs or terminal output.
            if req.admission() {
                payload["workspace"] = json!(self.review_text(root, root));
                payload["alias"] = json!(self.review_text(root, alias));
            } else if req.tool.starts_with("fs.") {
                payload["workspace"] = json!(self.review_text(root, root));
                payload["path"] = json!(self.review_text(root, text(&req.args, "path")?));
                for field in ["overwrite", "recursive", "size", "mode", "maxBytes"] {
                    let v = &req.args[field];
                    if v.is_boolean() || v.is_u64() {
                        payload[field] = v.clone();
                    }
                }
                if let Some(data) = req.args["contentBase64"].as_str() {
                    payload["base64Length"] = json!(data.len());
                }
            } else if req.tool == "shell.send" {
                payload["raw"] = json!(req.args["raw"] == true);
                if req.args["raw"] == true {
                    let controls: Vec<_> = req.args["data"]
                        .as_str()
                        .unwrap_or_default()
                        .chars()
                        .filter(|c| c.is_control())
                        .map(|c| c as u32)
                        .collect();
                    payload["controlCodes"] = json!(controls);
                }
            }
            self.audit_ai(
                "ai_started",
                &entry,
                json!({"historyCount":history.len(),"requirementsSource":if custom {"agent"} else {"global"},
                "command":payload["command"],"purpose":payload["purpose"],
                "apiUrl":reviewer::redact_key(&cfg.safe_url(), &key),"requestFormat":cfg.request_format}),
            )?;
            self.requests.get_mut(&entry.id).unwrap().ai = "reviewing".into();
            self.ai.job = Some(Job {
                entry,
                task: Call::start(cfg, key, payload),
            });
            break;
        }
        Ok(())
    }
}
