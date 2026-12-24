//! In-memory ownership and cancellation-safe lifecycle of independent local terminals.
//!
//! Every terminal owns one private directory and tmux server. GNOME Terminal is
//! only an attached viewer: its CLI lifetime is not the terminal's lifetime.
//! No persistence, process-wide tmux kill, default-socket fallback, or shell-text
//! launcher is used. Call `shutdown` before dropping the manager.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::sync::{oneshot, watch, Mutex};
use tokio::task::{JoinHandle, JoinSet};
use uuid::Uuid;

use crate::errors::{Error, Result};
use crate::security::ManagedTerminalConfig;
use crate::tmux;
use crate::types::{ClientInfo, Session};

const MAX_TITLE_BYTES: usize = 256;
const ADMIN_SNAPSHOT_BUDGET: Duration = Duration::from_secs(3);
const ADMIN_SNAPSHOT_CONCURRENCY: usize = 4;
const ADMIN_OPERATION_LOCK_TIMEOUT: Duration = Duration::from_secs(1);
const ADMIN_WINDOW_TIMEOUT: Duration = Duration::from_secs(13);
const SESSION_FORMAT: &str =
    "#{session_id}\t#{session_name}\t#{?session_attached,1,0}\t#{session_windows}";

/// An environment owned by this MCP process. Pane/session IDs are socket-local.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ManagedTerminalInfo {
    pub terminal_id: String,
    pub socket: String,
    pub session_id: String,
    pub session_name: String,
    pub window_id: String,
    pub pane_id: String,
    pub cwd: String,
    pub title: String,
    pub attached: bool,
}

/// Administrative observations only; visibility never confers an MCP grant.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedTerminalSnapshot {
    pub terminal_id: String,
    /// One of starting, active, closing, or cleanupFailed.
    pub phase: String,
    pub info: Option<ManagedTerminalInfo>,
    pub cleanup_error: Option<String>,
    pub probe_error: Option<String>,
    pub live: Option<bool>,
}

/// 单个 managed terminal 的 lifecycle 阶段；Closed 表示 cleanup 已完成且 entry 已移出注册表。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Starting,
    Active,
    Closing,
    CleanupFailed,
    Closed,
}

impl Phase {
    /// 返回该 phase 对外的管理快照名称；Closed 不对外暴露，返回 None。
    fn admin_name(self) -> Option<&'static str> {
        match self {
            Self::Starting => Some("starting"),
            Self::Active => Some("active"),
            Self::Closing => Some("closing"),
            Self::CleanupFailed => Some("cleanupFailed"),
            Self::Closed => None,
        }
    }
}

/// 单个 entry 的可变 lifecycle 状态：当前 phase、最近一次成功的元数据与 cleanup 错误。
struct EntryState {
    phase: Phase,
    info: Option<ManagedTerminalInfo>,
    cleanup_error: Option<String>,
}

/// 一个 owned tmux server 的注册表项：ID、owned socket、私有目录、operation 锁与状态。
struct Entry {
    id: String,
    socket: String,
    directory: PathBuf,
    bash_rc: Option<String>,
    // Serializes bootstrap, probes, and cleanup. Never held by authorization's
    // initial phase check, so a starting/closing entry never receives a grant.
    operation: Mutex<()>,
    state: Mutex<EntryState>,
}

/// 进程内 lifecycle 注册表：全部 entry 与独立运行的后台创建/清理任务句柄。
#[derive(Default)]
struct Registry {
    entries: BTreeMap<String, Arc<Entry>>,
    // Tasks are registered before the create/close call can yield. Dropping a
    // request never aborts a task which may already have spawned a server.
    tasks: Vec<JoinHandle<()>>,
}

/// tmux 与 GNOME Terminal 可执行文件路径及 launch/attach 超时；仅测试可注入。
#[derive(Clone)]
struct Programs {
    tmux: PathBuf,
    terminal: PathBuf,
    launch_timeout: Duration,
    attach_timeout: Duration,
}

impl Default for Programs {
    /// 生产默认值：固定系统路径的 tmux 与 GNOME Terminal，5 秒 launch/attach 超时。
    fn default() -> Self {
        Self {
            tmux: tmux::managed_tmux_program().into(),
            terminal: PathBuf::from("/usr/bin/gnome-terminal"),
            launch_timeout: Duration::from_secs(5),
            attach_timeout: Duration::from_secs(5),
        }
    }
}

/// Per-MCP managed-terminal registry. Configuration defaults are supplied by the
/// security module; this layer never grants capabilities or bypasses filters.
pub struct ManagedTerminalManager {
    config: ManagedTerminalConfig,
    registry: Arc<Mutex<Registry>>,
    stopped: AtomicBool,
    shutdown_tx: watch::Sender<bool>,
    default_cwd: std::io::Result<PathBuf>,
    programs: Programs,
}

impl ManagedTerminalManager {
    /// 用 security 模块提供的配置构造 manager；此时不注册 entry、不启动任何 tmux server。
    pub fn new(config: ManagedTerminalConfig) -> Self {
        let (shutdown_tx, _) = watch::channel(false);
        Self {
            config,
            registry: Arc::new(Mutex::new(Registry::default())),
            stopped: AtomicBool::new(false),
            shutdown_tx,
            default_cwd: std::env::current_dir(),
            programs: Programs::default(),
        }
    }

    /// 返回 managed terminal 功能是否由配置启用。
    pub fn enabled(&self) -> bool {
        self.config.enabled
    }

    /// 统一前置校验：功能启用、Unix 平台、manager 未 shutdown、且非 SSH 模式；任一不满足即报错。
    fn check_running(&self) -> Result<()> {
        if !self.enabled() {
            return Err(Error::PolicyDenied {
                message: "managed terminals are disabled".into(),
            });
        }
        if !cfg!(unix) {
            return Err(Error::InvalidArgument {
                message: "managed terminals require a Unix platform".into(),
            });
        }
        if self.stopped.load(Ordering::Acquire) {
            return Err(Error::PolicyDenied {
                message: "managed terminal manager is shutting down".into(),
            });
        }
        if tmux::ssh_enabled()? {
            return Err(Error::InvalidArgument {
                message: "managed terminals are local-only; SSH mode is enabled".into(),
            });
        }
        Ok(())
    }

    /// Create an owned Bash session and confirm that a desktop viewer attached.
    pub async fn create(
        self: &Arc<Self>,
        cwd: Option<String>,
        title: Option<String>,
    ) -> Result<ManagedTerminalInfo> {
        self.create_owned(cwd, title, false, None).await
    }

    /// Create an owned Bash session without a desktop viewer.
    pub async fn create_headless(
        self: &Arc<Self>,
        cwd: Option<String>,
        title: Option<String>,
    ) -> Result<ManagedTerminalInfo> {
        self.create_owned(cwd, title, true, None).await
    }

    /// The embedding application supplies trusted startup code, never the workspace.
    pub async fn create_headless_with_bash_rc(
        self: &Arc<Self>,
        cwd: Option<String>,
        title: Option<String>,
        bash_rc: String,
    ) -> Result<ManagedTerminalInfo> {
        self.create_owned(cwd, title, true, Some(bash_rc)).await
    }

    // Pending entries and failed cleanup count against quota. Cancellation rolls
    // back even if tmux started before the caller received the terminal identity.
    /// create/create_headless 的公共实现：注册 Starting entry 后，把 bootstrap 交给独立 task
    /// 执行（create_transaction），再通过 oneshot receipt 处理取消竞争。被 MCP 工具
    /// create-terminal 调用（server.rs）；配额含 pending 与 cleanup-failed 的 entry。
    async fn create_owned(
        self: &Arc<Self>,
        cwd: Option<String>,
        title: Option<String>,
        headless: bool,
        bash_rc: Option<String>,
    ) -> Result<ManagedTerminalInfo> {
        self.check_running()?;
        if !headless {
            check_desktop_environment()?;
        }
        let title = title.unwrap_or_else(|| "Agent Terminal".into());
        validate_title(&title)?;
        let cwd = self.resolve_cwd(cwd).await?;
        self.reclaim_ended().await?;

        let (result_tx, result_rx) = oneshot::channel();
        // An explicit receipt closes the cancellation race between send() and
        // the request future being polled. A dropped request drops this sender.
        let (receipt_tx, receipt_rx) = oneshot::channel();
        {
            let mut registry = self.registry.lock().await;
            self.check_running()?;
            registry.tasks.retain(|task| !task.is_finished());
            if registry.entries.len() >= self.config.max_active {
                return Err(Error::PolicyDenied {
                    message: format!(
                        "managed terminal quota reached (max_active = {}); starting and cleanup-pending terminals count",
                        self.config.max_active
                    ),
                });
            }
            let id = Uuid::new_v4().to_string();
            let (directory, socket) = private_socket_directory()?;
            let entry = Arc::new(Entry {
                id: id.clone(),
                socket,
                directory,
                bash_rc,
                operation: Mutex::new(()),
                state: Mutex::new(EntryState {
                    phase: Phase::Starting,
                    info: None,
                    cleanup_error: None,
                }),
            });
            registry.entries.insert(id, Arc::clone(&entry));
            let manager = Arc::clone(self);
            registry.tasks.push(tokio::spawn(async move {
                manager
                    .create_transaction(entry, cwd, title, headless, result_tx, receipt_rx)
                    .await;
            }));
        }
        let result = result_rx.await.map_err(|_| Error::Tmux {
            message:
                "managed terminal creation task ended unexpectedly; cleanup remains registered"
                    .into(),
        })?;
        if result.is_ok() {
            self.check_running()?;
            // No await between acknowledging receipt and returning to the caller.
            receipt_tx.send(()).map_err(|_| Error::Tmux {
                message: "managed terminal creation was cancelled before delivery".into(),
            })?;
        }
        result
    }

    /// 解析并校验 cwd：未提供时回退到 MCP 启动目录，要求存在、绝对路径且为 UTF-8 目录。
    async fn resolve_cwd(&self, cwd: Option<String>) -> Result<String> {
        let cwd = match cwd {
            Some(cwd) => PathBuf::from(cwd),
            None => self
                .default_cwd
                .as_ref()
                .map_err(|error| Error::InvalidArgument {
                    message: format!("cannot determine MCP startup directory: {error}"),
                })?
                .clone(),
        };
        if !cwd.is_absolute() {
            return Err(Error::InvalidArgument {
                message: "cwd must be an existing absolute directory".into(),
            });
        }
        let cwd = tokio::fs::canonicalize(&cwd)
            .await
            .map_err(|error| Error::InvalidArgument {
                message: format!("cannot resolve cwd {}: {error}", cwd.display()),
            })?;
        if !tokio::fs::metadata(&cwd)
            .await
            .map_err(|error| Error::InvalidArgument {
                message: format!("cannot inspect cwd: {error}"),
            })?
            .is_dir()
        {
            return Err(Error::InvalidArgument {
                message: "cwd must be an existing absolute directory".into(),
            });
        }
        cwd.into_os_string()
            .into_string()
            .map_err(|_| Error::InvalidArgument {
                message: "cwd must be valid UTF-8".into(),
            })
    }

    /// create_owned 派生的独立后台事务：持 operation 锁执行 bootstrap，失败或被
    /// close/shutdown 抢占时回滚 cleanup_entry，成功后等待 caller 的 receipt，
    /// receipt 丢失同样回滚。该 task 不随请求 future 的取消而中止。
    async fn create_transaction(
        self: &Arc<Self>,
        entry: Arc<Entry>,
        cwd: String,
        title: String,
        headless: bool,
        result_tx: oneshot::Sender<Result<ManagedTerminalInfo>>,
        receipt_rx: oneshot::Receiver<()>,
    ) {
        let _operation = entry.operation.lock().await;
        // Do not cancel bootstrap by selecting on the request's lifetime: tmux
        // may already have forked a server even if its command is still running.
        let created = if result_tx.is_closed() || self.stopped.load(Ordering::Acquire) {
            Err(Error::Tmux {
                message: "managed terminal creation cancelled".into(),
            })
        } else {
            self.bootstrap(&entry, &cwd, &title, headless, &result_tx)
                .await
        };
        let info = match created {
            Ok(info) => info,
            Err(error) => {
                let error = match cleanup_entry(&self.registry, &entry, &self.programs).await {
                    Ok(_) => error,
                    Err(cleanup) => Error::Tmux {
                        message: format!("{error}; rollback failed: {cleanup}"),
                    },
                };
                let _ = result_tx.send(Err(error));
                return;
            }
        };
        let may_publish = {
            let mut state = entry.state.lock().await;
            if !self.stopped.load(Ordering::Acquire)
                && state.phase == Phase::Starting
                && !result_tx.is_closed()
            {
                state.info = Some(info.clone());
                state.phase = Phase::Active;
                true
            } else {
                state.phase = Phase::Closing;
                false
            }
        };
        let mut shutdown = self.shutdown_tx.subscribe();
        if !may_publish {
            let cleanup = cleanup_entry(&self.registry, &entry, &self.programs).await;
            let message = match cleanup {
                Ok(_) => "managed terminal creation cancelled by close or shutdown".into(),
                Err(error) => format!("managed terminal creation cancelled; {error}"),
            };
            let _ = result_tx.send(Err(Error::Tmux { message }));
            return;
        }
        if result_tx.send(Ok(info)).is_ok() && !self.stopped.load(Ordering::Acquire) {
            let received = tokio::select! {
                received = receipt_rx => received.is_ok(),
                _ = shutdown.changed() => false,
            };
            if received && !self.stopped.load(Ordering::Acquire) {
                return;
            }
        }
        // The request went away, shutdown began, or close raced bootstrap.
        if let Err(error) = cleanup_entry(&self.registry, &entry, &self.programs).await {
            tracing::warn!(terminal_id = %entry.id, socket = %entry.socket, %error, "managed terminal rollback failed");
        }
    }

