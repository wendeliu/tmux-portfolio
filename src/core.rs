mod ai;
mod management;
use crate::{
    files::Transfers,
    storage::Store,
    terminal::{workspace, Record, Session, Stream},
};
use crate::{
    policy::{Config, Level, Policy, Verdict},
    storage::Query,
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    io::Write,
    path::Path,
    sync::{Arc, Weak},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;
use tmux_mcp_rs::{
    commands::CommandTracker, managed_terminals::ManagedTerminalManager,
    security::ManagedTerminalConfig, tmux::shell_single_quote, types::ShellType,
};
use uuid::Uuid;
fn command_text(tool: &str, args: &Value) -> String {
    match tool {
        "shell.exec" => args["command"].as_str().unwrap_or_default().into(),
        "shell.send" => args["data"].as_str().unwrap_or_default().into(),
        "shell.signal" => format!("signal {}", args["signal"]),
        _ => format!("{tool} {}", args["path"].as_str().unwrap_or_default()),
    }
}

pub type Shared = Arc<tokio::sync::Mutex<Core>>;
#[cfg(test)]
const TTL: u64 = 120;
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn uid() -> String {
    Uuid::new_v4().simple().to_string()
}
fn text<'a>(a: &'a Value, key: &str) -> Result<&'a str> {
    a[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .context("MISSING_ARGUMENT")
}
fn alias(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 48
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || "-_.".contains(c)),
        "INVALID_ALIAS"
    );
    Ok(())
}
struct Agent {
    name: String,
    since: u64,
    lease: Weak<()>,
    disabled: bool,
}
#[derive(Clone)]
struct Request {
    agent: String,
    tool: String,
    args: Value,
    created: Instant,
    deadline: u64,
    ttl: u64,
    verdict: Verdict,
    ai: String,
    outcome: Value,
}
impl Request {
    fn pending(&self) -> bool {
        self.outcome["status"] == "pending"
    }
    fn session(&self) -> &str {
        self.args["sessionId"].as_str().unwrap_or("")
    }
    fn waiting(&self) -> bool {
        self.pending() || self.outcome["status"] == "queued"
    }
    fn result(&self, id: &str) -> Value {
        let mut r = self.outcome.clone();
        crate::diagnostics::explain_status(&mut r);
        r["requestId"] = json!(id);
        r["tool"] = json!(self.tool);
        r["risk"] = json!(self.verdict);
        r["aiReviewState"] = json!(self.ai);
        r
    }
    fn preview(&self) -> Value {
        let mut v = self.args.clone();
        if let Some(data) = v["contentBase64"].as_str() {
            use sha2::{Digest, Sha256};
            v["contentBase64"] = json!(format!(
                "{} base64 bytes, SHA256(base64) {:x}",
                data.len(),
                Sha256::digest(data)
            ));
        }
        v
    }
}
struct Running {
    command: String,
    request: String,
    agent: String,
    until: Instant,
    started: Instant,
    _script: NamedTempFile,
}
#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum Admin {
    Status,
    History,
    Config,
    Appearance {
        theme: Option<crate::settings::Theme>,
        language: Option<crate::settings::Language>,
    },
    Configure {
        config: Box<Config>,
    },
    Seed {
        kind: String,
    },
    Simulate {
        workspace: String,
        tool: String,
        args: Value,
    },
    Query {
        query: Query,
    },
    Stats,
    Recording {
        id: String,
    },
    Backup,
    Health,
    Batch {
        operation: String,
        ids: Vec<String>,
    },
    AiStatus,
    AiReset,
    AiTest,
    Reject {
        id: String,
        reason: String,
    },
    Create {
        workspace: String,
        alias: Option<String>,
    },
    Decide {
        id: String,
        approve: bool,
        workspace: Option<String>,
    },
    Revoke {
        id: String,
    },
    Disconnect {
        agent: String,
    },
    Close {
        id: String,
    },
    Connect {
        id: String,
        readonly: bool,
    },
    Confirm {
        id: String,
        readonly: bool,
        before: Vec<u32>,
    },
    Stop,
}
pub struct Core {
    db: Store,
    settings: crate::settings::Settings,
    policy: Policy,
    ai: ai::Queue,
    delegated: BTreeMap<(String, String), Instant>,
    manager: Arc<ManagedTerminalManager>,
    tracker: CommandTracker,
    agents: BTreeMap<String, Agent>,
    sessions: BTreeMap<String, Session>,
    requests: BTreeMap<String, Request>,
    running: BTreeMap<String, Running>,
    transfers: Transfers,
    pub stopping: bool,
    url: String,
}
impl Core {
    pub async fn new(
        db: Store,
        settings: crate::settings::Settings,
        policy: Policy,
        url: String,
    ) -> Result<Self> {
        let mut sessions = BTreeMap::new();
        for r in db.records()? {
            let id = r.info.terminal_id.clone();
            if !Path::new(&r.info.socket).try_exists()? {
                db.forget(&id)?;
                continue;
            }
            match r.verify().await {
                Ok(()) => {
                    db.audit("restored", "", &id, json!({}))?;
                    sessions.insert(id, Session::new(r, None, true));
                }
                Err(_) if r.ended() => {
                    r.cleanup_recovered()?;
                    db.forget(&id)?;
                }
                Err(e) => eprintln!("cannot restore {id}: {e:#}"),
            }
        }
        Ok(Self {
            db,
            settings,
            policy,
            ai: ai::Queue::default(),
            delegated: BTreeMap::new(),
            manager: Arc::new(ManagedTerminalManager::new(ManagedTerminalConfig {
                enabled: true,
                max_active: 128,
            })),
            tracker: CommandTracker::new(ShellType::Bash),
            agents: BTreeMap::new(),
            sessions,
            requests: BTreeMap::new(),
            running: BTreeMap::new(),
            transfers: Transfers::default(),
            stopping: false,
            url,
        })
    }
    pub fn register(&mut self, id: &str, name: &str, lease: Weak<()>) -> Result<()> {
        ensure!(!self.stopping, "STOPPING");
        self.agents.entry(id.into()).or_insert_with(|| Agent {
            name: name.chars().filter(|c| !c.is_control()).take(80).collect(),
            since: now(),
            lease,
            disabled: false,
        });
        self.active(id)
    }
    fn active(&self, id: &str) -> Result<()> {
        ensure!(
            !self.stopping
                && self
                    .agents
                    .get(id)
                    .is_some_and(|a| !a.disabled && a.lease.strong_count() > 0),
            "AGENT_DISCONNECTED"
        );
        Ok(())
    }
    fn owned(&self, agent: &str, id: &str) -> Result<&Session> {
        self.active(agent)?;
        self.sessions
            .get(id)
            .filter(|s| s.owner.as_deref() == Some(agent))
            .context("NOT_FOUND")
    }
    async fn create(
        &mut self,
        root: &str,
        name: Option<&str>,
        owner: Option<&str>,
        req: &str,
    ) -> Result<Value> {
        let root = workspace(root)?;
        ensure!(
            owner.is_none() || self.policy.config.allowed(&root, "shell.open"),
            "DISABLED"
        );
        ensure!(
            self.sessions.len() < self.policy.config.max_sessions,
            "SESSION_LIMIT"
        );
        let name = name.map(str::to_string).unwrap_or_else(|| {
            format!(
                "{}-{}",
                if owner.is_some() { "agent" } else { "local" },
                &uid()[..8]
            )
        });
        alias(&name)?;
        ensure!(
            !self
                .sessions
                .values()
                .any(|s| s.owner.as_deref() == owner && s.info().title == name),
            "ALIAS_TAKEN"
        );
        let info = self
            .manager
            .create_headless(Some(root.clone()), Some(name))
            .await?;
        let id = info.terminal_id.clone();
        let registered = async {
            ensure!(info.cwd == root, "WORKSPACE_CHANGED");
            let r = Record::new(info, owner.is_none())?;
            r.run(&["set-option", "-g", "@tmuxserver", &id]).await?;
            r.verify().await?;
            let mut s = Session::new(r, owner.map(String::from), false);
            if let Some(a) = owner {
                let args = &self.requests[req].args;
                if args["cols"].is_number() || args["rows"].is_number() {
                    s.record
                        .run(&[
                            "resize-window",
                            "-t",
                            &s.info().window_id,
                            "-x",
                            &args["cols"].as_u64().unwrap_or(80).to_string(),
                            "-y",
                            &args["rows"].as_u64().unwrap_or(24).to_string(),
                        ])
                        .await?;
                }
                s.stream = Some(Stream::start(&s.record).await?);
                self.active(a)?;
                ensure!(
                    self.requests[req].created.elapsed().as_secs() < self.requests[req].ttl,
                    "EXPIRED"
                );
            }
            self.db.save(&s.record, owner.unwrap_or(""), req)?;
            Ok::<_, anyhow::Error>(s)
        }
        .await;
        match registered {
            Ok(s) => {
                let mut result = s.summary();
                result["status"] = json!("approved");
                self.sessions.insert(id, s);
                Ok(result)
            }
            Err(e) => {
                self.manager.close(&id).await.context("ROLLBACK_FAILED")?;
                Err(e)
            }
        }
    }
    fn invalidate(&mut self, id: &str, reason: &str, all: bool) {
        self.delegated.retain(|(session, _), _| session != id);
        if let Some(s) = self.sessions.get_mut(id) {
            s.partial.clear();
        }
        for (key, r) in &mut self.requests {
            if (r.session() == id || r.outcome["sessionId"] == id) && (all || r.waiting()) {
                if r.waiting() || r.outcome["status"] == "running" || self.transfers.active(key) {
                    if let Err(e) = self.db.update(key, json!({"status":reason})) {
                        eprintln!("audit: {e}")
                    }
                }
                r.outcome = json!({"status":reason});
            }
        }
        if all {
            self.transfers.revoke(id)
        }
    }
    fn revoke(&mut self, id: &str) -> Result<()> {
        let s = self.sessions.get_mut(id).context("NOT_FOUND")?;
        let owner = s.owner.take().context("NOT_OWNED")?;
        s.raw = false;
        s.stream = None;
        self.invalidate(id, "revoked", true);
        self.db.audit("revoked", &owner, id, json!({}))
    }
    fn disconnect(&mut self, agent: &str) -> Result<()> {
        self.agents.get_mut(agent).context("NOT_FOUND")?.disabled = true;
        let ids: Vec<_> = self
            .sessions
            .iter()
            .filter(|(_, s)| s.owner.as_deref() == Some(agent))
            .map(|(k, _)| k.clone())
            .collect();
        for id in ids {
            self.revoke(&id)?
        }
        for (id, r) in self
            .requests
            .iter()
            .filter(|(_, r)| r.agent == agent && r.waiting())
        {
            self.db.update(id, json!({"status":"disconnected"}))?;
            self.db.audit(
                "request_invalidated",
                agent,
                r.session(),
                json!({"requestId":id}),
            )?;
        }
        self.requests.retain(|_, r| r.agent != agent);
        self.db.audit("disconnected", agent, "", json!({}))
    }
    async fn close(&mut self, id: &str, ended: bool) -> Result<()> {
        let s = self.sessions.get(id).context("NOT_FOUND")?;
        if !ended {
            s.record.verify().await?;
        }
        if s.recovered {
            if !ended {
                s.record.run(&["kill-server"]).await?;
            }
            s.record.cleanup_recovered()?;
        } else if !ended
            || self
                .manager
                .owned_sockets()
                .await
                .contains(&s.info().socket)
        {
            self.manager.close(id).await?;
        }
        self.collect_frame(id)?;
        let s = self.sessions.remove(id).unwrap();
        self.tracker.purge_socket(Some(&s.info().socket)).await;
        self.running.remove(id);
        self.invalidate(id, "closed", true);
        self.db.forget(id)?;
        self.db.audit(
            "closed",
            s.owner.as_deref().unwrap_or(""),
            id,
            json!({"ended":ended}),
        )
    }
    async fn observe(&mut self, id: &str) -> Result<()> {
        let s = self.sessions.get_mut(id).context("NOT_FOUND")?;
        let clients = s.record.clients().await?;
        s.reservations.retain(|expiry| *expiry > Instant::now());
        if clients != s.clients {
            s.activity = Instant::now();
            self.db.audit(
                "clients",
                s.owner.as_deref().unwrap_or(""),
                id,
                json!({"readers":clients.readers.len(),"writers":clients.writers.len()}),
            )?;
            for pid in &clients.writers {
                if !s.clients.writers.contains(pid) && !s.reservations.is_empty() {
                    s.reservations.remove(0);
                }
            }
            s.clients = clients;
        }
        if s.exclusive() {
            self.invalidate(id, "taken_over", false)
        }
        Ok(())
    }
    async fn writable(&mut self, agent: &str, id: &str) -> Result<()> {
        self.owned(agent, id)?;
        self.observe(id).await?;
        ensure!(!self.owned(agent, id)?.exclusive(), "SESSION_EXCLUSIVE");
        Ok(())
    }
    fn expire(&mut self) -> Result<()> {
        let gone: Vec<_> = self
            .agents
            .iter()
            .filter(|(_, a)| a.lease.strong_count() == 0)
            .map(|(k, _)| k.clone())
            .collect();
        for a in gone {
            self.disconnect(&a)?;
            self.agents.remove(&a);
        }
        for (id, r) in &mut self.requests {
            if r.waiting() && r.created.elapsed().as_secs() >= r.ttl {
                if r.tool == "shell.send" {
                    if let Some(s) = self.sessions.get_mut(r.session()) {
                        s.partial.clear();
                    }
                }
                r.outcome = json!({"status":"expired"});
                self.db.update(id, json!({"status":"expired"}))?;
                self.db
                    .audit("expired", &r.agent, r.session(), json!({"requestId":id}))?;
            }
        }
        self.requests.retain(|_, r| {
            r.waiting() || r.created.elapsed().as_secs() < 900 || r.outcome["status"] == "running"
        });
        for key in self.transfers.expire() {
            if let Some(req) = self.requests.get_mut(&key) {
                req.outcome["status"] = json!("expired");
            }
            self.db.update(&key, json!({"status":"expired"}))?;
        }
        Ok(())
    }
    pub async fn tick(&mut self) -> Result<()> {
        self.expire()?;
        self.review_tick().await?;
        for id in self.sessions.keys().cloned().collect::<Vec<_>>() {
            if self.observe(&id).await.is_err() {
                if self.sessions[&id].record.ended() {
                    self.close(&id, true).await?;
                    continue;
                }
                self.invalidate(&id, "unavailable", false);
                continue;
            }
            self.collect_frame(&id)?;
            if self.idle(&id).await {
                self.db.audit("idle_timeout", "", &id, json!({}))?;
                self.close(&id, false).await?;
                continue;
            }
            if let Some(run) = self.running.get(&id) {
                let result = self.tracker.get_command(&run.command).await;
                let finished = result.as_ref().is_none_or(|r| r.status.is_terminal());
                if finished || Instant::now() >= run.until {
                    let value = match result {
                        Some(r) if finished => {
                            json!({"status":if r.exit_code.is_some(){"completed"}else{"tracking_error"},
                            "exitCode":r.exit_code,"durationMs":run.started.elapsed().as_millis(),"output":self.policy.output(&self.sessions[&id].info().cwd,r.output.as_deref().unwrap_or("")),"truncated":r.output_truncated})
                        }
                        None => json!({"status":"tracking_error"}),
                        _ => json!({"status":"timeout","stillRunning":true}),
                    };
                    let mut value = value;
                    if let Some(req) = self.requests.get_mut(&run.request) {
                        value["reviewStatus"] = req.outcome["reviewStatus"].clone();
                        if req.outcome["status"] == "running"
                            || (finished && req.outcome["status"] == "timeout")
                        {
                            if req.outcome["status"] == "timeout" {
                                value["timedOut"] = json!(true);
                                value["stillRunning"] = json!(false);
                            }
                            self.db.update(&run.request,json!({"status":value["status"],"exitCode":value["exitCode"],"durationMs":value["durationMs"],
                                "stdout":value["output"],"truncated":value["truncated"],"completedAt":chrono::Utc::now().to_rfc3339()}))?;
                            req.outcome = value.clone();
                        }
                    }
                    if finished {
                        let run = self.running.remove(&id).unwrap();
                        self.sessions.get_mut(&id).unwrap().running = None;
                        self.db.audit(
                            "command_result",
                            &run.agent,
                            &id,
                            json!({"requestId":run.request,"result":value}),
                        )?;
                    }
                }
            }
            if !self.running.contains_key(&id) {
                let next = self
                    .requests
                    .iter()
                    .filter(|(_, r)| r.session() == id && r.outcome["status"] == "queued")
                    .min_by_key(|(_, r)| r.created)
                    .map(|(k, r)| (k.clone(), r.clone()));
                if let Some((key, r)) = next {
                    let result = self.apply(&key, &r, None).await;
                    let current = self.requests.get_mut(&key).unwrap();
                    if current.outcome["status"] == "queued" {
                        let mut outcome = result.unwrap_or_else(|e| crate::diagnostics::failed(&e));
                        outcome["reviewStatus"] = r.outcome["reviewStatus"].clone();
                        current.outcome = outcome;
                        self.db.update(&key,json!({"status":current.outcome["status"],"executedAt":chrono::Utc::now().to_rfc3339()}))?;
                    }
                }
            }
        }
        Ok(())
    }
    async fn submit(&mut self, agent: &str, tool: &str, args: Value) -> Result<Value> {
        let purpose = text(&args, "purpose")?;
        ensure!(
            purpose.chars().count() <= 500 && !purpose.chars().any(char::is_control),
            "INVALID_PURPOSE"
        );
        let same = self.requests.iter().filter(|(_, r)| r.agent == agent);
        for (id, r) in same.clone() {
            let key = args["requestId"].as_str();
            if key.is_some() && key == r.args["requestId"].as_str() {
                ensure!(r.args == args && r.tool == tool, "REQUEST_CONFLICT");
                return Ok(r.result(id));
            }
            if r.tool == tool && r.args == args && r.waiting() {
                return Ok(r.result(id));
            }
        }
        ensure!(
            same.clone().filter(|(_, r)| r.waiting()).count() < 8
                && same.count() < 256
                && self.requests.len() < 1024,
            "QUEUE_FULL"
        );
        let root = args["sessionId"]
            .as_str()
            .and_then(|id| self.sessions.get(id))
            .filter(|s| s.owner.as_deref() == Some(agent))
            .map(|s| s.info().cwd.clone())
            .unwrap_or_default();
        let verdict = self.policy.assess(&root, tool, &args)?;
        let id = uid();
        let ttl = self.policy.config.approval_timeout_sec;
        let r = Request {
            agent: agent.into(),
            tool: tool.into(),
            args,
            created: Instant::now(),
            ttl,
            deadline: now() + ttl,
            outcome: json!({"status":"pending"}),
            verdict,
            ai: "off".into(),
        };
        let v = &r.verdict;
        let name = self.policy.output(&root, text(&r.args, "purpose")?);
        self.db.audit(
            "requested",
            agent,
            r.session(),
            json!({"requestId":id,"tool":tool,"purpose":name,
            "workspace":r.args["workspace"],"risk":v}),
        )?;
        let cmd = command_text(tool, &r.args);
        if !matches!(tool, "shell.open" | "shell.attach") {
            self.db.command(&id,agent,r.session(),json!({"command":self.policy.output(&root,&cmd),"purpose":name,
                "riskLevel":v.level,"riskScore":v.score,"riskReasons":v.reasons,"reviewMode":self.policy.config.mode(&root),
                "channel":tool,"status":"pending"}))?;
        }
        if v.decision == "deny" {
            self.db
                .update(&id, json!({"status":"denied","rejectReason":v.reasons}))?;
            self.db.audit(
                "blacklisted",
                agent,
                r.session(),
                json!({"requestId":id,"risk":v}),
            )?;
            bail!("BLACKLISTED")
        }
        let delegated = self.policy.config.delegation_enabled
            && tool == "shell.exec"
            && v.level != Level::Critical
            && self
                .delegated
                .get(&(r.session().into(), cmd))
                .is_some_and(|at| {
                    at.elapsed().as_secs() < 60 * self.policy.config.delegation_window_min
                });
        let source = if v.decision == "allow" {
            Some(if v.matched_whitelist.is_some() {
                "whitelisted"
            } else if v.matched_template.is_some() {
                "template"
            } else {
                "auto"
            })
        } else if delegated {
            Some("delegated")
        } else {
            None
        };
        self.requests.insert(id.clone(), r);
        if let Some(source) = source {
            self.decide(&id, true, None, source, "").await?;
        } else {
            self.enqueue(&id);
        }
        Ok(self.requests[&id].result(&id))
    }
    async fn decide(
        &mut self,
        id: &str,
        approve: bool,
        root: Option<String>,
        source: &str,
        reason: &str,
    ) -> Result<Value> {
        let r = self
            .requests
            .get(id)
            .filter(|r| r.pending())
            .context("NOT_PENDING")?
            .clone();
        self.active(&r.agent)?;
        ensure!(
            source == "human"
                || !matches!(
                    r.tool.as_str(),
                    "shell.open" | "shell.attach" | "fs.upload" | "fs.download"
                ),
            "HUMAN_REQUIRED"
        );
        let workspace = self
            .sessions
            .get(r.session())
            .map(|s| s.info().cwd.as_str())
            .unwrap_or("");
        let reason = self.policy.output(workspace, reason);
        self.db.audit(
            if approve { "approved" } else { "denied" },
            &r.agent,
            r.session(),
            json!({"requestId":id,"tool":r.tool,"via":source,"reason":reason}),
        )?;
        let result = if approve {
            if r.tool == "shell.exec"
                && (self.running.contains_key(r.session())
                    || self.requests.values().any(|old| {
                        old.session() == r.session() && old.outcome["status"] == "queued"
                    }))
            {
                self.writable(&r.agent, r.session()).await?;
                Ok(json!({"status":"queued"}))
            } else {
                self.apply(id, &r, root).await
            }
        } else {
            if r.tool == "shell.send" {
                if let Some(s) = self.sessions.get_mut(r.session()) {
                    s.partial.clear();
                }
            }
            Ok(json!({"status":"denied"}))
        };
        let reply = match result {
            Ok(v) => v,
            Err(e) => {
                let details = crate::diagnostics::failed(&e);
                self.requests.get_mut(id).unwrap().outcome = details.clone();
                self.db.update(id, details)?;
                self.db
                    .audit("failed", &r.agent, r.session(), json!({"requestId":id}))?;
                return Err(e);
            }
        };
        if approve
            && source == "human"
            && r.tool == "shell.exec"
            && self.policy.config.delegation_enabled
            && r.verdict.level != Level::Critical
        {
            self.delegated.insert(
                (r.session().into(), command_text(&r.tool, &r.args)),
                Instant::now(),
            );
        }
        let mut reply = reply;
        reply["reviewStatus"] = json!(if !approve {
            "rejected"
        } else if source == "human" {
            "approved"
        } else {
            source
        });
        let status = reply["status"].clone();
        let updated = if approve {
            json!({"approvedBy":source,"status":if status=="ready"{"executing"}else{status.as_str().unwrap_or("completed")},"executedAt":chrono::Utc::now().to_rfc3339()})
        } else {
            json!({"status":"rejected","rejectReason":reason})
        };
        self.db.update(id, updated)?;
        self.requests.get_mut(id).unwrap().outcome = reply;
        Ok(json!({"status":status,"requestId":id}))
    }
    async fn apply(&mut self, key: &str, r: &Request, root: Option<String>) -> Result<Value> {
        let a = &r.args;
        let agent = &r.agent;
        let id = r.session();
        match r.tool.as_str() {
            "shell.open" => {
                let requested = a["workspace"].as_str();
                let root = root.as_deref().or(requested).context("SELECT_WORKSPACE")?;
                ensure!(
                    requested.is_none_or(|p| p == root) && workspace(root)? == root,
                    "WORKSPACE_CHANGED"
                );
                self.create(root, a["alias"].as_str(), Some(agent), key)
                    .await
            }
            "shell.attach" => {
                let s = self
                    .sessions
                    .get(id)
                    .filter(|s| !s.record.personal && s.owner.is_none())
                    .context("NOT_AVAILABLE")?;
                ensure!(
                    !self
                        .sessions
                        .values()
                        .any(|other| other.owner.as_ref() == Some(agent)
                            && other.info().title == s.info().title),
                    "ALIAS_TAKEN"
                );
                ensure!(
                    self.policy.config.allowed(&s.info().cwd, "shell.attach"),
                    "DISABLED"
                );
                let stream = Stream::start(&s.record).await?;
                self.active(agent)?;
                ensure!(r.created.elapsed().as_secs() < r.ttl, "EXPIRED");
                self.db
                    .audit("rebound", agent, id, json!({"requestId":key}))?;
                let s = self.sessions.get_mut(id).unwrap();
                s.owner = Some(agent.clone());
                s.stream = Some(stream);
                let mut result = s.summary();
                result["status"] = json!("approved");
                Ok(result)
            }
            tool => {
                self.writable(agent, id).await?;
                ensure!(
                    self.requests[key].waiting() && r.created.elapsed().as_secs() < r.ttl,
                    "EXPIRED"
                );
                let s = self.sessions.get_mut(id).unwrap();
                let i = s.info().clone();
                ensure!(
                    self.policy.assess(&i.cwd, tool, a)? == r.verdict,
                    "POLICY_CHANGED"
                );
                s.activity = Instant::now();
                match tool {
                    "shell.exec" => {
                        ensure!(s.running.is_none() && !s.raw, "SESSION_BUSY");
                        let cmd = text(a, "command")?;
                        let mut script = NamedTempFile::new()?;
                        writeln!(script, "{cmd}")?;
                        script.flush()?;
                        self.db.audit(
                            "command",
                            agent,
                            id,
                            json!({"requestId":key,"command":self.policy.output(&i.cwd,cmd)}),
                        )?;
                        let source = format!(
                            "builtin source {}",
                            shell_single_quote(script.path().to_str().context("INVALID_PATH")?)
                        );
                        let command = self
                            .tracker
                            .execute_command(
                                &i.pane_id,
                                &source,
                                false,
                                false,
                                None,
                                Some(i.socket),
                            )
                            .await?;
                        s.running = Some(command.clone());
                        self.running.insert(
                            id.into(),
                            Running {
                                command,
                                agent: agent.clone(),
                                request: key.into(),
                                started: Instant::now(),
                                until: Instant::now()
                                    + Duration::from_secs(a["timeout"].as_u64().unwrap_or(60)),
                                _script: script,
                            },
                        );
                        return Ok(json!({"status":"running"}));
                    }
                    "shell.raw" => {
                        s.partial.clear();
                        s.raw = true
                    }
                    "shell.send" => {
                        ensure!(a["raw"] == s.raw, "MODE_CHANGED");
                        let data = a["data"].as_str().context("INVALID_INPUT")?;
                        ensure!(s.raw || s.running.is_none(), "SESSION_BUSY");
                        // tmux parses a trailing semicolon as a command separator even with --.
                        // Hex keys keep untrusted bytes out of tmux's argument grammar.
                        let mut keys = vec!["send-keys", "-t", &i.pane_id, "-H"];
                        let bytes: Vec<_> = data.bytes().map(|b| format!("{b:02x}")).collect();
                        keys.extend(bytes.iter().map(String::as_str));
                        s.record.run(&keys).await?;
                    }
                    "shell.signal" => {
                        if matches!(text(a, "signal")?, "SIGTERM" | "SIGHUP") {
                            self.close(id, false).await?;
                            return Ok(json!({"status":"closed","ok":true}));
                        }
                        let key = match text(a, "signal")? {
                            "SIGINT" => "C-c",
                            "EOF" => "C-d",
                            _ => bail!("UNSUPPORTED_SIGNAL"),
                        };
                        s.record.run(&["send-keys", "-t", &i.pane_id, key]).await?;
                    }
                    t if t.starts_with("fs.") => {
                        return self.transfers.execute(&s.record, t, a, &self.policy, key)
                    }
                    _ => bail!("UNKNOWN_TOOL"),
                }
                Ok(json!({"status":"completed"}))
            }
        }
    }
    pub async fn call(&mut self, agent: &str, tool: &str, mut a: Value) -> Result<Value> {
        self.expire()?;
        self.active(agent)?;
        let mine: Vec<_> = self
            .sessions
            .values()
            .filter(|s| s.owner.as_deref() == Some(agent))
            .collect();
        match tool {
            "relay.status" => {
                if let Some(id) = a["requestId"].as_str() {
                    let r = self
                        .requests
                        .get_mut(id)
                        .filter(|r| r.agent == agent)
                        .context("NOT_FOUND")?;
                    if a["cancel"] == true {
                        ensure!(r.waiting(), "NOT_PENDING");
                        r.outcome = json!({"status":"cancelled"});
                        self.db.update(id, json!({"status":"cancelled"}))?;
                        self.db
                            .audit("cancelled", agent, r.session(), json!({"requestId":id}))?;
                    }
                    return Ok(r.result(id));
                }
                return Ok(
                    json!({"agentId":agent,"sessions":mine.len(),"activeSessions":mine.len(),
                        "reviewMode":self.policy.config.review_mode,"directSendMode":self.policy.config.direct_send_mode,
                        "transferReviewMode":self.policy.config.transfer_review_mode,
                        "redactionLabelCount":if mine.is_empty(){0}else{self.policy.labels("")["count"].as_u64().unwrap_or_default()},
                        "activeTransfers":mine.iter().map(|s|self.transfers.count(&s.info().terminal_id)).sum::<usize>(),
                        "pendingApprovals":self.requests.iter().filter(|(_,r)|r.agent==agent&&r.pending()).map(|(id,r)|r.result(id)).collect::<Vec<_>>(),"pending":self.requests.iter().filter(|(_,r)|r.agent==agent&&r.pending()).map(|(id,_)|id).collect::<Vec<_>>()}),
                );
            }
            "shell.open" => {
                if let Some(name) = a["alias"].as_str() {
                    alias(name)?;
                }
                if let Some(target) = a["target"].as_str() {
                    ensure!(a["workspace"].is_null(), "AMBIGUOUS_WORKSPACE");
                    let resolved = mine
                        .iter()
                        .find_map(|s| {
                            self.policy
                                .config
                                .workspace(&s.info().cwd)
                                .filter(|w| w.name == target)
                                .map(|w| w.path.as_str())
                        })
                        .unwrap_or(target);
                    a["workspace"] = json!(resolved);
                }
                ensure!(a["mode"].is_null() || a["mode"] == "normal", "INVALID_MODE");
                for field in ["cols", "rows"] {
                    ensure!(
                        a[field].is_null()
                            || a[field].as_u64().is_some_and(|v| (2..=1000).contains(&v)),
                        "INVALID_DIMENSIONS"
                    );
                }
                let path = a["workspace"].as_str();
                ensure!(
                    path.is_none_or(
                        |p| Path::new(p).is_absolute() && !p.chars().any(char::is_control)
                    ),
                    "INVALID_WORKSPACE"
                );
                if a["reuse"] != false {
                    if let Some(s) = mine.iter().find(|s| {
                        path.is_none_or(|p| s.info().cwd == p)
                            && a["alias"].as_str().is_none_or(|n| s.info().title == n)
                    }) {
                        s.record.verify().await?;
                        let mut v = s.summary();
                        v["status"] = json!("attached");
                        return Ok(v);
                    }
                }
                return self.submit(agent, tool, a).await;
            }
            "shell.attach" => {
                if let Some(s) = mine.iter().find(|s| {
                    a["sessionId"] == s.info().terminal_id
                        || (a["sessionId"].is_null() && a["alias"] == s.info().title)
                }) {
                    ensure!(self.policy.config.allowed(&s.info().cwd, tool), "DISABLED");
                    s.record.verify().await?;
                    return Ok(s.summary());
                }
                if a["recover"] == true {
                    text(&a, "sessionId")?;
                    return self.submit(agent, tool, a).await;
                }
                bail!("NOT_FOUND")
            }
            _ => ensure!(!mine.is_empty(), "NOT_AUTHORIZED"),
        }
        match tool {
            "shell.list_sessions" => {
                return Ok(json!({"sessions":mine.iter().map(|s|s.summary()).collect::<Vec<_>>()}))
            }
            "relay.targets" => {
                let roots: std::collections::BTreeSet<_> =
                    mine.iter().map(|s| &s.info().cwd).collect();
                let targets:Vec<_>=roots.iter().map(|p|json!({"id":p,"name":self.policy.config.workspace(p).map_or(p.as_str(),|w|&w.name)})).collect();
                return Ok(json!({"workspaces":roots,"count":targets.len(),"targets":targets}));
            }
            "relay.templates" => {
                return Ok(self.policy.templates(
                    &mine
                        .iter()
                        .map(|s| s.info().cwd.as_str())
                        .collect::<Vec<_>>(),
                ))
            }
            "relay.redaction" => {
                let root = if let Some(target) = a["target"].as_str() {
                    mine.iter()
                        .map(|s| s.info().cwd.as_str())
                        .find(|p| {
                            *p == target
                                || self
                                    .policy
                                    .config
                                    .workspace(p)
                                    .is_some_and(|w| w.name == target)
                        })
                        .context("NOT_FOUND")?
                } else {
                    ""
                };
                return Ok(self.policy.labels(root));
            }
            "relay.history" => {
                let limit = a["limit"].as_u64().unwrap_or(20).clamp(1, 100) as usize;
                let mut items = Vec::new();
                if let Some(id) = a["sessionId"].as_str() {
                    self.owned(agent, id)?;
                }
                for s in &mine {
                    let id = &s.info().terminal_id;
                    if a["sessionId"].as_str().is_some_and(|t| t != id) {
                        continue;
                    }
                    let mut q = Query {
                        kind: "commands".into(),
                        agent: Some(agent.into()),
                        session_id: Some(id.clone()),
                        limit,
                        ..Default::default()
                    };
                    loop {
                        let page = self.db.query(&q)?;
                        let rows = page["items"].as_array().unwrap();
                        items.extend(rows.iter().cloned());
                        if page["more"] != true || q.offset + rows.len() >= limit {
                            break;
                        }
                        q.offset += rows.len();
                    }
                }
                items.sort_by(|a, b| b["createdAt"].as_str().cmp(&a["createdAt"].as_str()));
                items.truncate(limit);
                return Ok(json!({"count":items.len(),"commands":items,"history":items}));
            }
            _ => {}
        }
        let id = text(&a, "sessionId")?.to_owned();
        self.owned(agent, &id)?;
        let s = &self.sessions[&id];
        let root = &s.info().cwd;
        ensure!(self.policy.config.allowed(root, tool), "DISABLED");
        if tool == "shell.capture" || tool == "shell.recv" {
            let mut value = if tool == "shell.capture" {
                s.capture(a["lines"].as_u64().unwrap_or(100).clamp(1, 100) as usize)
                    .await?
            } else {
                s.stream.as_ref().context("CONTROL_LOST")?.recv()?
            };
            let output = self
                .policy
                .redact(root, value["output"].as_str().unwrap_or_default());
            if tool == "shell.capture" {
                let lines = output.lines().collect::<Vec<_>>();
                value["lines"] = json!(lines);
                value["count"] = json!(lines.len());
                value["captureAt"] = json!(chrono::Utc::now().to_rfc3339());
            } else {
                value["data"] = json!(output);
            }
            value["sessionId"] = json!(id);
            value["alias"] = json!(s.info().title);
            value["output"] = json!(output);
            self.sessions.get_mut(&id).unwrap().activity = Instant::now();
            return Ok(value);
        }
        for k in ["command", "path"] {
            if let Some(input) = a[k].as_str() {
                a[k] = json!(self.policy.restore(root, input));
            }
        }
        if matches!(tool, "fs.stat" | "fs.list") {
            a["purpose"] = json!("读取工作区元数据");
            let verdict = self.policy.assess(root, tool, &a)?;
            let key = uid();
            let result = if verdict.decision == "deny" {
                Err(anyhow::anyhow!("BLACKLISTED"))
            } else {
                self.transfers
                    .execute(&s.record, tool, &a, &self.policy, &key)
            };
            self.db.command(&key,agent,&id,json!({"command":self.policy.output(root,&command_text(tool,&a)),"purpose":a["purpose"],
                "channel":tool,"status":if verdict.decision=="deny"{"denied"}else if result.is_ok(){"completed"}else{"failed"},
                "approvedBy":"readonly","reviewMode":self.policy.config.mode(root),"riskLevel":verdict.level,"riskScore":verdict.score,"riskReasons":verdict.reasons}))?;
            return result;
        }
        self.writable(agent, &id).await?;
        let s = self.sessions.get_mut(&id).unwrap();
        s.activity = Instant::now();
        match tool {
            "shell.close" => {
                self.close(&id, false).await?;
                return Ok(json!({"status":"closed"}));
            }
            "shell.exec" => {
                ensure!(!s.raw, "SESSION_BUSY");
                let cmd = text(&a, "command")?;
                ensure!(
                    cmd.len() <= 16384
                        && !cmd
                            .chars()
                            .any(|c| c.is_control() && !matches!(c, '\n' | '\t')),
                    "INVALID_COMMAND"
                );
                ensure!(
                    (1..=600).contains(&a["timeout"].as_u64().unwrap_or(60)),
                    "INVALID_TIMEOUT"
                );
            }
            "shell.send" => {
                let data = a["data"].as_str().context("INVALID_INPUT")?;
                ensure!(
                    !data.is_empty()
                        && data.len() <= 4096
                        && (s.raw || !data.chars().any(|c| c.is_control() && c != '\n')),
                    "INVALID_INPUT"
                );
                let purpose = text(&a, "purpose")?;
                ensure!(
                    purpose.chars().count() <= 500 && !purpose.chars().any(char::is_control),
                    "INVALID_PURPOSE"
                );
                let input = if s.raw {
                    data.to_string()
                } else {
                    ensure!(s.partial.len() + data.len() <= 16384, "LINE_TOO_LONG");
                    s.partial.push_str(data);
                    let Some(end) = s.partial.rfind('\n') else {
                        return Ok(json!({"status":"buffered","bufferedBytes":s.partial.len()}));
                    };
                    s.partial.drain(..=end).collect()
                };
                let restored = self.policy.restore(&s.info().cwd, &input);
                ensure!(restored.len() <= 16384, "INVALID_INPUT");
                a["data"] = json!(restored);
                a["raw"] = json!(s.raw);
            }
            "shell.raw" if a["on"] == false => {
                s.raw = false;
                return Ok(json!({"status":"completed"}));
            }
            "shell.raw" => ensure!(a["on"] == true, "INVALID_MODE"),
            "shell.signal" => {
                ensure!(
                    matches!(text(&a, "signal")?, "SIGINT" | "EOF" | "SIGTERM" | "SIGHUP"),
                    "UNSUPPORTED_SIGNAL"
                );
                if a["purpose"].is_null() {
                    a["purpose"] = a["signal"].clone()
                }
            }
            t if t.starts_with("fs.") => {
                if matches!(t, "fs.upload" | "fs.download") && a["phase"] != "begin" {
                    let result = self.transfers.progress(&s.record, t, &a, &self.db);
                    if let Some((key, r)) = self.requests.iter_mut().find(|(_, r)| {
                        r.agent == agent
                            && r.session() == id
                            && r.tool == t
                            && r.outcome["status"] == "ready"
                            && r.outcome["taskId"] == a["taskId"]
                    }) {
                        match &result {
                            Ok(v) if v["status"] == "completed" => {
                                r.outcome["status"] = json!("completed");
                                r.outcome["sha256"] = v["sha256"].clone();
                            }
                            Ok(v) if v["status"] == "aborted" => {
                                r.outcome["status"] = json!("cancelled")
                            }
                            Err(e) if !self.transfers.active(key) => {
                                r.outcome = crate::diagnostics::failed(e)
                            }
                            _ => {}
                        }
                    }
                    return result;
                }
                text(&a, "path")?;
            }
            _ => bail!("UNKNOWN_TOOL"),
        }
        self.submit(agent, tool, a).await
    }

