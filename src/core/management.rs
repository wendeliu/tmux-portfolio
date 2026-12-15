use super::*;
impl Core {
    pub(super) fn collect_frame(&mut self, id: &str) -> Result<()> {
        let s = &mut self.sessions.get_mut(id).context("NOT_FOUND")?;
        if let Some(stream) = &s.stream {
            let frame = stream.drain_recording();
            let text = frame["output"].as_str().unwrap_or_default();
            if !text.is_empty() {
                s.activity = Instant::now();
            }
            if self.policy.config.recording {
                self.db.frame(
                    id,
                    &self.policy.redact(&s.info().cwd, text),
                    frame["truncated"] == true,
                )?;
            }
        }
        Ok(())
    }
    pub(super) async fn idle(&mut self, id: &str) -> bool {
        let mins = self.policy.config.idle_timeout_min;
        let s = &self.sessions[id];
        if mins == 0
            || s.owner.is_none()
            || s.activity.elapsed().as_secs() < mins * 60
            || s.exclusive()
            || !s.clients.readers.is_empty()
            || !s.partial.is_empty()
            || self.transfers.count(id) > 0
            || self
                .requests
                .values()
                .any(|r| r.session() == id && r.pending())
        {
            return false;
        }
        let metadata = s
            .record
            .run(&[
                "display-message",
                "-p",
                "-t",
                &s.info().pane_id,
                "#{session_windows}:#{window_panes}:#{pane_current_command}:#{pane_pid}",
            ])
            .await;
        let Ok(meta) = metadata else { return false };
        let Some(pid) = meta
            .trim()
            .strip_prefix("1:1:bash:")
            .and_then(|pid| pid.parse::<u32>().ok())
        else {
            return false;
        };
        #[cfg(target_os = "linux")]
        return std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
            .is_ok_and(|p| p.trim().is_empty());
        #[cfg(target_os = "macos")]
        return tokio::process::Command::new("/usr/bin/pgrep")
            .args(["-P", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await
            .is_ok_and(|status| status.code() == Some(1));
    }
    fn save_policy(&mut self, config: Config, key: Option<String>) -> Result<Value> {
        let policy = Policy::new(config)?;
        let key = self.model_key_for(&policy.config.ai, key)?;
        self.db.configure(&policy.config, &self.settings, &key)?;
        self.settings.model_api_key = key;
        self.policy = policy;
        self.delegated.clear();
        self.discard_reviews()?;
        Ok(json!({"status":"saved"}))
    }
    fn apply_policy(&mut self, config: Config) -> Result<Value> {
        let saved = self.save_policy(config, None)?;
        for (id, r) in &mut self.requests {
            if r.pending() || self.transfers.active(id) {
                r.outcome = json!({"status":"policy_changed"});
                self.db.update(id, r.outcome.clone())?;
            }
        }
        self.transfers = Transfers::default();
        for id in self.sessions.keys().cloned().collect::<Vec<_>>() {
            let s = self.sessions.get_mut(&id).unwrap();
            s.partial.clear();
            s.raw = false;
            if s.owner.is_some() && !self.policy.config.allowed(&s.info().cwd, "shell.open") {
                self.revoke(&id)?;
            }
        }
        Ok(saved)
    }
    pub(super) async fn management(&mut self, action: Admin) -> Result<Value> {
        match action {
            Admin::AiTest
            | Admin::AiTestDraft { .. }
            | Admin::AiReset
            | Admin::AiAgent { .. }
            | Admin::AiResetAgent { .. }
            | Admin::AiStatus => self.ai_admin(action),
            Admin::AiConfigure {
                config,
                model_api_key,
            } => {
                let mut policy = self.policy.config.clone();
                policy.ai = *config;
                self.save_policy(policy, model_api_key)
            }
            Admin::Appearance { theme, language } => {
                self.settings
                    .update_appearance(&self.policy.config, theme, language)?;
                Ok(json!(self.settings.appearance))
            }
            Admin::Config => Ok(serde_json::to_value(&self.policy.config)?),
            Admin::Configure { config } => self.apply_policy(*config),
            Admin::Seed { kind } => {
                let mut c = self.policy.config.clone();
                let n = c.seed(&kind)?;
                if n != 0 {
                    self.apply_policy(c)?;
                }
                Ok(json!({"inserted":n}))
            }
            Admin::Simulate {
                workspace,
                tool,
                mut args,
            } => {
                for k in ["command", "data", "path"] {
                    if let Some(input) = args[k].as_str() {
                        args[k] = json!(self.policy.restore(&workspace, input));
                    }
                }
                Ok(serde_json::to_value(
                    self.policy.assess(&workspace, &tool, &args)?,
                )?)
            }
            Admin::Query { query } => self.db.query(&query),
            Admin::Recording { id } => self.db.recording(&id),
            Admin::Backup => self.db.backup(),
            Admin::Stats => {
                let mut out = self.db.stats()?;
                out["activeSessionCount"] = json!(self.sessions.len());
                out["pendingApprovalCount"] =
                    json!(self.requests.values().filter(|r| r.pending()).count());
                out["maxSessions"] = json!(self.policy.config.max_sessions);
                out["activeTransfers"] = json!(self
                    .sessions
                    .keys()
                    .map(|id| self.transfers.count(id))
                    .sum::<usize>());
                Ok(out)
            }
            Admin::Health => {
                let mut sessions = vec![];
                for (id, s) in &self.sessions {
                    let start = Instant::now();
                    let alive = s.record.verify().await.is_ok();
                    sessions.push(json!({"sessionId":id,"healthy":alive,"latencyMs":start.elapsed().as_millis(),"idleSeconds":s.activity.elapsed().as_secs()}));
                }
                let mut roots = self.db.workspaces()?;
                for w in &self.policy.config.workspaces {
                    if !roots.contains(&w.path) {
                        roots.push(w.path.clone())
                    }
                }
                let workspaces:Vec<_>=roots.iter().map(|root|json!({"path":root,"enabled":self.policy.config.allowed(root,"shell.open"),
                    "healthy":workspace(root).is_ok_and(|s|&s==root),"reviewMode":self.policy.config.mode(root)})).collect();
                Ok(
                    json!({"url":self.url,"workspaces":workspaces,"sessions":sessions,"tmux":tmux_mcp_rs::tmux::managed_tmux_program().is_file(),
                    "bash":Path::new("/bin/bash").is_file(),"gnomeTerminal":Path::new("/usr/bin/gnome-terminal").is_file()}),
                )
            }
            Admin::Batch { operation, ids } => {
                ensure!(
                    matches!(operation.as_str(), "purge" | "close" | "revoke" | "reject")
                        && !ids.is_empty(),
                    "INVALID_BATCH"
                );
                let mut results = vec![];
                for id in ids {
                    let result = match operation.as_str() {
                        "reject" => self
                            .decide(&id, false, None, "human", "批量拒绝")
                            .await
                            .map(|_| ()),
                        "revoke" => self.revoke(&id),
                        "close" => self.close(&id, false).await,
                        _ => self.db.purge(&id),
                    };
                    results.push(json!({"id":id,"success":result.is_ok(),"error":result.err().map(|e|e.to_string())}));
                }
                Ok(json!({"results":results}))
            }
            Admin::Reject { id, reason } => self.decide(&id, false, None, "human", &reason).await,
            _ => bail!("UNKNOWN_ACTION"),
        }
    }
}