    /// 对指定 entry 的 owned socket 执行一条 tmux 命令并返回 stdout；所有 tmux 访问都经此路由。
    async fn execute(&self, entry: &Entry, args: &[&str]) -> Result<String> {
        tmux::execute_managed_tmux_with_program(&self.programs.tmux, args, &entry.socket).await
    }

    /// bootstrap 每个阶段之间的取消/关闭检查：请求被 drop、manager 已 shutdown 或 phase
    /// 不再是 Starting 时立即报错，保证随时可以回滚。
    async fn check_creation_live(
        &self,
        entry: &Entry,
        result_tx: &oneshot::Sender<Result<ManagedTerminalInfo>>,
    ) -> Result<()> {
        self.check_running()?;
        if result_tx.is_closed() || entry.state.lock().await.phase != Phase::Starting {
            return Err(Error::Tmux {
                message: "managed terminal creation cancelled by caller or close".into(),
            });
        }
        Ok(())
    }

    /// 创建 owned tmux server：new-session（clean Bash）、定位初始 window/pane、校验元数据
    /// 一致性，并在非 headless 时 launch_viewer 且轮询等待 client attach。由 create_transaction
    /// 在 operation 锁内调用，期间多次调用 check_creation_live 以支持取消与回滚。
    async fn bootstrap(
        &self,
        entry: &Entry,
        cwd: &str,
        title: &str,
        headless: bool,
        result_tx: &oneshot::Sender<Result<ManagedTerminalInfo>>,
    ) -> Result<ManagedTerminalInfo> {
        self.check_creation_live(entry, result_tx).await?;
        let session_name = format!("agent-{}", entry.id);
        let rc = entry.directory.join("portfolio.bash");
        let rc_path = if let Some(script) = &entry.bash_rc {
            tokio::fs::write(&rc, script).await.map_err(|error| Error::Tmux {
                message: format!("cannot prepare private Bash startup file: {error}"),
            })?;
            Some(rc.to_str().ok_or_else(|| Error::Tmux {
                message: "invalid Bash startup path".into(),
            })?)
        } else {
            None
        };
        let session = tmux::create_managed_session_with_program(
            &self.programs.tmux,
            &session_name,
            cwd,
            &entry.socket,
            rc_path,
        )
        .await?;
        self.check_creation_live(entry, result_tx).await?;
        let windows = self
            .execute(
                entry,
                &[
                    "list-windows",
                    "-t",
                    &session.id,
                    "-F",
                    "#{window_id}\t#{window_name}\t#{?window_active,1,0}",
                ],
            )
            .await?;
        let windows = tmux::parse_windows(windows.trim(), &session.id);
        let window = windows
            .iter()
            .find(|window| window.active)
            .or_else(|| windows.first())
            .ok_or_else(|| Error::Parse {
                message: "managed session did not contain an initial window".into(),
            })?;
        self.check_creation_live(entry, result_tx).await?;
        let panes = self
            .execute(
                entry,
                &[
                    "list-panes",
                    "-t",
                    &window.id,
                    "-F",
                    "#{pane_id}\t#{pane_title}\t#{?pane_active,1,0}",
                ],
            )
            .await?;
        let panes = tmux::parse_panes(panes.trim(), &window.id);
        let pane = panes
            .iter()
            .find(|pane| pane.active)
            .or_else(|| panes.first())
            .ok_or_else(|| Error::Parse {
                message: "managed window did not contain an initial pane".into(),
            })?;
        self.check_creation_live(entry, result_tx).await?;
        let detail = self
            .execute(
                entry,
                &["display-message", "-p", "-t", &pane.id, "#{pane_id}\t#{window_id}\t#{session_id}\t#{?pane_active,1,0}\t#{pane_title}\t#{pane_current_path}\t#{pane_current_command}\t#{pane_width}\t#{pane_height}\t#{pane_pid}\t#{?pane_in_mode,1,0}"],
            )
            .await?;
        let detail = tmux::parse_pane_info(&detail)?;
        if detail.id != pane.id
            || detail.window_id != window.id
            || detail.session_id != session.id
            || !Path::new(&detail.current_path).is_absolute()
        {
            return Err(Error::Parse {
                message: "managed pane metadata does not match its owned session/window".into(),
            });
        }
        let mut info = ManagedTerminalInfo {
            terminal_id: entry.id.clone(),
            socket: entry.socket.clone(),
            session_id: session.id,
            session_name,
            window_id: window.id.clone(),
            pane_id: pane.id.clone(),
            cwd: detail.current_path,
            title: title.to_owned(),
            attached: false,
        };
        // Retain useful metadata even when GUI launch or rollback later fails.
        entry.state.lock().await.info = Some(info.clone());
        self.check_creation_live(entry, result_tx).await?;
        if headless {
            return Ok(info);
        }
        self.launch_viewer(&info).await?;
        tokio::time::timeout(self.programs.attach_timeout, async {
            loop {
                self.check_creation_live(entry, result_tx).await?;
                if self.clients_attached(entry, &info.session_name).await? {
                    return Ok::<(), Error>(());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .map_err(|_| Error::Tmux {
            message: format!("GNOME Terminal attachment timed out for {}", entry.id),
        })??;
        info.attached = true;
        Ok(info)
    }

    /// 启动 GNOME Terminal 作为 attached viewer：仅是 launch 请求（CLI 进程退出即返回），
    /// 是否真的 attach 由调用方轮询 clients 判断；清除 TMUX 环境防止嵌套。
    async fn launch_viewer(&self, info: &ManagedTerminalInfo) -> Result<()> {
        let mut command = Command::new(&self.programs.terminal);
        command
            .args(viewer_arguments(&self.programs.tmux, info)?)
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = command.spawn().map_err(|error| Error::Tmux {
            message: format!("failed to launch GNOME Terminal: {error}"),
        })?;
        let status = tokio::time::timeout(self.programs.launch_timeout, child.wait())
            .await
            .map_err(|_| Error::Tmux {
                message: "GNOME Terminal launch timed out".into(),
            })?
            .map_err(|error| Error::Tmux {
                message: format!("failed to wait for GNOME Terminal launcher: {error}"),
            })?;
        if !status.success() {
            return Err(Error::Tmux {
                message: format!("GNOME Terminal launcher exited with {status}"),
            });
        }
        // A successful CLI exit is only a launch request, not proof of attachment.
        Ok(())
    }

    /// 列出 owned server 上的 tmux client，要求每个 client 都有非空名称与有效 PID。
    async fn clients(&self, entry: &Entry) -> Result<Vec<ClientInfo>> {
        match self
            .execute(entry, &["list-clients", "-F", tmux::CLIENT_FORMAT])
            .await
        {
            Ok(output) => {
                let clients = tmux::parse_clients(output.trim_end_matches('\n'));
                if clients.len() != output.lines().count()
                    || clients.iter().any(|client| {
                        client.name.is_empty() || client.pid.map_or(true, |pid| pid == 0)
                    })
                {
                    return Err(Error::Parse {
                        message: "managed tmux returned invalid client identities".into(),
                    });
                }
                Ok(clients)
            }
            Err(Error::Tmux { message }) if message.contains("no clients") => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    /// 判断是否有已 attach 到指定 session 的 tmux client；无 client 的 server 不算错误。
    async fn clients_attached(&self, entry: &Entry, session_name: &str) -> Result<bool> {
        match self
            .execute(entry, &["list-clients", "-F", tmux::CLIENT_FORMAT])
            .await
        {
            Ok(output) => Ok(tmux::parse_clients(output.trim_end())
                .iter()
                .any(|client| client.attached && client.session_name == session_name)),
            Err(Error::Tmux { message }) if message.contains("no clients") => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// 返回注册表中全部 entry 的 Arc 快照，供遍历刷新、列出或 admin 探测使用。
    async fn snapshot_entries(&self) -> Vec<Arc<Entry>> {
        self.registry
            .lock()
            .await
            .entries
            .values()
            .cloned()
            .collect()
    }

    /// Probe a previously successful entry. Disappeared sessions are reclaimed;
    /// a detached viewer does not end a terminal. Failed cleanup remains owned,
    /// loses its grant immediately, and is retried on create/list/shutdown.
    /// 回收清理失败的 entry（重试 cleanup_entry），并探测 Active entry：session 消失则回收，
    /// viewer 分离只更新 attached 字段。由 create/list/is_active_socket/shutdown 调用。
    async fn refresh_entry(&self, entry: &Arc<Entry>) -> Result<()> {
        let _operation = entry.operation.lock().await;
        let (phase, info) = {
            let state = entry.state.lock().await;
            (state.phase, state.info.clone())
        };
        if phase == Phase::CleanupFailed {
            cleanup_entry(&self.registry, entry, &self.programs).await?;
            return Ok(());
        }
        if phase != Phase::Active || self.stopped.load(Ordering::Acquire) {
            return Ok(());
        }
        let info = info.expect("active entries always have terminal info");
        let sessions = self
            .execute(entry, &["list-sessions", "-F", SESSION_FORMAT])
            .await;
        let ended = match sessions {
            Ok(output) => !tmux::parse_sessions(output.trim())
                .iter()
                .any(|session| session.id == info.session_id),
            Err(error) if tmux::managed_server_absent(&error) => true,
            Err(error) => return Err(error),
        };
        if ended {
            cleanup_entry(&self.registry, entry, &self.programs).await?;
        } else {
            let attached = self.clients_attached(entry, &info.session_name).await?;
            if let Some(info) = &mut entry.state.lock().await.info {
                info.attached = attached;
            }
        }
        Ok(())
    }

    /// 创建/列出前回收已结束或清理失败的 entry，为配额腾出空间；跳过 Starting/Closing
    /// entry（其后台 task 自己负责清理）。
    async fn reclaim_ended(&self) -> Result<()> {
        for entry in self.snapshot_entries().await {
            // Do not wait behind an in-flight create/close just to list or reserve
            // quota. Its independent task is already responsible for cleanup.
            let phase = entry.state.lock().await.phase;
            if matches!(phase, Phase::Active | Phase::CleanupFailed) {
                self.refresh_entry(&entry).await?;
            }
        }
        Ok(())
    }

    /// MCP 工具 list-terminal：先 reclaim_ended，再返回所有经过策略过滤的 Active 元数据。
    pub async fn list(&self) -> Result<Vec<ManagedTerminalInfo>> {
        self.check_running()?;
        self.reclaim_ended().await?;
        self.check_running()?;
        let mut terminals = Vec::new();
        for entry in self.snapshot_entries().await {
            let state = entry.state.lock().await;
            if state.phase == Phase::Active {
                if let Some(info) = &state.info {
                    terminals.push(info.clone());
                }
            }
        }
        Ok(terminals)
    }

    /// Return all cached lifecycle states without reclaiming or granting any
    /// terminal. Busy/unreachable entries stay visible, with unknown liveness.
    /// 通过 server.rs 的 TerminalCleanup 提供 terminal-admin 快照：先返回缓存状态，再以
    /// 有界并发与总预算探测 liveness；探测失败只记录 probe_error，不 cleanup、不改授权。
    pub async fn admin_snapshot(&self) -> Result<Vec<ManagedTerminalSnapshot>> {
        self.check_running()?;
        let deadline = tokio::time::Instant::now() + ADMIN_SNAPSHOT_BUDGET;
        let mut snapshots = Vec::new();
        let mut pending = Vec::new();
        for entry in self.snapshot_entries().await {
            if let Some(mut snapshot) = cached_admin_snapshot(&entry).await {
                snapshot.probe_error = Some("managed terminal probe budget exhausted".into());
                pending.push((snapshots.len(), entry));
                snapshots.push(snapshot);
            }
        }
        let mut pending = pending.into_iter();
        let mut probes = JoinSet::new();
        loop {
            while probes.len() < ADMIN_SNAPSHOT_CONCURRENCY
                && tokio::time::Instant::now() < deadline
            {
                let Some((index, entry)) = pending.next() else {
                    break;
                };
                let programs = self.programs.clone();
                let fallback = snapshots[index].clone();
                probes.spawn(async move {
                    let snapshot = match tokio::time::timeout_at(
                        deadline,
                        probe_admin_snapshot(&entry, &programs),
                    )
                    .await
                    {
                        Ok(Some(snapshot)) => snapshot,
                        Ok(None) => fallback,
                        Err(_) => ManagedTerminalSnapshot {
                            probe_error: Some("managed terminal probe timed out".into()),
                            ..fallback
                        },
                    };
                    (index, snapshot)
                });
            }
            match probes.join_next().await {
                Some(Ok((index, snapshot))) => snapshots[index] = snapshot,
                // Initial cached entries are retained even if a probe task fails.
                Some(Err(error)) => tracing::warn!(%error, "managed terminal admin probe failed"),
                None => break,
            }
        }
        Ok(snapshots)
    }

    /// 按 terminal_id 取 entry 并确认其仍为 Active；resolve_attach/open_window 的公共入口。
    async fn active_entry(&self, terminal_id: &str) -> Result<Arc<Entry>> {
        self.check_running()?;
        let entry = self
            .registry
            .lock()
            .await
            .entries
            .get(terminal_id)
            .cloned()
            .ok_or_else(|| Error::InvalidArgument {
                message: format!("unknown managed terminal ID: {terminal_id}"),
            })?;
        self.active_info(&entry).await?;
        Ok(entry)
    }

    // Phase checks deliberately do not take entry.operation: close must be able
    // to revoke Active while a resolve/reconnect owns that operation lock.
    /// 读取 entry 的 Active 状态与元数据；非 Active 即拒绝。刻意不取 operation 锁，
    /// 让 close 能在 resolve/reconnect 持锁期间撤销授权。
    async fn active_info(&self, entry: &Entry) -> Result<ManagedTerminalInfo> {
        let state = entry.state.lock().await;
        self.check_running()?;
        if state.phase != Phase::Active {
            return Err(Error::InvalidArgument {
                message: format!("managed terminal {} is not active", entry.id),
            });
        }
        state.info.clone().ok_or_else(|| Error::Parse {
            message: format!("active managed terminal {} has no metadata", entry.id),
        })
    }

    /// 仅当 entry 仍为 Active 时更新其缓存元数据（如 session 改名或 attached 状态）。
    async fn update_active_info(&self, entry: &Entry, info: &ManagedTerminalInfo) -> Result<()> {
        let mut state = entry.state.lock().await;
        self.check_running()?;
        if state.phase != Phase::Active {
            return Err(Error::InvalidArgument {
                message: format!("managed terminal {} is not active", entry.id),
            });
        }
        state.info = Some(info.clone());
        Ok(())
    }

    // Caller holds entry.operation. A fresh lookup uses the registered socket
    // and session ID, not the stale session name or any legacy tmux fallback.
    /// 重新探测注册的 session（registered_session，按 session ID 精确匹配），用最新的
    /// session 名称与 attached 状态刷新缓存。要求 caller 已持有 entry.operation。
    async fn verify_active_session(&self, entry: &Entry) -> Result<ManagedTerminalInfo> {
        let mut info = self.active_info(entry).await?;
        let session = registered_session(entry, &self.programs, &info).await?;
        self.active_info(entry).await?;
        let session = session.ok_or_else(|| Error::InvalidArgument {
            message: format!("managed terminal {} session has ended", entry.id),
        })?;
        info.session_name = session.name;
        info.attached = session.attached;
        self.update_active_info(entry, &info).await?;
        Ok(info)
    }

    /// Resolve a fresh, exact descriptor for a local interactive attach. This is
    /// an administrative preflight, not an MCP authorization grant. A subsequent
    /// close may still win the race with the actual no-server-start attach.
    /// 为本地交互式 attach 提供精确、新鲜的描述符。由 TerminalCleanup（AdminBackend）的
    /// ResolveAttach 操作调用；这是管理 preflight，不构成 MCP 授权，close 仍可在
    /// 实际 attach 前赢得竞争。
    pub async fn resolve_attach(&self, terminal_id: &str) -> Result<ManagedTerminalInfo> {
        let entry = self.active_entry(terminal_id).await?;
        let _operation = tokio::time::timeout(ADMIN_OPERATION_LOCK_TIMEOUT, entry.operation.lock())
            .await
            .map_err(|_| Error::Tmux {
                message: format!("managed terminal {terminal_id} is busy"),
            })?;
        self.verify_active_session(&entry).await
    }

    /// Open only another viewer for an existing live terminal. Launch/attach
    /// errors never roll back or kill its original environment.
    /// 为已存在的 live terminal 再开一个 viewer 窗口：验证 session、记录基线 client、
    /// launch_viewer 并确认出现新的匹配 client。由 TerminalCleanup 的 OpenWindow 调用；
    /// 失败绝不回滚或终止原环境，整个操作有 ADMIN_WINDOW_TIMEOUT 上限。
    pub async fn open_window(&self, terminal_id: &str) -> Result<ManagedTerminalInfo> {
        self.check_running()?;
        check_desktop_environment()?;
        tokio::time::timeout(ADMIN_WINDOW_TIMEOUT, async {
            let entry = self.active_entry(terminal_id).await?;
            let _operation =
                tokio::time::timeout(ADMIN_OPERATION_LOCK_TIMEOUT, entry.operation.lock())
                    .await
                    .map_err(|_| Error::Tmux {
                        message: format!("managed terminal {terminal_id} is busy"),
                    })?;
            let info = self.verify_active_session(&entry).await?;
            // Include clients on every session. Switching an old client to this
            // session is not proof that the requested new viewer was attached.
            let baseline: BTreeSet<_> = self
                .clients(&entry)
                .await?
                .into_iter()
                .map(|client| (client.name, client.pid))
                .collect();
            self.active_info(&entry).await?;
            self.launch_viewer(&info).await?;
            self.active_info(&entry).await?;
            tokio::time::timeout(
                self.programs.attach_timeout.min(Duration::from_secs(5)),
                async {
                    loop {
                        let mut verified = self.verify_active_session(&entry).await?;
                        let clients = self.clients(&entry).await?;
                        self.active_info(&entry).await?;
                        if clients.iter().any(|client| {
                            client.attached
                                && client.session_name == verified.session_name
                                && !baseline.contains(&(client.name.clone(), client.pid))
                        }) {
                            verified.attached = true;
                            self.update_active_info(&entry, &verified).await?;
                            return Ok(verified);
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                },
            )
            .await
            .map_err(|_| Error::Tmux {
                message: format!("new GNOME Terminal attachment timed out for {terminal_id}"),
            })?
        })
        .await
        .map_err(|_| Error::Tmux {
            message: format!("managed terminal window request timed out for {terminal_id}"),
        })?
    }

    /// A grant is exact, local, successful, still live, and not closing. No path
    /// prefix, predictable socket hash, caller-provided socket, or pane ID grants
    /// ownership. Normal policy/capability checks remain the server's job.
    /// 授权检查：socket 必须精确等于某个仍 Active 且刚被 refresh_entry 确认存活的 entry
    /// 的 owned socket。server.rs 在静态 socket 策略失败后，对 managed 允许的操作调用它。
    pub async fn is_active_socket(&self, socket: &str) -> bool {
        if self.check_running().is_err() {
            return false;
        }
        let entry = self
            .registry
            .lock()
            .await
            .entries
            .values()
            .find(|entry| entry.socket == socket)
            .cloned();
        let Some(entry) = entry else {
            return false;
        };
        if entry.state.lock().await.phase != Phase::Active {
            return false;
        }
        if self.refresh_entry(&entry).await.is_err() || self.check_running().is_err() {
            return false;
        }
        let active = entry.state.lock().await.phase == Phase::Active;
        active
    }

    /// Resolve an exact registered terminal ID for cleanup preflight, including
    /// starting/closing/cleanup-failed entries. This is ownership bookkeeping,
    /// not a liveness check or an authorization grant.
    /// close-terminal 工具的 preflight：按 terminal_id 精确解析注册的 owned socket，
    /// 包含 Starting/Closing/CleanupFailed entry，供 server.rs 做目标校验后转交 close。
    pub async fn owned_socket(&self, terminal_id: &str) -> Result<String> {
        self.check_running()?;
        let registry = self.registry.lock().await;
        self.check_running()?;
        registry
            .entries
            .get(terminal_id)
            .map(|entry| entry.socket.clone())
            .ok_or_else(|| Error::InvalidArgument {
                message: format!("unknown managed terminal ID: {terminal_id}"),
            })
    }

    /// Includes pending/closing/cleanup-failed sockets, solely for cleanup and
    /// tracker bookkeeping. It must never be used as an authorization grant.
    /// 返回全部已注册 entry（含 pending/closing/cleanup-failed）的 owned socket，
    /// 仅用于 server.rs 的清理与命令 tracker 记账，绝不能当授权依据。
    pub async fn owned_sockets(&self) -> Vec<String> {
        self.registry
            .lock()
            .await
            .entries
            .values()
            .map(|entry| entry.socket.clone())
            .collect()
    }

    /// Revoke the grant before waiting, and continue cleanup if the request is
    /// cancelled. Returns the closed socket so the caller can purge its tracker.
    /// 关闭一个 owned terminal（close_with_completion 的无 hook 版本）；MCP 工具
    /// close-terminal 经 server.rs 的 close_owned 调用。
    pub async fn close(&self, terminal_id: &str) -> Result<String> {
        self.close_with_completion(terminal_id, |_| async {}).await
    }

    /// Cleanup and its completion hook are one registered, independent task.
    /// The hook receives only the exact owned socket, after releasing operation,
    /// on success or cleanup failure; shutdown also waits for the hook to finish.
    /// close 的完整实现：先把 entry 置为 Closing（立即撤销授权），再派生独立 task 在
    /// operation 锁内执行 cleanup_entry，成功或失败后都运行 completion hook（仅传入
    /// 精确 socket，用于 server.rs 清理命令 tracker）；请求被取消不影响 cleanup 与 hook，
    /// shutdown 也会等待两者结束。返回被关闭的 socket。
    pub async fn close_with_completion<F, Fut>(
        &self,
        terminal_id: &str,
        completion: F,
    ) -> Result<String>
    where
        F: FnOnce(String) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.check_running()?;
        let (tx, rx) = oneshot::channel();
        {
            let mut registry = self.registry.lock().await;
            self.check_running()?;
            let entry = registry.entries.get(terminal_id).cloned().ok_or_else(|| {
                Error::InvalidArgument {
                    message: format!("unknown managed terminal ID: {terminal_id}"),
                }
            })?;
            let mut state = entry.state.lock().await;
            state.phase = Phase::Closing;
            drop(state);
            let registry_handle = Arc::clone(&self.registry);
            let programs = self.programs.clone();
            registry.tasks.retain(|task| !task.is_finished());
            // No yield between revocation and registration. From here onward a
            // cancelled request cannot interrupt either cleanup or completion.
            registry.tasks.push(tokio::spawn(async move {
                let result = {
                    let _operation = entry.operation.lock().await;
                    cleanup_entry(&registry_handle, &entry, &programs).await
                };
                if let Err(error) = &result {
                    tracing::warn!(terminal_id = %entry.id, socket = %entry.socket, %error, "managed terminal close failed");
                }
                completion(entry.socket.clone()).await;
                let _ = tx.send(result);
            }));
        }
        rx.await.map_err(|_| Error::Tmux {
            message: "managed terminal cleanup task ended unexpectedly".into(),
        })?
    }

    /// Stop new operations immediately, join independent transactions, and clean
    /// every owned server. Every subprocess wait is bounded. Failed cleanup keeps
    /// the exact socket/directory/metadata registered so another shutdown can retry.
    /// 终局 shutdown（main.rs 在 MCP 退出时经 server.rs 调用）：先置 stopped 拒绝新操作，
    /// 把所有 entry 置为 Closing，并为每个 entry 派生并发 cleanup task；随后 join 全部
    /// 后台 task（含进行中的 bootstrap）与 cleanup 结果，所有等待均有界。失败的 cleanup
    /// 保留 socket/目录/元数据，可再次 shutdown 重试。
    pub async fn shutdown(&self) -> Result<()> {
        let (tasks, cleanup_results) = {
            let mut registry = self.registry.lock().await;
            self.stopped.store(true, Ordering::Release);
            self.shutdown_tx.send_replace(true);
            let entries: Vec<_> = registry.entries.values().cloned().collect();
            let mut cleanup_results = Vec::new();
            for entry in entries {
                {
                    let mut state = entry.state.lock().await;
                    if state.phase != Phase::Closed {
                        state.phase = Phase::Closing;
                    }
                }
                let (tx, rx) = oneshot::channel();
                cleanup_results.push(rx);
                let registry_handle = Arc::clone(&self.registry);
                let programs = self.programs.clone();
                // Cleanup tasks run concurrently and remain independent if the
                // shutdown caller itself is cancelled. Their entry lock joins
                // any bootstrap/probe already in progress before killing.
                registry.tasks.push(tokio::spawn(async move {
                    let _operation = entry.operation.lock().await;
                    let result = cleanup_entry(&registry_handle, &entry, &programs).await;
                    let _ = tx.send(result);
                }));
            }
            (std::mem::take(&mut registry.tasks), cleanup_results)
        };
        let mut errors = Vec::new();
        for task in tasks {
            if let Err(error) = task.await {
                errors.push(format!("managed terminal task failed: {error}"));
            }
        }
        for result in cleanup_results {
            match result.await {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => errors.push(error.to_string()),
                Err(error) => errors.push(format!("managed cleanup task failed: {error}")),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(Error::Tmux {
                message: errors.join("; "),
            })
        }
    }

    /// Test-only executable injection; production always pins system binaries.
    /// 测试专用：注入假的 tmux/GNOME Terminal 可执行文件并缩短超时；生产环境始终使用
    /// 固定的系统路径（见 Programs::default）。
    #[cfg(test)]
    pub(crate) fn with_test_programs(
        config: ManagedTerminalConfig,
        tmux: PathBuf,
        terminal: PathBuf,
    ) -> Self {
        let mut manager = Self::new(config);
        manager.programs.tmux = tmux;
        manager.programs.terminal = terminal;
        manager.programs.launch_timeout = Duration::from_millis(250);
        manager.programs.attach_timeout = Duration::from_millis(250);
        manager
    }
}

/// 从 entry 缓存构造管理快照，不触碰 tmux 进程；Closed phase 无法对外命名，返回 None。
async fn cached_admin_snapshot(entry: &Entry) -> Option<ManagedTerminalSnapshot> {
    let state = entry.state.lock().await;
    Some(ManagedTerminalSnapshot {
        terminal_id: entry.id.clone(),
        phase: state.phase.admin_name()?.into(),
        info: state.info.clone(),
        cleanup_error: state.cleanup_error.clone(),
        probe_error: None,
        live: None,
    })
}

// No cleanup, registry mutation, or grants: admin observations are best-effort.
/// best-effort 单 entry 探测：try_lock 拿不到 operation 就报告 busy；否则用
/// registered_session 判定 liveness 并刷新 session 名称。不改注册表、不 cleanup、不授权。
async fn probe_admin_snapshot(
    entry: &Entry,
    programs: &Programs,
) -> Option<ManagedTerminalSnapshot> {
    let operation = entry.operation.try_lock();
    let mut snapshot = cached_admin_snapshot(entry).await?;
    let Ok(_operation) = operation else {
        snapshot.probe_error = Some("managed terminal operation is busy".into());
        return Some(snapshot);
    };
    let Some(info) = &snapshot.info else {
        snapshot.probe_error =
            Some("managed terminal session metadata is not available yet".into());
        return Some(snapshot);
    };
    let probe = registered_session(entry, programs, info).await;
    // A close may revoke Active while the probe owns operation. Present its
    // latest cached phase/error rather than publishing an obsolete active state.
    snapshot = cached_admin_snapshot(entry).await?;
    match probe {
        Ok(Some(session)) => {
            snapshot.live = Some(true);
            if let Some(info) = &mut snapshot.info {
                info.session_name = session.name;
                info.attached = session.attached;
            }
        }
        Ok(None) => snapshot.live = Some(false),
        Err(error) => snapshot.probe_error = Some(error.to_string()),
    }
    Some(snapshot)
}

/// 在 entry 的 owned socket 上按 session ID 精确查找注册的 session：server 不存在返回
/// None（视为已结束），重复/非法 session 或元数据与注册身份不符均报错。被
/// verify_active_session 与 probe_admin_snapshot 共用。
async fn registered_session(
    entry: &Entry,
    programs: &Programs,
    info: &ManagedTerminalInfo,
) -> Result<Option<Session>> {
    if info.terminal_id != entry.id || info.socket != entry.socket {
        return Err(Error::Parse {
            message: "managed terminal metadata does not match its registered identity".into(),
        });
    }
    validate_session_id(&info.session_id)?;
    let output = match tmux::execute_managed_tmux_with_program(
        &programs.tmux,
        &["list-sessions", "-F", SESSION_FORMAT],
        &entry.socket,
    )
    .await
    {
        Ok(output) => output,
        Err(error) if tmux::managed_server_absent(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    let sessions = tmux::parse_sessions(output.trim_end_matches('\n'));
    if sessions.len() != output.lines().count()
        || sessions
            .iter()
            .any(|session| session.name.is_empty() || session.name.chars().any(char::is_control))
    {
        return Err(Error::Parse {
            message: "managed tmux returned invalid session identities".into(),
        });
    }
    let mut matching = sessions
        .into_iter()
        .filter(|session| session.id == info.session_id);
    let session = matching.next();
    if matching.next().is_some() {
        return Err(Error::Parse {
            message: "managed tmux returned duplicate session identities".into(),
        });
    }
    Ok(session)
}

/// 校验标题：最长 MAX_TITLE_BYTES 字节且不含控制字符；创建终端与 open_window 前调用。
fn validate_title(title: &str) -> Result<()> {
    if title.len() > MAX_TITLE_BYTES || title.chars().any(char::is_control) {
        return Err(Error::InvalidArgument {
            message: format!("title must be at most {MAX_TITLE_BYTES} UTF-8 bytes and contain no control characters"),
        });
    }
    Ok(())
}

/// 检查 GUI viewer 可用的桌面环境：需要 DISPLAY 或 WAYLAND_DISPLAY，以及 DBUS 会话地址。
fn check_desktop_environment() -> Result<()> {
    let present = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if !(present("DISPLAY") || present("WAYLAND_DISPLAY")) || !present("DBUS_SESSION_BUS_ADDRESS") {
        return Err(Error::InvalidArgument {
            message: "desktop terminals require a graphical desktop (DISPLAY or WAYLAND_DISPLAY, and DBUS_SESSION_BUS_ADDRESS)".into(),
        });
    }
    Ok(())
}

/// 校验 tmux session ID 形如 `$N` 的精确标识；名称可被复用，ID 不可，attach 一律用 ID。
fn validate_session_id(session_id: &str) -> Result<()> {
    if !session_id.strip_prefix('$').is_some_and(|digits| {
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
    }) {
        return Err(Error::Parse {
            message: "managed terminal session ID must be an exact tmux $N identity".into(),
        });
    }
    Ok(())
}

/// 构造 GNOME Terminal 的 argv：新窗口、标题/工作目录，然后以 `-N -S <socket> -f /dev/null
/// attach-session -t <session ID>` 附加到精确 session，防止复用默认 socket 或配置。
fn viewer_arguments(
    tmux_program: &Path,
    info: &ManagedTerminalInfo,
) -> Result<Vec<std::ffi::OsString>> {
    validate_session_id(&info.session_id)?;
    Ok(vec![
        "--window".into(),
        format!("--title={}", info.title).into(),
        format!("--working-directory={}", info.cwd).into(),
        "--".into(),
        tmux_program.as_os_str().to_owned(),
        // A close racing the viewer must not resurrect the private server.
        "-N".into(),
        "-S".into(),
        info.socket.clone().into(),
        "-f".into(),
        "/dev/null".into(),
        "attach-session".into(),
        "-t".into(),
        // Names can be renamed and reused between verification and attachment.
        // A session ID is exact and cannot be reassigned within this server.
        info.session_id.clone().into(),
    ])
}

/// 在临时目录中创建 0700、仅本用户可用的私有目录及其中 tmux socket 路径，并解除
/// TempDir 的自动删除：cleanup 失败时目录必须保留下来供重试。返回 (目录, socket 路径)。
fn private_socket_directory() -> Result<(PathBuf, String)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let mut builder = tempfile::Builder::new();
        builder
            .prefix("tmux-mcp-")
            .permissions(std::fs::Permissions::from_mode(0o700));
        // The per-user macOS temp directory can exceed sockaddr_un's pathname limit.
        #[cfg(target_os = "macos")]
        let directory = builder.tempdir_in("/private/tmp");
        #[cfg(not(target_os = "macos"))]
        let directory = builder.tempdir();
        let directory = directory.map_err(|error| Error::Tmux {
            message: format!("cannot create private terminal directory: {error}"),
        })?;
        let metadata =
            std::fs::symlink_metadata(directory.path()).map_err(|error| Error::Tmux {
                message: format!("cannot inspect private terminal directory: {error}"),
            })?;
        if !metadata.is_dir()
            || metadata.mode() & 0o777 != 0o700
            || metadata.uid() != unsafe { libc::geteuid() }
        {
            return Err(Error::Tmux {
                message: "private terminal directory must be owned by this user with mode 0700"
                    .into(),
            });
        }
        let path = directory
            .path()
            .canonicalize()
            .map_err(|error| Error::Tmux {
                message: format!("cannot resolve private terminal directory: {error}"),
            })?;
        let socket = path
            .join("tmux.sock")
            .into_os_string()
            .into_string()
            .map_err(|_| Error::InvalidArgument {
                message: "managed socket path must be valid UTF-8".into(),
            })?;
        tmux::validate_managed_socket(&socket)?;
        // Remove the automatic destructor: a failed server cleanup must not
        // unlink its socket or discard the only retry metadata on manager drop.
        let _ = directory.keep();
        Ok((path, socket))
    }
    #[cfg(not(unix))]
    {
        Err(Error::InvalidArgument {
            message: "managed terminals require a Unix platform".into(),
        })
    }
}

// Caller holds entry.operation. No registry lock is held across process waits.
/// 终止单个 entry 的 owned tmux server 并删除其私有目录：成功则置 Closed 并从注册表移除，
/// 失败则置 CleanupFailed 并保留元数据供重试。要求 caller 已持有 entry.operation；
/// 由 create_transaction 回滚、close_with_completion、shutdown 和 refresh_entry 调用。
async fn cleanup_entry(
    registry: &Mutex<Registry>,
    entry: &Arc<Entry>,
    programs: &Programs,
) -> Result<String> {
    {
        let mut state = entry.state.lock().await;
        if state.phase == Phase::Closed {
            return Ok(entry.socket.clone());
        }
        state.phase = Phase::Closing;
    }
    let result = async {
        tmux::kill_server_with_program(&programs.tmux, &entry.socket).await?;
        match tokio::fs::remove_dir_all(&entry.directory).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(Error::Tmux {
                message: format!("cannot remove private terminal directory: {error}"),
            }),
        }
    }
    .await;
    match result {
        Ok(()) => {
            entry.state.lock().await.phase = Phase::Closed;
            registry.lock().await.entries.remove(&entry.id);
            Ok(entry.socket.clone())
        }
        Err(error) => {
            let message = format!(
                "cleanup failed for terminal {} (socket {}, directory {}): {error}",
                entry.id,
                entry.socket,
                entry.directory.display()
            );
            let mut state = entry.state.lock().await;
            state.phase = Phase::CleanupFailed;
            state.cleanup_error = Some(message.clone());
            Err(Error::Tmux { message })
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::test_support::TmuxStub;
    use std::fs;
    use std::future::Future;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    // Fake executables only: no GUI, tmux server, SSH process, or terminal shell
    // is ever started by these tests. State lives beside each fake owned socket.
    const FAKE_TMUX: &str = r#"#!/bin/sh
root=${0%/*}
printf '%s\000' "$@" >> "$root/tmux-argv"
[ "$1" = '-S' ] || exit 90
socket=$2
shift 2
[ "$1" = '-f' ] && [ "$2" = '/dev/null' ] || exit 91
shift 2
dir=${socket%/*}
cmd=$1
shift
case "$cmd" in
  new-session)
    while [ "$#" -gt 0 ]; do
      case "$1" in
        -s) name=$2; shift 2 ;;
        -c) cwd=$2; shift 2 ;;
        *) shift ;;
      esac
    done
    printf '%s' "$name" > "$dir/session"
    printf '%s' "$cwd" > "$dir/cwd"
    : > "$socket"
    while [ -f "$root/block-create" ]; do /bin/sleep 0.01; done
    if [ -f "$root/bad-create-output" ]; then
      printf 'bad-output'
    else
      printf '$0\t%s\t0\t1\n' "$name"
    fi
    ;;
  kill-server)
    printf '%s\n' "$socket" >> "$root/kill-attempts"
    while [ -f "$root/block-kill" ]; do /bin/sleep 0.01; done
    if [ -f "$root/fail-kill" ]; then
      printf 'deliberate kill failure' >&2
      exit 1
    fi
    /bin/rm -f "$socket"
    ;;
  list-sessions)
    : > "$dir/probe-started"
    while [ -f "$dir/block-sessions" ]; do /bin/sleep 0.01; done
    if [ -f "$dir/fail-sessions" ]; then
      printf 'deliberate probe failure' >&2
      exit 1
    fi
    if [ -f "$dir/bad-sessions" ]; then
      printf 'malformed session metadata\n'
      exit 0
    fi
    if [ ! -f "$socket" ]; then
      printf 'no server running on %s' "$socket" >&2
      exit 1
    fi
    IFS= read -r name < "$dir/session" || :
    id='$0'
    [ ! -f "$dir/replaced-session" ] || id='$1'
    attached=0
    [ ! -f "$dir/attached" ] || attached=1
    # Include a non-exact match first to exercise the shared fallback correctly.
    printf '$9\t%s-extra\t0\t1\n%s\t%s\t%s\t1\n' "$name" "$id" "$name" "$attached"
    if [ -f "$dir/reused-session" ]; then
      IFS= read -r reused < "$dir/reused-session" || :
      printf '$1\t%s\t0\t1\n' "$reused"
    fi
    ;;
  list-windows) printf '@0\tfirst\t1\n' ;;
  list-panes) printf '%%0\tbash\t1\n' ;;
  display-message)
    IFS= read -r cwd < "$dir/cwd" || :
    printf '%%0\t@0\t$0\t1\tbash\t%s\tbash\t80\t24\t123\t0' "$cwd"
    ;;
  list-clients)
    if [ ! -f "$dir/attached" ]; then
      printf 'no clients' >&2
      exit 1
    fi
    count=1
    [ ! -f "$dir/viewers" ] || IFS= read -r count < "$dir/viewers" || :
    if [ "$count" -gt 1 ]; then
      : > "$dir/client-probe-started"
      while [ -f "$dir/block-new-clients" ]; do /bin/sleep 0.01; done
    fi
    IFS= read -r name < "$dir/session" || :
    i=1
    while [ "$i" -le "$count" ]; do
      client=$i
      [ ! -f "$dir/same-client-name" ] || client=1
      session=$name
      if [ "$i" -gt 1 ] && [ -f "$dir/new-client-other-session" ]; then
        session="$name-extra"
      fi
      if [ "$i" -gt 1 ] && [ -f "$dir/wrong-session-attach" ]; then
        IFS= read -r session < "$dir/reused-session" || :
      fi
      pid=$((122 + i))
      [ ! -f "$dir/bad-client-pid" ] || pid=unknown
      printf '/dev/pts/fake%s\tviewer%s\t%s\t%s\t1\n' "$i" "$client" "$session" "$pid"
      i=$((i + 1))
    done
    ;;
  *) printf 'unexpected fake tmux command' >&2; exit 92 ;;
esac
"#;

    const FAKE_TERMINAL: &str = r#"#!/bin/sh
root=${0%/*}
printf '%s\000' "$@" >> "$root/launcher-argv"
printf '%s\n%s\n%s\n' "${TMUX-unset}" "${TMUX_PANE-unset}" "${DISPLAY-unset}" > "$root/launcher-env"
# These must never reach MCP stdout/stderr.
printf 'fake launcher stdout'
printf 'fake launcher stderr' >&2
[ ! -f "$root/fail-launch" ] || exit 1
[ ! -f "$root/hold-launch" ] || exec /bin/sleep 2
[ ! -f "$root/no-attach" ] || exit 0
while [ "$#" -gt 0 ]; do
  case "$1" in
    -S) socket=$2; shift 2 ;;
    -t) target=$2; shift 2 ;;
    *) shift ;;
  esac
done
[ -n "$socket" ] || exit 93
dir=${socket%/*}
if [ -f "$dir/rename-reuse-on-launch" ]; then
  IFS= read -r previous < "$dir/session" || :
  printf '%s' "$previous" > "$dir/reused-session"
  printf '%s' 'renamed-during-launch' > "$dir/session"
  # Simulate a different session reusing the verified session's former name.
  # A name-targeted launcher would attach there, not to the registered $0.
  [ "$target" = '$0' ] || : > "$dir/wrong-session-attach"
fi
count=0
[ ! -f "$dir/viewers" ] || IFS= read -r count < "$dir/viewers" || :
printf '%s\n' "$((count + 1))" > "$dir/viewers"
: > "$dir/attached"
exit 0
"#;

    /// 测试夹具：fake tmux/GNOME Terminal 脚本、环境 stub 与标记文件，状态都存于同一临时目录。
    struct Fixture {
        env: TmuxStub,
        directory: TempDir,
        tmux: PathBuf,
        terminal: PathBuf,
    }

    impl Fixture {
        /// 创建测试夹具：写入假的 tmux/GNOME Terminal 脚本，并设置 stub 桌面环境变量。
        fn new() -> Self {
            let mut env = TmuxStub::new();
            env.remove_var("TMUX_MCP_SSH");
            env.set_var("DISPLAY", ":stub");
            env.set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/fake-bus");
            let directory = tempfile::tempdir().unwrap();
            let tmux = directory.path().join("fake-tmux");
            let terminal = directory.path().join("fake-terminal");
            for (path, script) in [(&tmux, FAKE_TMUX), (&terminal, FAKE_TERMINAL)] {
                fs::write(path, script).unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
            }
            Self {
                env,
                directory,
                tmux,
                terminal,
            }
        }

        /// 构造启用 managed terminal 且注入假可执行文件的 manager。
        fn manager(&self, max_active: usize) -> Arc<ManagedTerminalManager> {
            Arc::new(ManagedTerminalManager::with_test_programs(
                ManagedTerminalConfig {
                    enabled: true,
                    max_active,
                },
                self.tmux.clone(),
                self.terminal.clone(),
            ))
        }

        /// 绕过 create 流程直接向注册表注入指定 phase 的 entry，并伪造其 owned socket
        /// 目录内的 session/cwd/attached 状态文件。
        async fn register(&self, manager: &ManagedTerminalManager, phase: Phase) -> Arc<Entry> {
            let id = Uuid::new_v4().to_string();
            let (directory, socket) = private_socket_directory().unwrap();
            let name = format!("agent-{id}");
            fs::write(&socket, "").unwrap();
            fs::write(directory.join("session"), &name).unwrap();
            fs::write(directory.join("cwd"), "/tmp").unwrap();
            fs::write(directory.join("attached"), "").unwrap();
            fs::write(directory.join("viewers"), "1\n").unwrap();
            let info = (phase != Phase::Starting).then(|| ManagedTerminalInfo {
                terminal_id: id.clone(),
                socket: socket.clone(),
                session_id: "$0".into(),
                session_name: name,
                window_id: "@0".into(),
                pane_id: "%0".into(),
                cwd: "/tmp".into(),
                title: "Fake terminal".into(),
                attached: true,
            });
            let entry = Arc::new(Entry {
                id: id.clone(),
                socket,
                directory,
                bash_rc: None,
                operation: Mutex::new(()),
                state: Mutex::new(EntryState {
                    phase,
                    info,
                    cleanup_error: (phase == Phase::CleanupFailed)
                        .then(|| "retained fake cleanup error".into()),
                }),
            });
            manager
                .registry
                .lock()
                .await
                .entries
                .insert(id, Arc::clone(&entry));
            entry
        }

        /// 返回夹具目录内指定标记文件的路径（同步点与断言都靠标记文件驱动）。
        fn marker(&self, name: &str) -> PathBuf {
            self.directory.path().join(name)
        }

        /// 写入标记文件，让 fake tmux/GNOME Terminal 脚本进入对应故障或阻塞分支。
        fn enable_marker(&self, name: &str) {
            fs::write(self.marker(name), "").unwrap();
        }

        /// 读取 fake 脚本记录的全部 argv（NUL 分隔），供断言检查 tmux/viewer 调用参数。
        fn argv(&self, name: &str) -> Vec<String> {
            fs::read(self.marker(name))
                .unwrap()
                .split(|byte| *byte == 0)
                .filter(|arg| !arg.is_empty())
                .map(|arg| String::from_utf8(arg.to_vec()).unwrap())
                .collect()
        }
    }

    /// 轮询等待标记文件出现，证明 fake 脚本已推进到该同步点。
    async fn wait_for_path(path: &Path) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while !path.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("fake operation reached its synchronization marker");
    }

    /// 轮询等待 entry 达到指定 lifecycle phase。
    async fn wait_for_phase(entry: &Entry, phase: Phase) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while entry.state.lock().await.phase != phase {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("entry reached the expected lifecycle phase");
    }

    /// 轮询等待 manager 注册出第一个 owned socket 且 socket 文件已存在。
    async fn wait_for_owned(manager: &ManagedTerminalManager) -> String {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(socket) = manager.owned_sockets().await.into_iter().next() {
                    if Path::new(&socket).exists() {
                        return socket;
                    }
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("fake server was reserved and started")
    }

    /// 轮询等待注册表清空，证明后台事务已完成回滚清理。
    async fn wait_for_empty(manager: &ManagedTerminalManager) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while !manager.owned_sockets().await.is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("independent transaction cleaned its fake server");
    }

    /// 验证每个终端获得独立私有 server/目录，Bash 启动参数干净、viewer argv 正确、
    /// 环境变量不泄漏，且 close/shutdown 只影响对应 socket。
    #[tokio::test]
    async fn test_unique_private_servers_clean_bash_and_separate_viewer_argv() {
        let mut fixture = Fixture::new();
        fixture.env.set_var("TMUX", "must-not-inherit");
        fixture.env.set_var("TMUX_PANE", "%old");
        fixture.env.set_var("TMUX_MCP_SOCKET", "/old/shared/socket");
        let manager = fixture.manager(8);
        let cwd = fixture.marker("working directory with spaces");
        fs::create_dir(&cwd).unwrap();
        let cwd = cwd.to_str().unwrap().to_owned();
        let title = "A title ';$(false) --wait".to_owned();
        let (a, b) = tokio::join!(
            manager.create(Some(cwd.clone()), Some(title.clone())),
            manager.create(Some(cwd.clone()), Some(title.clone())),
        );
        let a = a.unwrap();
        let b = b.unwrap();
        assert_ne!(a.terminal_id, b.terminal_id);
        assert_ne!(a.socket, b.socket);
        assert_ne!(a.session_name, b.session_name);
        assert_eq!(a.session_id, "$0");
        assert_eq!(a.window_id, "@0");
        assert_eq!(a.pane_id, "%0");
        assert_eq!(a.pane_id, b.pane_id);
        assert_eq!(a.cwd, cwd);
        for info in [&a, &b] {
            let dir = Path::new(&info.socket).parent().unwrap();
            assert_eq!(
                fs::metadata(dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert!(info.attached);
            assert!(manager.is_active_socket(&info.socket).await);
        }
        assert!(!manager.is_active_socket("/old/shared/socket").await);
        assert!(
            !manager
                .is_active_socket(&format!("{}-extra", a.socket))
                .await
        );
        let argv = fixture.argv("launcher-argv");
        for chunk in argv.chunks_exact(13) {
            assert_eq!(chunk[0], "--window");
            assert_eq!(chunk[1], format!("--title={title}"));
            assert_eq!(chunk[2], format!("--working-directory={cwd}"));
            assert_eq!(chunk[3], "--");
            assert_eq!(chunk[4], fixture.tmux.to_str().unwrap());
            assert_eq!(&chunk[5..7], ["-N", "-S"]);
            assert!(chunk[7] == a.socket || chunk[7] == b.socket);
            assert_eq!(&chunk[8..12], ["-f", "/dev/null", "attach-session", "-t"]);
            assert_eq!(chunk[12], "$0");
        }
        assert_eq!(argv.len(), 26);
        assert!(!argv
            .iter()
            .any(|arg| arg == "--wait" || arg == "sh" || arg == "-c"));
        assert_eq!(
            fs::read_to_string(fixture.marker("launcher-env")).unwrap(),
            "unset\nunset\n:stub\n"
        );
        let tmux_argv = fixture.argv("tmux-argv");
        assert!(tmux_argv
            .windows(3)
            .any(|args| args == ["/bin/bash", "--noprofile", "--norc"]));
        assert!(tmux_argv
            .windows(2)
            .any(|args| args == ["-c", cwd.as_str()]));
        assert!(tmux_argv.windows(2).any(|args| args == ["-f", "/dev/null"]));
        assert!(!tmux_argv.iter().any(|arg| arg == "new-window"));
        fs::remove_file(Path::new(&a.socket).parent().unwrap().join("attached")).unwrap();
        assert!(
            !manager
                .list()
                .await
                .unwrap()
                .iter()
                .find(|info| info.terminal_id == a.terminal_id)
                .unwrap()
                .attached
        );
        assert!(manager.is_active_socket(&a.socket).await);
        assert_eq!(manager.close(&a.terminal_id).await.unwrap(), a.socket);
        assert!(manager.is_active_socket(&b.socket).await);
        assert!(!manager.is_active_socket(&a.socket).await);
        manager.shutdown().await.unwrap();
        for info in [&a, &b] {
            assert!(!Path::new(&info.socket).parent().unwrap().exists());
        }
        assert!(manager.owned_sockets().await.is_empty());
    }

    /// 验证 Starting 与 Active entry 都计入配额、被拒绝的创建释放配额，且 socket 消失的
    /// entry 在下次创建时被回收。
    #[tokio::test]
    async fn test_starting_quota_and_ended_entries_are_reclaimed() {
        let fixture = Fixture::new();
        fixture.enable_marker("block-create");
        let manager = fixture.manager(1);
        let creator = Arc::clone(&manager);
        let create = tokio::spawn(async move { creator.create(None, None).await });
        let socket = wait_for_owned(&manager).await;
        assert!(!manager.is_active_socket(&socket).await);
        let error = manager.create(None, None).await.unwrap_err();
        assert!(error.to_string().contains("quota"));
        fs::remove_file(fixture.marker("block-create")).unwrap();
        let first = create.await.unwrap().unwrap();
        assert!(manager
            .create(None, None)
            .await
            .unwrap_err()
            .to_string()
            .contains("quota"));
        fs::remove_file(&socket).unwrap();
        let second = manager.create(None, None).await.unwrap();
        assert_ne!(first.socket, second.socket);
        assert!(!Path::new(&first.socket).parent().unwrap().exists());
        assert_eq!(manager.list().await.unwrap().len(), 1);
        assert_eq!(
            second.cwd,
            std::env::current_dir().unwrap().to_str().unwrap()
        );
        manager.shutdown().await.unwrap();
    }

    /// 验证桌面环境缺失、非法 cwd/title、SSH 模式、功能禁用等校验全部在启动任何
    /// tmux/viewer 进程之前失败。
    #[tokio::test]
    async fn test_validation_disabled_desktop_ssh_cwd_and_title_never_spawn() {
        let mut fixture = Fixture::new();
        let manager = fixture.manager(8);
        fixture.env.remove_var("DISPLAY");
        fixture.env.remove_var("WAYLAND_DISPLAY");
        assert!(manager
            .create(None, None)
            .await
            .unwrap_err()
            .to_string()
            .contains("desktop"));
        fixture.env.set_var("DISPLAY", ":stub");
        fixture.env.remove_var("DBUS_SESSION_BUS_ADDRESS");
        assert!(manager.create(None, None).await.is_err());
        fixture.env.set_var("DBUS_SESSION_BUS_ADDRESS", "fake");
        for cwd in [
            "relative".to_owned(),
            fixture.marker("missing").to_str().unwrap().to_owned(),
        ] {
            assert!(manager.create(Some(cwd), None).await.is_err());
        }
        fs::write(fixture.marker("file-not-directory"), "").unwrap();
        assert!(manager
            .create(
                Some(
                    fixture
                        .marker("file-not-directory")
                        .to_str()
                        .unwrap()
                        .to_owned()
                ),
                None
            )
            .await
            .is_err());
        for title in [
            "bad\n".into(),
            "bad\0".into(),
            "bad\x7f".into(),
            "x".repeat(MAX_TITLE_BYTES + 1),
        ] {
            assert!(manager.create(None, Some(title)).await.is_err());
        }
        fixture.env.set_var("TMUX_MCP_SSH", "user@remote");
        assert!(manager
            .create(None, None)
            .await
            .unwrap_err()
            .to_string()
            .contains("local-only"));
        assert!(manager.list().await.is_err());
        assert!(!manager.is_active_socket("/some/socket").await);
        fixture.env.remove_var("TMUX_MCP_SSH");
        let disabled = Arc::new(ManagedTerminalManager::new(ManagedTerminalConfig {
            enabled: false,
            max_active: 8,
        }));
        assert!(!disabled.enabled());
        assert!(disabled.create(None, None).await.is_err());
        assert!(fixture.manager(0).create(None, None).await.is_err());
        assert!(!fixture.marker("tmux-argv").exists());
        assert!(!fixture.marker("launcher-argv").exists());
        manager.shutdown().await.unwrap();
    }

    /// 验证 launch 失败、attach 超时、launch 超时三种情况都触发回滚：kill 各自的
    /// owned server 并删除目录，注册表回到空。
    #[tokio::test]
    async fn test_launch_failure_attachment_timeout_and_launch_timeout_roll_back() {
        let fixture = Fixture::new();
        let manager = fixture.manager(8);
        for (marker, message) in [
            ("fail-launch", "launcher exited"),
            ("no-attach", "attachment timed out"),
            ("hold-launch", "launch timed out"),
        ] {
            fixture.enable_marker(marker);
            let error = manager.create(None, None).await.unwrap_err();
            assert!(error.to_string().contains(message), "{error}");
            assert!(manager.owned_sockets().await.is_empty());
            fs::remove_file(fixture.marker(marker)).unwrap();
        }
        let killed = fs::read_to_string(fixture.marker("kill-attempts")).unwrap();
        assert_eq!(killed.lines().count(), 3);
        for socket in killed.lines() {
            assert!(!Path::new(socket).parent().unwrap().exists());
        }
        manager.shutdown().await.unwrap();
    }

    /// 验证取消 create 请求不会 abort 已在运行的 bootstrap task，事务完成后自行回滚。
    #[tokio::test]
    async fn test_cancelling_creation_does_not_abort_bootstrap_and_rolls_back() {
        let fixture = Fixture::new();
        fixture.enable_marker("block-create");
        let manager = fixture.manager(8);
        let creator = Arc::clone(&manager);
        let create = tokio::spawn(async move { creator.create(None, None).await });
        let socket = wait_for_owned(&manager).await;
        create.abort();
        assert!(create.await.unwrap_err().is_cancelled());
        assert_eq!(manager.owned_sockets().await, [socket.clone()]);
        assert!(!manager.is_active_socket(&socket).await);
        fs::remove_file(fixture.marker("block-create")).unwrap();
        wait_for_empty(&manager).await;
        assert!(!Path::new(&socket).parent().unwrap().exists());
        manager.shutdown().await.unwrap();
    }

    // Drive only the request's setup, then deliberately do not poll its result.
    // The background transaction can finish and send, but cannot get a receipt.
    /// 测试辅助：推进 create 请求到 bootstrap 完成、结果已发送但 caller 尚未收到 receipt
    /// 的窗口，返回仍会被取消的请求 future。
    async fn create_without_receiving(
        manager: &Arc<ManagedTerminalManager>,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<ManagedTerminalInfo>> + '_>> {
        let mut request = Box::pin(manager.create(None, None));
        tokio::time::timeout(Duration::from_secs(2), async {
            while manager.owned_sockets().await.is_empty() {
                let polled =
                    std::future::poll_fn(|cx| std::task::Poll::Ready(request.as_mut().poll(cx)))
                        .await;
                assert!(polled.is_pending(), "request must be awaiting bootstrap");
                tokio::task::yield_now().await;
            }
            let entry = manager.snapshot_entries().await.remove(0);
            while entry.state.lock().await.phase != Phase::Active {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("creation published its result without a delivery receipt");
        request
    }

    /// 验证请求在结果发送与 receipt 确认之间被 drop 时，后台事务会回滚整个环境。
    #[tokio::test]
    async fn test_cancellation_after_result_send_before_receipt_rolls_back() {
        let fixture = Fixture::new();
        let manager = fixture.manager(8);
        let request = create_without_receiving(&manager).await;
        let socket = manager.owned_sockets().await.remove(0);
        drop(request);
        wait_for_empty(&manager).await;
        assert!(!Path::new(&socket).parent().unwrap().exists());
        manager.shutdown().await.unwrap();
    }

    /// 验证 shutdown 不会阻塞等待一个从未被 poll 的 create 响应，且仍清理其 owned server。
    #[tokio::test]
    async fn test_shutdown_does_not_wait_for_an_unpolled_creation_response() {
        let fixture = Fixture::new();
        let manager = fixture.manager(8);
        let request = create_without_receiving(&manager).await;
        let socket = manager.owned_sockets().await.remove(0);
        tokio::time::timeout(Duration::from_secs(2), manager.shutdown())
            .await
            .unwrap()
            .unwrap();
        assert!(request.await.is_err());
        assert!(!Path::new(&socket).parent().unwrap().exists());
    }

    /// 验证 kill-server 失败的 entry 保留元数据并转为 CleanupFailed：授权立即失效，
    /// 后续 create/list/shutdown 会触发重试，移除故障后 shutdown 清理成功。
    #[tokio::test]
    async fn test_failed_cleanup_retains_metadata_revokes_grant_and_retries() {
        let fixture = Fixture::new();
        let manager = fixture.manager(8);
        assert!(manager.owned_socket("not-an-owned-id").await.is_err());
        let info = manager.create(None, None).await.unwrap();
        assert_eq!(
            manager.owned_socket(&info.terminal_id).await.unwrap(),
            info.socket
        );
        fixture.enable_marker("fail-kill");
        let error = manager
            .close(&info.terminal_id)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(&info.terminal_id) && error.contains(&info.socket));
        assert_eq!(manager.owned_sockets().await, [info.socket.clone()]);
        assert_eq!(
            manager.owned_socket(&info.terminal_id).await.unwrap(),
            info.socket
        );
        assert!(!manager.is_active_socket(&info.socket).await);
        assert!(Path::new(&info.socket).parent().unwrap().exists());
        {
            let entries = manager.snapshot_entries().await;
            let state = entries[0].state.lock().await;
            assert_eq!(state.phase, Phase::CleanupFailed);
            assert_eq!(state.info.as_ref().unwrap().terminal_id, info.terminal_id);
            assert!(state
                .cleanup_error
                .as_ref()
                .unwrap()
                .contains("deliberate kill failure"));
        }
        assert!(manager.list().await.is_err());
        assert!(manager.shutdown().await.is_err());
        assert!(manager.create(None, None).await.is_err());
        fs::remove_file(fixture.marker("fail-kill")).unwrap();
        manager.shutdown().await.unwrap();
        assert!(manager.owned_sockets().await.is_empty());
        assert!(!Path::new(&info.socket).parent().unwrap().exists());
    }

    /// 验证取消 close 请求不会中断其独立注册的 cleanup task；授权先被撤销，清理照常完成。
    #[tokio::test]
    async fn test_close_cancellation_keeps_independent_cleanup_running() {
        let fixture = Fixture::new();
        let manager = fixture.manager(8);
        let info = manager.create(None, None).await.unwrap();
        assert!(manager.close("not-an-owned-id").await.is_err());
        fixture.enable_marker("block-kill");
        let closer = Arc::clone(&manager);
        let id = info.terminal_id.clone();
        let close = tokio::spawn(async move { closer.close(&id).await });
        tokio::time::timeout(Duration::from_secs(2), async {
            while !fixture.marker("kill-attempts").exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert!(!manager.is_active_socket(&info.socket).await);
        close.abort();
        assert!(close.await.unwrap_err().is_cancelled());
        fs::remove_file(fixture.marker("block-kill")).unwrap();
        wait_for_empty(&manager).await;
        manager.shutdown().await.unwrap();
    }

    /// 验证 shutdown 会 join 进行中的创建事务（等待其回滚完成），期间拒绝新 create/list，
    /// 并在 join 之前撤销所有授权。
    #[tokio::test]
    async fn test_shutdown_joins_starting_creation_and_rejects_new_operations() {
        let fixture = Fixture::new();
        fixture.enable_marker("block-create");
        let manager = fixture.manager(8);
        let creator = Arc::clone(&manager);
        let create = tokio::spawn(async move { creator.create(None, None).await });
        let socket = wait_for_owned(&manager).await;
        let cleaner = Arc::clone(&manager);
        let shutdown = tokio::spawn(async move { cleaner.shutdown().await });
        tokio::time::timeout(Duration::from_secs(2), async {
            while !manager.stopped.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(!manager.is_active_socket(&socket).await);
        assert!(manager.create(None, None).await.is_err());
        assert!(manager.list().await.is_err());
        assert!(!shutdown.is_finished());
        fs::remove_file(fixture.marker("block-create")).unwrap();
        assert!(create.await.unwrap().is_err());
        tokio::time::timeout(Duration::from_secs(2), shutdown)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!Path::new(&socket).parent().unwrap().exists());
        assert!(manager.owned_sockets().await.is_empty());
        manager.shutdown().await.unwrap();
    }

    /// 验证 new-session `-P` 输出损坏时，按精确 session 名回退 list-sessions 解析仍可成功。
    #[tokio::test]
    async fn test_shared_exact_name_fallback_for_managed_creation() {
        let fixture = Fixture::new();
        fixture.enable_marker("bad-create-output");
        let manager = fixture.manager(8);
        let info = manager.create(None, None).await.unwrap();
        assert_eq!(info.session_id, "$0");
        assert_eq!(manager.list().await.unwrap().len(), 1);
        manager.shutdown().await.unwrap();
    }

    /// 验证 admin_snapshot 覆盖全部 phase（含被 operation 锁阻塞的 busy 探测），逐 entry
    /// 报告 probe 失败而不互相影响，且不触发任何 cleanup。
    #[tokio::test]
    async fn test_admin_snapshot_keeps_all_phases_and_individual_probe_failures() {
        let fixture = Fixture::new();
        let manager = fixture.manager(8);
        let active = fixture.register(&manager, Phase::Active).await;
        let failed = fixture.register(&manager, Phase::Active).await;
        let ended = fixture.register(&manager, Phase::Active).await;
        let starting = fixture.register(&manager, Phase::Starting).await;
        let closing = fixture.register(&manager, Phase::Closing).await;
        let cleanup = fixture.register(&manager, Phase::CleanupFailed).await;
        fs::write(failed.directory.join("fail-sessions"), "").unwrap();
        fs::remove_file(&ended.socket).unwrap();
        let starting_lock = starting.operation.lock().await;
        let closing_lock = closing.operation.lock().await;
        let snapshots = tokio::time::timeout(Duration::from_secs(1), manager.admin_snapshot())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(snapshots.len(), 6);
        let by_id: BTreeMap<_, _> = snapshots
            .into_iter()
            .map(|snapshot| (snapshot.terminal_id.clone(), snapshot))
            .collect();
        let live = &by_id[&active.id];
        assert_eq!(live.phase, "active");
        assert_eq!(live.live, Some(true));
        assert!(live.info.as_ref().unwrap().attached);
        assert!(live.probe_error.is_none());
        let bad = &by_id[&failed.id];
        assert_eq!(bad.live, None);
        assert!(bad
            .probe_error
            .as_ref()
            .unwrap()
            .contains("deliberate probe failure"));
        assert_eq!(by_id[&ended.id].live, Some(false));
        for (entry, phase) in [(&starting, "starting"), (&closing, "closing")] {
            let snapshot = &by_id[&entry.id];
            assert_eq!(snapshot.phase, phase);
            assert_eq!(snapshot.live, None);
            assert!(snapshot.probe_error.as_ref().unwrap().contains("busy"));
            assert!(!manager.is_active_socket(&entry.socket).await);
        }
        assert!(by_id[&starting.id].info.is_none());
        let snapshot = &by_id[&cleanup.id];
        assert_eq!(snapshot.phase, "cleanupFailed");
        assert_eq!(
            snapshot.cleanup_error.as_deref(),
            Some("retained fake cleanup error")
        );
        assert_eq!(snapshot.live, Some(true));
        assert!(!manager.is_active_socket(&cleanup.socket).await);
        let mut json = serde_json::to_value(snapshot).unwrap();
        assert_eq!(json["phase"], "cleanupFailed");
        let decoded: ManagedTerminalSnapshot = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(decoded.info.unwrap().socket, cleanup.socket);
        json["notInTheContract"] = true.into();
        assert!(serde_json::from_value::<ManagedTerminalSnapshot>(json).is_err());
        assert!(!fixture.marker("kill-attempts").exists());
        assert_eq!(manager.owned_sockets().await.len(), 6);
        drop(starting_lock);
        drop(closing_lock);
        manager.shutdown().await.unwrap();
    }

    /// 验证 admin_snapshot 的探测并发上限（4）与整轮时间预算，超预算的 entry 保留
    /// 缓存快照并标注 probe_error。
    #[tokio::test]
    async fn test_admin_snapshot_bounds_probe_concurrency_and_whole_pass_budget() {
        let fixture = Fixture::new();
        let manager = fixture.manager(8);
        let mut entries = Vec::new();
        for _ in 0..6 {
            let entry = fixture.register(&manager, Phase::Active).await;
            fs::write(entry.directory.join("block-sessions"), "").unwrap();
            entries.push(entry);
        }
        let observer = Arc::clone(&manager);
        let started = tokio::time::Instant::now();
        let snapshot = tokio::spawn(async move { observer.admin_snapshot().await });
        tokio::time::timeout(Duration::from_secs(2), async {
            while entries
                .iter()
                .filter(|entry| entry.directory.join("probe-started").exists())
                .count()
                < 4
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(
            entries
                .iter()
                .filter(|entry| entry.directory.join("probe-started").exists())
                .count(),
            4
        );
        let snapshots = tokio::time::timeout(Duration::from_secs(4), snapshot)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(4));
        assert_eq!(snapshots.len(), 6);
        assert!(snapshots
            .iter()
            .all(|snapshot| snapshot.live.is_none() && snapshot.probe_error.is_some()));
        assert!(!fixture.marker("kill-attempts").exists());
        for entry in entries {
            fs::remove_file(entry.directory.join("block-sessions")).unwrap();
        }
        manager.shutdown().await.unwrap();
    }

    /// 验证 resolve_attach 只在注册的 owned socket 上探测、返回最新的 session 名称，
    /// 拒绝前缀 ID 与已结束/非法 session，且被 operation 锁阻塞时报告 busy。
    #[tokio::test]
    async fn test_resolve_attach_uses_exact_socket_id_and_fresh_name() {
        let mut fixture = Fixture::new();
        fixture
            .env
            .set_var("TMUX_MCP_SOCKET", "/unrelated/default.sock");
        let manager = fixture.manager(8);
        let entry = fixture.register(&manager, Phase::Active).await;
        fs::write(entry.directory.join("session"), "renamed terminal").unwrap();
        let info = manager.resolve_attach(&entry.id).await.unwrap();
        assert_eq!(info.terminal_id, entry.id);
        assert_eq!(info.socket, entry.socket);
        assert_eq!(info.session_id, "$0");
        assert_eq!(info.session_name, "renamed terminal");
        assert!(info.attached);
        assert_eq!(
            entry.state.lock().await.info.as_ref().unwrap().session_name,
            "renamed terminal"
        );
        assert_eq!(
            &fixture.argv("tmux-argv")[..5],
            ["-S", &entry.socket, "-f", "/dev/null", "list-sessions"]
        );
        assert!(manager.resolve_attach(&entry.id[..8]).await.is_err());
        fs::write(entry.directory.join("replaced-session"), "").unwrap();
        assert!(manager
            .resolve_attach(&entry.id)
            .await
            .unwrap_err()
            .to_string()
            .contains("ended"));
        fs::remove_file(entry.directory.join("replaced-session")).unwrap();
        fs::write(entry.directory.join("bad-sessions"), "").unwrap();
        assert!(manager
            .resolve_attach(&entry.id)
            .await
            .unwrap_err()
            .to_string()
            .contains("invalid session"));
        fs::remove_file(entry.directory.join("bad-sessions")).unwrap();
        let operation = entry.operation.lock().await;
        assert!(tokio::time::timeout(
            Duration::from_millis(1400),
            manager.resolve_attach(&entry.id)
        )
        .await
        .unwrap()
        .unwrap_err()
        .to_string()
        .contains("busy"));
        drop(operation);
        assert!(!fixture.marker("launcher-argv").exists());
        assert!(!fixture.marker("kill-attempts").exists());
        manager.shutdown().await.unwrap();
    }

    /// 验证 open_window 在 launch 失败、attach 超时、新 client 属于其他 session 或身份
    /// 非法时都失败且不破坏原 server，成功时复用同一 session 不再 new-session。
    #[tokio::test]
    async fn test_reconnect_failures_preserve_server_and_require_a_new_matching_client() {
        let fixture = Fixture::new();
        let manager = fixture.manager(8);
        let info = manager.create(None, None).await.unwrap();
        let directory = Path::new(&info.socket).parent().unwrap();
        for (marker, expected) in [
            ("fail-launch", "launcher exited"),
            ("no-attach", "new GNOME Terminal attachment timed out"),
        ] {
            fixture.enable_marker(marker);
            let error = manager.open_window(&info.terminal_id).await.unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
            fs::remove_file(fixture.marker(marker)).unwrap();
            assert!(Path::new(&info.socket).exists());
            assert!(manager.is_active_socket(&info.socket).await);
        }
        // A genuinely new client on another session is not enough either.
        fs::write(directory.join("new-client-other-session"), "").unwrap();
        assert!(manager
            .open_window(&info.terminal_id)
            .await
            .unwrap_err()
            .to_string()
            .contains("attachment timed out"));
        fs::remove_file(directory.join("new-client-other-session")).unwrap();
        fs::write(directory.join("bad-client-pid"), "").unwrap();
        assert!(manager
            .open_window(&info.terminal_id)
            .await
            .unwrap_err()
            .to_string()
            .contains("invalid client identities"));
        fs::remove_file(directory.join("bad-client-pid")).unwrap();
        assert!(!fixture.marker("kill-attempts").exists());
        assert_eq!(manager.owned_sockets().await, [info.socket.clone()]);
        let attached = manager.open_window(&info.terminal_id).await.unwrap();
        assert_eq!(attached.socket, info.socket);
        assert_eq!(attached.pane_id, info.pane_id);
        assert!(attached.attached);
        assert_eq!(
            fixture
                .argv("tmux-argv")
                .iter()
                .filter(|arg| *arg == "new-session")
                .count(),
            1
        );
        manager.close(&info.terminal_id).await.unwrap();
        // Closing an administrative snapshot is not a permanent manager stop.
        let next = manager.create(None, None).await.unwrap();
        assert_ne!(next.terminal_id, info.terminal_id);
        manager.shutdown().await.unwrap();
    }

    /// 验证 open_window 接受同名但新 PID 的 client，并把当前 session 名称写入结果。
    #[tokio::test]
    async fn test_reconnect_accepts_new_pid_with_same_name_and_current_session_name() {
        let fixture = Fixture::new();
        let manager = fixture.manager(8);
        let entry = fixture.register(&manager, Phase::Active).await;
        fs::write(entry.directory.join("same-client-name"), "").unwrap();
        fs::write(entry.directory.join("session"), "current name").unwrap();
        let info = manager.open_window(&entry.id).await.unwrap();
        assert_eq!(info.session_name, "current name");
        assert_eq!(info.socket, entry.socket);
        assert_eq!(info.session_id, "$0");
        let argv = fixture.argv("launcher-argv");
        assert_eq!(&argv[5..9], ["-N", "-S", &entry.socket, "-f"]);
        assert_eq!(argv[12], "$0");
        assert!(info.attached);
        assert!(!fixture.marker("kill-attempts").exists());
        manager.shutdown().await.unwrap();
    }

    /// 验证 launch 期间 session 名被其他 session 复用时，open_window 仍按 session ID
    /// attach 到原 session，而不是误连到复用该名称的新 session。
    #[tokio::test]
    async fn test_reconnect_targets_session_id_when_name_is_reused_during_launch() {
        let fixture = Fixture::new();
        let manager = fixture.manager(8);
        let entry = fixture.register(&manager, Phase::Active).await;
        let resolved = manager.resolve_attach(&entry.id).await.unwrap();
        fs::write(entry.directory.join("rename-reuse-on-launch"), "").unwrap();
        let info = manager.open_window(&entry.id).await.unwrap();
        assert_eq!(info.session_id, resolved.session_id);
        assert_eq!(info.session_name, "renamed-during-launch");
        assert_eq!(
            fs::read_to_string(entry.directory.join("reused-session")).unwrap(),
            resolved.session_name
        );
        assert_eq!(fixture.argv("launcher-argv")[12], "$0");
        assert!(!entry.directory.join("wrong-session-attach").exists());
        assert!(!fixture.marker("kill-attempts").exists());
        manager.shutdown().await.unwrap();
    }

    /// 验证非法的 session 身份让 resolve_attach 与 launch_viewer 都直接失败，
    /// 不会执行任何 tmux 或 viewer 进程。
    #[tokio::test]
    async fn test_invalid_session_identity_never_resolves_or_launches_viewer() {
        let fixture = Fixture::new();
        let manager = fixture.manager(8);
        let entry = fixture.register(&manager, Phase::Active).await;
        let mut invalid = entry.state.lock().await.info.clone().unwrap();
        invalid.session_id = invalid.session_name.clone();
        entry.state.lock().await.info = Some(invalid.clone());
        assert!(manager.resolve_attach(&entry.id).await.is_err());
        assert!(manager.launch_viewer(&invalid).await.is_err());
        assert!(!fixture.marker("tmux-argv").exists());
        assert!(!fixture.marker("launcher-argv").exists());
        manager.shutdown().await.unwrap();
    }

    /// 验证 resolve_attach/open_window 持有 operation 锁期间，close 仍能撤销 Active 授权
    /// 并等待锁释放后完成清理。
    #[tokio::test]
    async fn test_close_revokes_active_while_resolve_or_reconnect_holds_operation() {
        let fixture = Fixture::new();
        let manager = fixture.manager(8);
        for reconnect in [false, true] {
            let entry = fixture.register(&manager, Phase::Active).await;
            let blocker = if reconnect {
                "block-new-clients"
            } else {
                "block-sessions"
            };
            let marker = if reconnect {
                "client-probe-started"
            } else {
                "probe-started"
            };
            fs::write(entry.directory.join(blocker), "").unwrap();
            let resolver = Arc::clone(&manager);
            let id = entry.id.clone();
            let attach = tokio::spawn(async move {
                if reconnect {
                    resolver.open_window(&id).await
                } else {
                    resolver.resolve_attach(&id).await
                }
            });
            wait_for_path(&entry.directory.join(marker)).await;
            let closer = Arc::clone(&manager);
            let id = entry.id.clone();
            let close = tokio::spawn(async move { closer.close(&id).await });
            wait_for_phase(&entry, Phase::Closing).await;
            assert!(!manager.is_active_socket(&entry.socket).await);
            let snapshot = manager.admin_snapshot().await.unwrap();
            assert_eq!(snapshot[0].phase, "closing");
            assert!(snapshot[0].live.is_none());
            assert!(snapshot[0].probe_error.as_ref().unwrap().contains("busy"));
            assert!(!close.is_finished());
            fs::remove_file(entry.directory.join(blocker)).unwrap();
            assert!(attach.await.unwrap().is_err());
            assert_eq!(close.await.unwrap().unwrap(), entry.socket);
        }
        manager.shutdown().await.unwrap();
    }

    /// 验证 shutdown 撤销阻塞中的 open_window 授权、等待其释放 operation 锁后再清理环境。
    #[tokio::test]
    async fn test_shutdown_revokes_reconnect_and_joins_its_operation() {
        let fixture = Fixture::new();
        let manager = fixture.manager(8);
        let entry = fixture.register(&manager, Phase::Active).await;
        fs::write(entry.directory.join("block-new-clients"), "").unwrap();
        let viewer = Arc::clone(&manager);
        let id = entry.id.clone();
        let reconnect = tokio::spawn(async move { viewer.open_window(&id).await });
        wait_for_path(&entry.directory.join("client-probe-started")).await;
        let cleaner = Arc::clone(&manager);
        let shutdown = tokio::spawn(async move { cleaner.shutdown().await });
        wait_for_phase(&entry, Phase::Closing).await;
        assert!(!manager.is_active_socket(&entry.socket).await);
        assert!(!shutdown.is_finished());
        fs::remove_file(entry.directory.join("block-new-clients")).unwrap();
        assert!(reconnect.await.unwrap().is_err());
        shutdown.await.unwrap().unwrap();
        assert!(!entry.directory.exists());
    }

    /// 验证取消的 close 仍会运行 completion hook（释放 operation 锁后按精确 socket purge），
    /// 且 shutdown 会等待未完成的 hook 而不是提前结束。
    #[tokio::test]
    async fn test_cancelled_close_keeps_completion_and_shutdown_waits_for_purge() {
        let fixture = Fixture::new();
        let manager = fixture.manager(8);
        let entry = fixture.register(&manager, Phase::Active).await;
        let tracked = Arc::new(Mutex::new(vec![
            (entry.socket.clone(), "%0".to_owned()),
            ("/other/owned.sock".to_owned(), "%0".to_owned()),
        ]));
        fixture.enable_marker("block-kill");
        let (started_tx, started_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let closer = Arc::clone(&manager);
        let id = entry.id.clone();
        let checked_entry = Arc::clone(&entry);
        let purge = Arc::clone(&tracked);
        let close = tokio::spawn(async move {
            closer
                .close_with_completion(&id, move |socket| async move {
                    assert_eq!(socket, checked_entry.socket);
                    assert!(checked_entry.operation.try_lock().is_ok());
                    let _ = started_tx.send(());
                    let _ = release_rx.await;
                    purge
                        .lock()
                        .await
                        .retain(|(tracked_socket, _)| tracked_socket != &socket);
                })
                .await
        });
        wait_for_path(&fixture.marker("kill-attempts")).await;
        assert!(!manager.is_active_socket(&entry.socket).await);
        // A pane discovered after preflight is purged by exact socket as well.
        tracked
            .lock()
            .await
            .push((entry.socket.clone(), "%later".into()));
        close.abort();
        assert!(close.await.unwrap_err().is_cancelled());
        fs::remove_file(fixture.marker("block-kill")).unwrap();
        tokio::time::timeout(Duration::from_secs(2), started_rx)
            .await
            .unwrap()
            .unwrap();
        assert!(manager.owned_sockets().await.is_empty());
        let cleaner = Arc::clone(&manager);
        let shutdown = tokio::spawn(async move { cleaner.shutdown().await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(
            !shutdown.is_finished(),
            "shutdown must also join completion after entry removal"
        );
        release_tx.send(()).unwrap();
        shutdown.await.unwrap().unwrap();
        assert_eq!(
            *tracked.lock().await,
            [("/other/owned.sock".to_owned(), "%0".to_owned())]
        );
    }

    /// 验证 close 请求被取消且 cleanup 失败时，completion hook 仍运行，entry 转为
    /// CleanupFailed 并保留 cleanup_error 与元数据；未取消的失败 close 在 hook 后投递结果。
    #[tokio::test]
    async fn test_cancelled_failed_close_still_purges_and_retains_cleanup_error() {
        let fixture = Fixture::new();
        let manager = fixture.manager(8);
        let entry = fixture.register(&manager, Phase::Active).await;
        fixture.enable_marker("fail-kill");
        fixture.enable_marker("block-kill");
        let purged = Arc::new(Mutex::new(Vec::new()));
        let (completion_tx, completion_rx) = oneshot::channel();
        let closer = Arc::clone(&manager);
        let id = entry.id.clone();
        let checked_entry = Arc::clone(&entry);
        let purge = Arc::clone(&purged);
        let close = tokio::spawn(async move {
            closer
                .close_with_completion(&id, move |socket| async move {
                    assert!(checked_entry.operation.try_lock().is_ok());
                    purge.lock().await.push(socket);
                    let _ = completion_tx.send(());
                })
                .await
        });
        wait_for_path(&fixture.marker("kill-attempts")).await;
        close.abort();
        assert!(close.await.unwrap_err().is_cancelled());
        fs::remove_file(fixture.marker("block-kill")).unwrap();
        tokio::time::timeout(Duration::from_secs(2), completion_rx)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*purged.lock().await, [entry.socket.clone()]);
        assert!(!manager.is_active_socket(&entry.socket).await);
        let snapshot = manager.admin_snapshot().await.unwrap();
        assert_eq!(snapshot[0].phase, "cleanupFailed");
        assert!(snapshot[0]
            .cleanup_error
            .as_ref()
            .unwrap()
            .contains("deliberate kill failure"));
        assert!(snapshot[0].info.is_some());
        assert_eq!(snapshot[0].live, Some(true));
        assert_eq!(
            fs::read_to_string(fixture.marker("kill-attempts"))
                .unwrap()
                .lines()
                .count(),
            1
        );
        assert!(entry.directory.exists());
        // An uncancelled failed close also delivers its result after completion.
        let (tx, rx) = oneshot::channel();
        let error = manager
            .close_with_completion(&entry.id, move |socket| async move {
                let _ = tx.send(socket);
            })
            .await
            .unwrap_err();
        assert!(error.to_string().contains("deliberate kill failure"));
        assert_eq!(rx.await.unwrap(), entry.socket);
        fs::remove_file(fixture.marker("fail-kill")).unwrap();
        manager.shutdown().await.unwrap();
    }

    /// 验证 Starting/Closing/CleanupFailed 的 entry 一律拒绝管理性 attach/open_window，
    /// 且全程不启动任何 tmux 或 viewer 进程。
    #[tokio::test]
    async fn test_admin_attach_rejects_non_active_entries_without_spawning() {
        let fixture = Fixture::new();
        let manager = fixture.manager(8);
        for phase in [Phase::Starting, Phase::Closing, Phase::CleanupFailed] {
            let entry = fixture.register(&manager, phase).await;
            assert!(manager.resolve_attach(&entry.id).await.is_err());
            assert!(manager.open_window(&entry.id).await.is_err());
        }
        assert!(!fixture.marker("tmux-argv").exists());
        assert!(!fixture.marker("launcher-argv").exists());
        manager.shutdown().await.unwrap();
    }

    /// 验证取消的 resolve_attach/open_window 会释放 operation 锁，不触发 cleanup，
    /// entry 保持 Active 且后续 open_window 仍可用。
    #[tokio::test]
    async fn test_cancelled_resolve_and_reconnect_release_operation_without_cleanup() {
        let fixture = Fixture::new();
        let manager = fixture.manager(8);
        let entry = fixture.register(&manager, Phase::Active).await;
        for reconnect in [false, true] {
            let blocker = if reconnect {
                "block-new-clients"
            } else {
                "block-sessions"
            };
            let marker = if reconnect {
                "client-probe-started"
            } else {
                "probe-started"
            };
            fs::write(entry.directory.join(blocker), "").unwrap();
            let caller = Arc::clone(&manager);
            let id = entry.id.clone();
            let request = tokio::spawn(async move {
                if reconnect {
                    caller.open_window(&id).await
                } else {
                    caller.resolve_attach(&id).await
                }
            });
            wait_for_path(&entry.directory.join(marker)).await;
            request.abort();
            assert!(request.await.unwrap_err().is_cancelled());
            fs::remove_file(entry.directory.join(blocker)).unwrap();
            assert!(entry.operation.try_lock().is_ok());
            assert!(Path::new(&entry.socket).exists());
            assert!(manager.is_active_socket(&entry.socket).await);
            assert!(!fixture.marker("kill-attempts").exists());
        }
        assert_eq!(
            manager.open_window(&entry.id).await.unwrap().socket,
            entry.socket
        );
        manager.shutdown().await.unwrap();
    }

    /// 单元测试：validate_session_id 的精确 `$N` 形式、validate_title 的字节/控制字符
    /// 限制，以及 tmux::validate_managed_socket 的路径校验。
    #[test]
    fn test_title_and_unix_socket_path_validation() {
        for valid in ["$0", "$42"] {
            assert!(validate_session_id(valid).is_ok());
        }
        for invalid in ["", "$", "0", "agent-0", "=$0", "$0:other", "$0\n", "$０"] {
            assert!(validate_session_id(invalid).is_err(), "{invalid:?}");
        }
        assert!(validate_title("中文 ' \" ; $(true)").is_ok());
        assert!(validate_title(&"x".repeat(MAX_TITLE_BYTES)).is_ok());
        assert!(validate_title("\u{1f}").is_err());
        assert!(validate_title("\u{85}").is_err());
        assert!(tmux::validate_managed_socket("").is_err());
        assert!(tmux::validate_managed_socket("relative.sock").is_err());
        assert!(tmux::validate_managed_socket("/tmp/with\0nul").is_err());
        assert!(tmux::validate_managed_socket(&format!("/tmp/{}", "x".repeat(110))).is_err());
        assert!(tmux::validate_managed_socket("/tmp/valid.sock").is_ok());
    }
}