    pub async fn manage(&mut self, action: Admin) -> Result<Value> {
        self.expire()?;
        ensure!(!self.stopping, "STOPPING");
        match action {
            Admin::Status => {
                let sessions: Vec<_> = self
                    .sessions
                    .values()
                    .map(|s| {
                        let mut v = s.summary();
                        v["owner"] = json!(s.owner);
                        v["personal"] = json!(s.record.personal);
                        v["readers"] = json!(s.clients.readers.len());
                        v["writers"] = json!(s.clients.writers.len());
                        v
                    })
                    .collect();
                let agents: Vec<_> = self
                    .agents
                    .iter()
                    .filter(|(_, a)| !a.disabled)
                    .map(|(k, a)| json!({"id":k,"name":a.name,"since":a.since}))
                    .collect();
                let pending:Vec<_>=self.requests.iter().filter(|(_,r)|r.pending()).map(|(id,r)|{
                    let user=&self.agents[&r.agent];
                    json!({"requestId":id,"agent":r.agent,"client":user.name,"connected":user.since,"tool":r.tool,
                        "risk":r.verdict,"aiReviewState":r.ai,"args":r.preview(),"deadline":r.deadline,"workspace":self.sessions.get(r.session()).map(|s|&s.info().cwd)})
                }).collect();
                return Ok(
                    json!({"url":self.url,"configPath":self.settings.path,"appearance":self.settings.appearance,"reviewMode":self.policy.config.review_mode,"sessions":sessions,"pending":pending,"agents":agents,"workspaces":self.db.workspaces()?}),
                );
            }
            Admin::History => return self.db.history(None, None),
            Admin::Create { workspace, alias } => {
                return self.create(&workspace, alias.as_deref(), None, "").await
            }
            Admin::Decide {
                id,
                approve,
                workspace,
            } => return self.decide(&id, approve, workspace, "human", "").await,
            Admin::Revoke { id } => self.revoke(&id)?,
            Admin::Disconnect { agent } => self.disconnect(&agent)?,
            Admin::Close { id } => self.close(&id, false).await?,
            Admin::Connect { id, readonly } => {
                self.observe(&id).await?;
                if !readonly {
                    self.invalidate(&id, "taken_over", false);
                    self.sessions
                        .get_mut(&id)
                        .unwrap()
                        .reservations
                        .push(Instant::now() + Duration::from_secs(8));
                }
                let s = &self.sessions[&id];
                return Ok(
                    json!({"info":s.info(),"before":if readonly{&s.clients.readers}else{&s.clients.writers}}),
                );
            }
            Admin::Confirm {
                id,
                readonly,
                before,
            } => {
                self.observe(&id).await?;
                let s = self.sessions.get_mut(&id).unwrap();
                let clients = if readonly {
                    &s.clients.readers
                } else {
                    &s.clients.writers
                };
                return Ok(json!({"attached":clients.iter().any(|p|!before.contains(p))}));
            }
            Admin::Stop => {
                self.stopping = true;
            }
            other => return self.management(other).await,
        }
        Ok(json!({"ok":true}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn expiry_disconnection_and_conflicting_retries() {
        let dir = tempfile::tempdir().unwrap();
        let db = Store::open(Path::new(":memory:")).unwrap();
        let (settings, policy) =
            crate::settings::Settings::open(dir.path().join("test.json"), dir.path(), &db).unwrap();
        let mut core = Core::new(db, settings, policy, String::new())
            .await
            .unwrap();
        let life = Arc::new(());
        core.register("A", "client", Arc::downgrade(&life)).unwrap();
        let r = core
            .call(
                "A",
                "shell.open",
                json!({"purpose":"test","requestId":"once"}),
            )
            .await
            .unwrap();
        let id = r["requestId"].as_str().unwrap();
        assert!(core
            .call(
                "A",
                "shell.open",
                json!({"purpose":"changed","requestId":"once"})
            )
            .await
            .is_err());
        core.requests.get_mut(id).unwrap().created -= Duration::from_secs(TTL);
        let decision = || Admin::Decide {
            id: id.into(),
            approve: true,
            workspace: Some("/tmp".into()),
        };
        assert!(core.manage(decision()).await.is_err());
        assert_eq!(core.requests[id].outcome["status"], "expired");
        let r = core
            .call("A", "shell.open", json!({"purpose":"disconnected"}))
            .await
            .unwrap();
        drop(life);
        assert!(core
            .manage(Admin::Decide {
                id: r["requestId"].as_str().unwrap().into(),
                approve: true,
                workspace: Some("/tmp".into())
            })
            .await
            .is_err());
        assert!(core.sessions.is_empty());
        assert!(core.manager.owned_sockets().await.is_empty());
    }
}
