use crate::storage::Store;
use anyhow::{Context, Result};
use serde_json::json;
use std::path::{Path, PathBuf};
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Checking,
    Pending,
    Opening,
    Login,
    Ready,
    Running,
    Ended,
    Disconnected,
    Denied,
    Cancelled,
    Invalid,
    Failed,
    AuditFailed,
}

impl Stage {
    pub fn finished(self) -> bool {
        matches!(
            self,
            Self::Ended
                | Self::Disconnected
                | Self::Denied
                | Self::Cancelled
                | Self::Invalid
                | Self::Failed
                | Self::AuditFailed
        )
    }

    fn event(self) -> &'static str {
        match self {
            Self::Checking => "srpc_checking",
            Self::Pending => "srpc_requested",
            Self::Opening => "srpc_opening",
            Self::Login => "srpc_login",
            Self::Ready => "srpc_ready",
            Self::Running => "srpc_running",
            Self::Ended => "srpc_ended",
            Self::Disconnected => "srpc_disconnected",
            Self::Denied => "srpc_denied",
            Self::Cancelled => "srpc_cancelled",
            Self::Invalid => "srpc_invalid",
            Self::Failed => "srpc_failed",
            Self::AuditFailed => "srpc_audit_failed",
        }
    }
}

#[derive(Clone)]
pub struct Identity {
    pub id: String,
    pub path: PathBuf,
    previous: Option<String>,
    application_request: bool,
}

impl Identity {
    pub fn new(path: PathBuf, previous: Option<String>, application_request: bool) -> Self {
        Self {
            id: format!("srpc-{}", uuid::Uuid::new_v4()),
            path,
            previous,
            application_request,
        }
    }
}

#[derive(Clone)]
pub struct Status {
    pub stage: Stage,
    pub digest: String,
    pub updated: chrono::DateTime<chrono::Local>,
}

pub struct Lifecycle {
    store: Store,
    identity: Identity,
    tx: watch::Sender<Status>,
    pub digest: String,
}

impl Lifecycle {
    pub fn channel(stage: Stage) -> (watch::Sender<Status>, watch::Receiver<Status>) {
        watch::channel(Status {
            stage,
            digest: String::new(),
            updated: chrono::Local::now(),
        })
    }

    pub fn open(
        db: &Path,
        identity: Identity,
        tx: watch::Sender<Status>,
        digest: String,
    ) -> Result<Self> {
        let store = Store::open_srpc_audit(db).context("S-RPC audit unavailable");
        if store.is_err() {
            tx.send_modify(|status| status.stage = Stage::AuditFailed);
        }
        Ok(Self {
            store: store?,
            identity,
            tx,
            digest,
        })
    }

    pub fn set(&mut self, stage: Stage) -> Result<()> {
        let result = self.store.audit(
            stage.event(),
            "",
            &self.identity.id,
            json!({
                "program": self.identity.path.to_string_lossy(),
                "sha256": self.digest,
                "previousSessionId": self.identity.previous,
                "source": if self.identity.application_request { "application" } else { "manual" },
            }),
        );
        self.tx.send_replace(Status {
            stage: if result.is_ok() {
                stage
            } else {
                Stage::AuditFailed
            },
            digest: self.digest.clone(),
            updated: chrono::Local::now(),
        });
        result.context("S-RPC audit write failed")
    }

    pub fn finish(&mut self, result: Result<Stage>) -> Result<()> {
        if self.tx.borrow().stage != Stage::AuditFailed {
            self.set(result.as_ref().copied().unwrap_or(Stage::Failed))?;
        }
        result.map(|_| ())
    }
}
