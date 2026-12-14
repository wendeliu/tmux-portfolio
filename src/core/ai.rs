use super::*;
use std::collections::VecDeque;

struct Job {
    id: String,
    attempt: u8,
    started: Instant,
    task: tokio::task::JoinHandle<Result<(bool, String)>>,
}
#[derive(Default)]
pub(super) struct Queue {
    queue: VecDeque<(String, u8)>,
    job: Option<Job>,
    failures: u8,
    last: Value,
}
impl Drop for Queue {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            job.task.abort()
        }
    }
}
impl Core {
    pub(super) fn enqueue(&mut self, id: &str) {
        let req = self.requests.get_mut(id).unwrap();
        if !self.policy.config.ai.enabled
            || req.verdict.level == Level::Critical
            || req.verdict.decision != "pending"
            || !(req.tool == "shell.exec" || req.tool == "shell.send" && req.args["raw"] == false)
        {
            return;
        }
        req.ai = "queued".into();
        self.ai.queue.push_back((id.into(), 0));
    }
    pub(super) fn ai_admin(&mut self, action: Admin) -> Result<Value> {
        match action {
            Admin::AiReset => {
                self.ai.failures = 0;
                self.db.audit("ai_reset", "", "", json!({}))?;
            }
            Admin::AiTest => {
                ensure!(
                    !self.ai.queue.iter().any(|(id, _)| id == "test"),
                    "TEST_PENDING"
                );
                self.ai.queue.push_front(("test".into(), 0));
                self.ai.last = json!({"status":"testing"});
            }
            _ => {}
        }
        Ok(
            json!({"enabled":self.policy.config.ai.enabled,"circuitOpen":self.ai.failures>=self.policy.config.ai.failure_threshold,
            "failures":self.ai.failures,"queue":self.ai.queue,"running":self.ai.job.as_ref().map(|j|&j.id),"lastTest":self.ai.last}),
        )
    }
    pub(super) async fn review_tick(&mut self) -> Result<()> {
        let cfg = self.policy.config.ai.clone();
        if let Some(job) = self.ai.job.take() {
            if job.id != "test" && !self.requests.get(&job.id).is_some_and(Request::pending) {
                job.task.abort();
            } else if !job.task.is_finished() {
                self.ai.job = Some(job);
                return Ok(());
            } else {
                let result = job.task.await?;
                let ms = job.started.elapsed().as_millis();
                if job.id == "test" {
                    self.ai.last = json!({"ok":result.is_ok(),"elapsedMs":ms,"status":if result.is_ok(){"success"}else{"failed"},"error":result.err().map(|e|e.to_string())});
                    self.db.audit("ai_test", "", "", self.ai.last.clone())?;
                } else {
                    let req = &self.requests[&job.id];
                    match result {
                        Ok((approved, reason)) => {
                            let root = &self.sessions[req.session()].info().cwd;
                            let reason = self.policy.output(root, &reason);
                            self.ai.failures = 0;
                            self.db.audit("ai_decision",&req.agent,req.session(),json!({"requestId":job.id,"approve":approved,"reason":reason,"elapsedMs":ms,"attempt":job.attempt}))?;
                            self.requests.get_mut(&job.id).unwrap().ai =
                                if approved { "approved" } else { "rejected" }.into();
                            self.decide(&job.id, approved, None, "ai", &reason).await?;
                        }
                        Err(e) => {
                            self.ai.failures = self.ai.failures.saturating_add(1);
                            self.db.audit("ai_error",&req.agent,req.session(),json!({"requestId":job.id,"error":e.to_string(),"attempt":job.attempt,"elapsedMs":ms}))?;
                            let req = self.requests.get_mut(&job.id).unwrap();
                            if job.attempt < cfg.retry_count {
                                req.ai = "retry".into();
                                self.ai.queue.push_back((job.id, job.attempt + 1));
                            } else {
                                req.ai = "manual".into();
                            }
                        }
                    }
                }
            }
        }
        self.ai
            .queue
            .retain(|(id, _)| id == "test" || self.requests.get(id).is_some_and(Request::pending));
        if self.ai.failures >= cfg.failure_threshold
            && !self.ai.queue.front().is_some_and(|(id, _)| id == "test")
        {
            for (id, _) in self.ai.queue.drain(..) {
                if let Some(req) = self.requests.get_mut(&id) {
                    req.ai = "manual".into();
                }
            }
            return Ok(());
        }
        let Some((id, attempt)) = self.ai.queue.pop_front() else {
            return Ok(());
        };
        let payload = if id == "test" {
            json!({"command":"pwd","purpose":"connection test"})
        } else {
            let req = self.requests.get_mut(&id).unwrap();
            let s = self.sessions.get(req.session()).context("NOT_FOUND")?;
            let root = &s.info().cwd;
            let mut history = vec![];
            if cfg.history_count > 0 {
                let rows = self.db.query(&Query {
                    kind: "commands".into(),
                    agent: Some(req.agent.clone()),
                    session_id: Some(req.session().into()),
                    limit: cfg.history_count + 1,
                    ..Default::default()
                })?;
                for row in rows["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|v| v["id"] != id)
                    .take(cfg.history_count)
                {
                    history.push(json!({"command":self.policy.output(root,row["command"].as_str().unwrap_or("")),"status":row["status"]}));
                }
            }
            req.ai = "reviewing".into();
            self.db.audit(
                "ai_started",
                &req.agent,
                req.session(),
                json!({"requestId":id,"attempt":attempt}),
            )?;
            json!({"commandId":id,"sessionId":req.session(),"command":self.policy.output(root,&command_text(&req.tool,&req.args)),
                "purpose":self.policy.output(root,text(&req.args,"purpose")?),"risk":req.verdict,"history":history})
        };
        self.ai.job = Some(Job {
            id,
            attempt,
            started: Instant::now(),
            task: tokio::spawn(async move { cfg.run(payload).await }),
        });
        Ok(())
    }
}
