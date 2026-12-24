//! 2026-12-22
//! 目的 让后台记录会话生命周期，桌面重建后还能显示同一会话及其最近变化。
//! 思路 每次尝试用 Identity 关联审计事件与窗口条目。工作线程维护 Lifecycle，
//! 先写入 SQLite，再通过 watch 发布最近的 Status。后台读取 watch 快照并序列化给界面。
//! 界面读取状态和返回时间以绘制列表，数据管道和工作线程仍由后台会话持有。
use crate::storage::Store;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

    // 2026-12-22 目的 使后台的重连检查与界面的按钮一致。
    // 思路 只有原尝试已终止才能创建新的登录。被拒绝、程序文件无效或审计失败的尝试
    // 不能从旧条目直接重连，由用户解决问题后重新发起。
    pub fn can_reconnect(self) -> bool {
        self.finished() && !matches!(self, Self::Denied | Self::Invalid | Self::AuditFailed)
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

#[derive(Clone, Serialize, Deserialize)]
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

#[derive(Clone, Serialize, Deserialize)]
pub struct Status {
    pub stage: Stage,
    pub digest: String,
    // 2026-12-22 目的 让不同窗口看到相同的状态更新时间。
    // 思路 使用后台生成的 Unix 秒数传输，桌面负责转换本地时区并格式化。
    pub updated: i64,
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
            // 2026-12-22 目的 让初始阶段也有明确时间。
            // 思路 创建 watch 通道时记录后台时刻，首个审计阶段发出前即可给桌面读取。
            updated: chrono::Utc::now().timestamp(),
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
            // 2026-12-22 目的 让更新时间反映状态发布，且可在桌面重建后复用。
            // 思路 审计成功时发布实际阶段，写入失败时发布 AuditFailed。两条路径都更新同一时间字段。
            updated: chrono::Utc::now().timestamp(),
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
