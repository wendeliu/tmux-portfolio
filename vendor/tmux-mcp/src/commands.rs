//! Side-channel command execution tracking for agent-driven shell work in panes.
//!
//! `CommandTracker` queues tracked commands per pane, wraps them with optional
//! START/DONE debug markers plus a private tmux exit-code side channel
//! (`set-buffer` + `wait-for`), and commits terminal status only from that
//! channel—not from forgeable pane scrollback.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use regex::Regex;
use serde::Deserialize;
use tokio::sync::{broadcast, watch, Notify, RwLock};
use uuid::Uuid;

use crate::errors::{Error, Result};
use crate::tmux;
use crate::types::{command_resource_uri, CommandExecution, CommandStatus, ShellType};

/// Prefix for the start marker, followed by command id.
pub const START_MARKER_PREFIX: &str = "TMUX_MCP_START_";

/// Prefix for the end marker, followed by command id and exit code.
pub const END_MARKER_PREFIX: &str = "TMUX_MCP_DONE_";

const FINAL_OUTPUT_CAPTURE_ATTEMPTS: usize = 3;
const FINAL_OUTPUT_CAPTURE_RETRY_DELAY: Duration = Duration::from_millis(10);

/// 一次有界 capture-pane 的 marker bracket 提取结果（仅用于 presentation 输出，非完成判定）。
#[derive(Debug, Clone, PartialEq, Eq)]
enum BracketedOutput {
    /// Both marker boundaries were present in the bounded capture.
    Complete(String),
    /// START was present but DONE was not yet visible.
    Open(String),
    /// The bounded capture did not include START, so output cannot be isolated safely.
    MissingStart,
}

/// 提供给命令记录的 presentation 输出：内容 + 是否 truncated。
#[derive(Debug, Clone, PartialEq, Eq)]
struct CapturedOutput {
    output: Option<String>,
    /// Capture completeness only; command lifecycle remains side-channel authoritative.
    truncated: bool,
}

impl CapturedOutput {
    /// 表示“无法安全截取输出”的占位结果：无内容且标记 truncated。
    ///
    /// 由 `capture_running_output` 在捕获缺少 START marker 或 capture-pane 出错时返回，
    /// 让调用方保持 side-channel 权威的状态、仅把 presentation 输出置空。
    fn unavailable() -> Self {
        Self {
            output: None,
            truncated: true,
        }
    }
}

/// Lifecycle event published after a durable tracker commit.
///
/// The MCP server maps these to resource list-changed / resource-updated
/// notifications for subscribed `tmux://command/{id}/result` URIs.
#[derive(Debug, Clone)]
pub struct CommandEvent {
    /// Command id that was created, updated, completed, or evicted.
    #[allow(dead_code)]
    pub command_id: String,
    /// Canonical `tmux://command/{id}/result` URI for subscription matching.
    pub resource_uri: String,
    pub kind: CommandEventKind,
    /// Status at the moment of the durable commit.
    #[allow(dead_code)]
    pub status: CommandStatus,
}

/// Kind of durable commit that produced a [`CommandEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandEventKind {
    /// Command accepted and inserted into the tracker map.
    Created,
    /// Non-terminal field refresh (for example partial pane output).
    Updated,
    /// Status reached a terminal state (completed/failed/cancelled/tracking_error).
    Terminal,
    /// Record removed by retention, pane purge, or abandon window.
    Evicted,
}

/// Capture, retention, and deadline budgets for tracked commands (`[tracking]` in config.toml).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackingConfig {
    /// Lines of scrollback captured when refreshing partial output for running commands.
    #[serde(default = "default_capture_initial_lines")]
    pub capture_initial_lines: u32,
    /// Upper bound on lines used when bracketing START/DONE markers for output only.
    #[serde(default = "default_capture_max_lines")]
    pub capture_max_lines: u32,
    /// Retained for config compatibility; side-channel completion no longer uses capture backoff.
    #[serde(default = "default_capture_backoff_factor")]
    #[allow(dead_code)]
    pub capture_backoff_factor: u32,
    /// How long terminal command records stay queryable before eviction.
    #[serde(default = "default_completed_retention_minutes")]
    pub completed_retention_minutes: u64,
    /// Cap on retained terminal records (oldest completed first when over budget).
    #[serde(default = "default_completed_max_entries")]
    pub completed_max_entries: u32,
    /// Max wait for the side-channel `wait-for` signal before `tracking_error`.
    #[serde(default = "default_tracking_deadline_seconds")]
    pub tracking_deadline_seconds: u64,
}

/// `TrackingConfig.capture_initial_lines` 的默认值：running 命令 partial 输出刷新的滚动行数。
fn default_capture_initial_lines() -> u32 {
    1000
}

/// `TrackingConfig.capture_max_lines` 的默认值：START/DONE bracket 捕获的滚动行数上限。
fn default_capture_max_lines() -> u32 {
    16_000
}

/// `TrackingConfig.capture_backoff_factor` 的默认值；仅为兼容旧 config 保留，已不参与 side-channel 捕获。
fn default_capture_backoff_factor() -> u32 {
    2
}

/// `TrackingConfig.completed_retention_minutes` 的默认值：terminal 记录保留的分钟数。
fn default_completed_retention_minutes() -> u64 {
    240
}

/// `TrackingConfig.completed_max_entries` 的默认值：terminal 记录保留的条数上限。
fn default_completed_max_entries() -> u32 {
    1000
}

/// How long the side-channel watcher waits for `wait-for` before tracking_error.
fn default_tracking_deadline_seconds() -> u64 {
    600
}

/// 用上方各 `default_*` 常量函数构造默认预算；`CommandTracker::new` 在无显式 config 时使用。
impl Default for TrackingConfig {
    fn default() -> Self {
        Self {
            capture_initial_lines: default_capture_initial_lines(),
            capture_max_lines: default_capture_max_lines(),
            capture_backoff_factor: default_capture_backoff_factor(),
            completed_retention_minutes: default_completed_retention_minutes(),
            completed_max_entries: default_completed_max_entries(),
            tracking_deadline_seconds: default_tracking_deadline_seconds(),
        }
    }
}

/// 排队等待 pane running slot 的 tracked launch 参数（含 side-channel secret）。
///
/// 由 `execute_command` 在目标 pane 已有 running 命令时压入 `pane_queues`，
/// 由 `spawn_advance_queue` 弹出并交给 `run_tracked_launch`；
/// `secret` 只存于 tracker 内存，从不暴露到 `CommandExecution` 上。
#[derive(Clone)]
struct QueuedLaunch {
    command_id: String,
    pane_id: String,
    command: String,
    delay_ms: Option<u64>,
    socket: Option<String>,
    secret: String,
}

/// Purge wakes delayed dispatch without holding a lock across user-supplied
/// delays. Record presence is the per-command cancellation source of truth;
/// shutdown additionally stops future admission and queue advancement.
struct DispatchState {
    stopped: AtomicBool,
    changed: watch::Sender<()>,
}

impl DispatchState {
    /// 创建运行中的 dispatch 状态（未 stopped、watch channel 就绪），由 `CommandTracker::with_tracking` 调用。
    fn new() -> Self {
        let (changed, _) = watch::channel(());
        Self {
            stopped: AtomicBool::new(false),
            changed,
        }
    }

    /// 通过 watch channel 广播“dispatch 状态可能已变化”，唤醒所有等待的 send/延迟任务重新检查取消条件。
    fn wake(&self) {
        self.changed.send_replace(());
    }
}

/// 构造统一的“dispatch 已取消”错误（命令被 purge 或 tracker 已停止）。
///
/// 被 `execute_command`、`ensure_dispatchable`、`run_tracked_launch` 在各取消检查点返回。
fn dispatch_cancelled() -> Error {
    Error::Tmux {
        message: "command dispatch cancelled: command was purged or tracker is stopped".into(),
    }
}

/// In-process registry of queued, running, and recently completed pane commands.
///
/// One tracker instance is shared by the MCP server. Tracked launches serialize
/// per `socket|pane_id` so a pane never runs two side-channel wrappers at once.
/// Completion is side-channel authoritative; pane scrollback is presentation only.
pub struct CommandTracker {
    /// All live records keyed by command id (including terminal until eviction).
    active_commands: Arc<RwLock<HashMap<String, CommandExecution>>>,
    /// Private side-channel secrets (never exposed on CommandExecution).
    secrets: Arc<RwLock<HashMap<String, String>>>,
    /// `socket|pane_id` → queued tracked launches waiting for the running slot.
    pane_queues: Arc<RwLock<HashMap<String, VecDeque<QueuedLaunch>>>>,
    /// `socket|pane_id` → currently running tracked command id.
    pane_running: Arc<RwLock<HashMap<String, String>>>,
    /// Process-default shell dialect; pane `current_command` may override at wrap time.
    shell_type: ShellType,
    tracking: TrackingConfig,
    events: broadcast::Sender<CommandEvent>,
    /// Wakes `wait_for` callers after durable commits.
    notify: Arc<Notify>,
    dispatch: Arc<DispatchState>,
}

impl std::fmt::Debug for CommandTracker {
    /// 脱敏 Debug 输出：仅展示 shell 类型，不泄漏 secrets 与命令队列内容。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommandTracker")
            .field("shell_type", &self.shell_type)
            .finish_non_exhaustive()
    }
}

impl CommandTracker {
    /// Build a tracker with default capture/retention budgets for `shell_type`.
    pub fn new(shell_type: ShellType) -> Self {
        Self::with_tracking(shell_type, TrackingConfig::default())
    }

    /// Build a tracker with caller-supplied capture/retention budgets.
    pub fn with_tracking(shell_type: ShellType, tracking: TrackingConfig) -> Self {
        let (events, _) = broadcast::channel(256);
        Self {
            active_commands: Arc::new(RwLock::new(HashMap::new())),
            secrets: Arc::new(RwLock::new(HashMap::new())),
            pane_queues: Arc::new(RwLock::new(HashMap::new())),
            pane_running: Arc::new(RwLock::new(HashMap::new())),
            shell_type,
            tracking,
            events,
            notify: Arc::new(Notify::new()),
            dispatch: Arc::new(DispatchState::new()),
        }
    }

    /// Subscribe to command lifecycle events (after durable commits).
    pub fn subscribe_events(&self) -> broadcast::Receiver<CommandEvent> {
        self.events.subscribe()
    }

    /// 发布一条 [`CommandEvent`] 并唤醒所有 `wait_for` 等待者。
    ///
    /// 这是 tracker 内部事件提交的汇聚点之一：`execute_command`（Created）、
    /// `purge_socket` / `purge_all`（Evicted）经由它发送；其余热路径
    /// （`run_tracked_launch`、side-channel watcher、`cleanup_completed`）
    /// 直接用 `events.send` 广播，随后同样唤醒 `notify`。
    fn emit(&self, kind: CommandEventKind, exec: &CommandExecution) {
        let _ = self.events.send(CommandEvent {
            command_id: exec.id.clone(),
            resource_uri: command_resource_uri(&exec.id),
            kind,
            status: exec.status,
        });
        self.notify.notify_waiters();
    }

    /// 构造 pane 队列/running 槽的复合键 `socket|pane_id`。
    ///
    /// pane id 仅在单个 tmux server（socket）内唯一，因此 `purge_pane`、
    /// `purge_socket` 与 `spawn_advance_queue` 都靠该 key 隔离不同 server 的队列。
    fn pane_key(pane_id: &str, socket: Option<&str>) -> String {
        format!("{}|{}", socket.unwrap_or(""), pane_id)
    }

    /// Send a command into a pane. Tracked mode uses side-channel completion.
    ///
    /// Returns a command id for later status/wait. Tracking is disabled for
    /// `raw_mode` or `no_enter`.
    pub async fn execute_command(
        &self,
        pane_id: &str,
        command: &str,
        raw_mode: bool,
        no_enter: bool,
        delay_ms: Option<u64>,
        socket: Option<String>,
    ) -> Result<String> {
        if self.dispatch.stopped.load(Ordering::Acquire) {
            return Err(dispatch_cancelled());
        }
        let command_id = Uuid::new_v4().to_string();
        let resolved_socket = tmux::resolve_socket(socket.as_deref());
        let tracking_disabled = raw_mode || no_enter;

        if !tracking_disabled && command.contains(['\n', '\r']) {
            return Err(Error::InvalidArgument {
                message: "tracked commands cannot contain embedded newlines (\\n or \\r)"
                    .to_string(),
            });
        }
        if !tracking_disabled && has_unquoted_shell_comment_marker(command) {
            return Err(Error::InvalidArgument {
                message: "tracked commands cannot contain unquoted shell comment markers (#)"
                    .to_string(),
            });
        }
        if !tracking_disabled && has_unquoted_shell_background_operator(command) {
            return Err(Error::InvalidArgument {
                message: "tracked commands cannot contain unquoted shell background operators (&)"
                    .to_string(),
            });
        }

        let secret = if tracking_disabled {
            None
        } else {
            Some(Uuid::new_v4().simple().to_string())
        };

        let execution = CommandExecution {
            id: command_id.clone(),
            pane_id: pane_id.to_string(),
            socket: resolved_socket.clone(),
            command: command.to_string(),
            status: if tracking_disabled {
                CommandStatus::Running
            } else {
                CommandStatus::Queued
            },
            exit_code: None,
            output: if tracking_disabled {
                Some("Tracking disabled for raw_mode or no_enter commands".to_string())
            } else {
                None
            },
            // No marker-bounded pane capture exists yet. Raw/no-enter output is a
            // diagnostic, while tracked commands begin queued with no output at all.
            output_truncated: true,
            reason: None,
            started_at: Instant::now(),
            completed_at: None,
            raw_mode,
            tracking_disabled,
        };

        {
            let mut commands = self.active_commands.write().await;
            // Serialize admission with purge_all's record drain. A request that
            // was already waiting for this lock must not resurrect a shutdown tracker.
            if self.dispatch.stopped.load(Ordering::Acquire) {
                return Err(dispatch_cancelled());
            }
            commands.insert(command_id.clone(), execution.clone());
            if let Some(ref secret) = secret {
                self.secrets
                    .write()
                    .await
                    .insert(command_id.clone(), secret.clone());
            }
        }

        self.emit(CommandEventKind::Created, &execution);
        self.cleanup_completed().await;

        if tracking_disabled {
            self.dispatch_keys(
                pane_id,
                command,
                delay_ms,
                no_enter,
                resolved_socket.as_deref(),
                &command_id,
            )
            .await?;
            return Ok(command_id);
        }

        let secret = secret.expect("tracked mode always has a secret");
        let key = Self::pane_key(pane_id, resolved_socket.as_deref());
        let launch = QueuedLaunch {
            command_id: command_id.clone(),
            pane_id: pane_id.to_string(),
            command: command.to_string(),
            delay_ms,
            socket: resolved_socket.clone(),
            secret,
        };

        let start_now = {
            // Record presence and queue reservation are one purge-ordered step.
            // Never hold this read lock across subprocess IO or typing delays.
            let commands = self.active_commands.read().await;
            if self.dispatch.stopped.load(Ordering::Acquire) || !commands.contains_key(&command_id)
            {
                return Err(dispatch_cancelled());
            }
            let mut running = self.pane_running.write().await;
            match running.entry(key.clone()) {
                std::collections::hash_map::Entry::Occupied(_) => {
                    let mut queues = self.pane_queues.write().await;
                    queues.entry(key).or_default().push_back(launch.clone());
                    false
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(command_id.clone());
                    true
                }
            }
        };

        if start_now {
            self.start_tracked_launch(launch).await?;
        }

        Ok(command_id)
    }

    /// 启动一个已确认独占 pane running slot 的 tracked launch。
    ///
    /// 仅由 `execute_command` 在槽位空闲时调用；把共享状态以 `Arc` 拆包传给自由函数
    /// `run_tracked_launch`（`launch_was_queued=false`，表示本次不是从队列弹出的）。
    async fn start_tracked_launch(&self, launch: QueuedLaunch) -> Result<()> {
        run_tracked_launch(
            Arc::clone(&self.active_commands),
            Arc::clone(&self.secrets),
            Arc::clone(&self.pane_queues),
            Arc::clone(&self.pane_running),
            self.events.clone(),
            Arc::clone(&self.notify),
            Arc::clone(&self.dispatch),
            self.tracking.clone(),
            self.shell_type,
            launch,
            false,
        )
        .await
    }

    /// 为非 tracked 命令（`raw_mode` / `no_enter`）执行按键分发。
    ///
    /// 委托给 `dispatch_keys_free` 完成；失败时调用 `remove_command` 回滚该记录，
    /// 因为这类命令没有 side-channel watcher 来把它 terminalize 成 tracking_error。
    async fn dispatch_keys(
        &self,
        pane_id: &str,
        wrapped_command: &str,
        delay_ms: Option<u64>,
        no_enter: bool,
        socket: Option<&str>,
        command_id: &str,
    ) -> Result<()> {
        let result = dispatch_keys_free(
            &self.active_commands,
            &self.dispatch,
            command_id,
            pane_id,
            wrapped_command,
            delay_ms,
            no_enter,
            socket,
        )
        .await;
        if result.is_err() {
            self.remove_command(command_id).await;
        }
        result
    }

    /// 从 tracker 中移除命令记录及其 secret，并唤醒 dispatch 等待者。
    ///
    /// 由 `dispatch_keys` 在非 tracked 分发失败时做回滚；purge 路径则各自内联移除。
    async fn remove_command(&self, command_id: &str) {
        let mut commands = self.active_commands.write().await;
        commands.remove(command_id);
        let mut secrets = self.secrets.write().await;
        secrets.remove(command_id);
        self.dispatch.wake();
    }

    /// Return the latest execution snapshot without using scrollback as an oracle.
    ///
    /// While `Running`, may refresh partial pane output for convenience.
    pub async fn check_status(
        &self,
        command_id: &str,
        socket_override: Option<&str>,
    ) -> Result<Option<CommandExecution>> {
        self.cleanup_completed().await;

        let mut execution = {
            let commands = self.active_commands.read().await;
            match commands.get(command_id) {
                Some(e) => e.clone(),
                None => return Ok(None),
            }
        };

        if execution.status.is_terminal() || execution.tracking_disabled || execution.raw_mode {
            return Ok(Some(execution));
        }

        if execution.status == CommandStatus::Running {
            let lines = partial_capture_lines(&self.tracking);
            let captured = capture_running_output(
                &execution.pane_id,
                &execution.id,
                lines,
                execution.socket.as_deref().or(socket_override),
            )
            .await;

            // The side-channel watcher may have committed terminal state while capture-pane
            // was in flight. Re-read under the write lock so that commit always wins and a
            // stale Running snapshot never escapes after terminal state is durable.
            let mut commands = self.active_commands.write().await;
            let stored = match commands.get_mut(command_id) {
                Some(stored) => stored,
                None => return Ok(None),
            };
            if !stored.status.is_terminal() {
                apply_captured_output(stored, captured);
            }
            execution = stored.clone();
        }

        Ok(Some(execution))
    }

    /// Block until the command is terminal or `wait_ms` elapses.
    ///
    /// Returns `(execution, wait_timed_out)`. Timeout does not change command status.
    pub async fn wait_for(
        &self,
        command_id: &str,
        wait_ms: u64,
    ) -> Result<Option<(CommandExecution, bool)>> {
        let deadline = Instant::now() + Duration::from_millis(wait_ms);
        loop {
            if let Some(exec) = self.get_command(command_id).await {
                if exec.status.is_terminal() {
                    let exec = self.check_status(command_id, None).await?.unwrap_or(exec);
                    return Ok(Some((exec, false)));
                }
            } else {
                return Ok(None);
            }

            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let exec = self.check_status(command_id, None).await?;
                return Ok(exec.map(|e| (e, true)));
            }

            tokio::select! {
                _ = self.notify.notified() => {}
                _ = tokio::time::sleep(remaining.min(Duration::from_millis(50))) => {}
            }
        }
    }

    /// Snapshot a tracked command without side effects beyond memory read.
    pub async fn get_command(&self, id: &str) -> Option<CommandExecution> {
        let commands = self.active_commands.read().await;
        commands.get(id).cloned()
    }

    /// List ids currently held in the tracker map.
    pub async fn get_active_ids(&self) -> Vec<String> {
        let commands = self.active_commands.read().await;
        commands.keys().cloned().collect()
    }

    /// True if a command record exists (including terminal until eviction).
    pub async fn has_command(&self, id: &str) -> bool {
        let commands = self.active_commands.read().await;
        commands.contains_key(id)
    }

    /// Drop every tracked entry bound to a pane on one tmux socket.
    ///
    /// Queue/running maps are keyed by `socket|pane_id` because pane ids are
    /// only unique within a tmux server—do not purge other sockets' queues.
    pub async fn purge_pane(&self, pane_id: &str, socket: Option<&str>) -> usize {
        let mut commands = self.active_commands.write().await;
        let mut secrets = self.secrets.write().await;
        let mut running = self.pane_running.write().await;
        let mut queues = self.pane_queues.write().await;
        let mut removed = 0usize;
        let ids: Vec<String> = commands
            .iter()
            .filter(|(_, e)| e.pane_id == pane_id && e.socket.as_deref() == socket)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            if let Some(exec) = commands.remove(&id) {
                secrets.remove(&id);
                removed += 1;
                let _ = self.events.send(CommandEvent {
                    command_id: exec.id.clone(),
                    resource_uri: command_resource_uri(&exec.id),
                    kind: CommandEventKind::Evicted,
                    status: exec.status,
                });
            }
        }
        let key = Self::pane_key(pane_id, socket);
        running.remove(&key);
        queues.remove(&key);
        self.dispatch.wake();
        self.notify.notify_waiters();
        removed
    }

    /// Drop all commands and queues owned by one server, including additional panes.
    pub async fn purge_socket(&self, socket: Option<&str>) -> usize {
        let mut commands = self.active_commands.write().await;
        let mut secrets = self.secrets.write().await;
        let ids: Vec<String> = commands
            .iter()
            .filter(|(_, exec)| exec.socket.as_deref() == socket)
            .map(|(id, _)| id.clone())
            .collect();
        let removed = ids.len();
        let mut removed_keys = Vec::new();
        for id in ids {
            if let Some(exec) = commands.remove(&id) {
                removed_keys.push(Self::pane_key(&exec.pane_id, exec.socket.as_deref()));
                secrets.remove(&id);
                self.emit(CommandEventKind::Evicted, &exec);
            }
        }
        let keep = |key: &String| {
            !removed_keys.contains(key)
                && key
                    .rsplit_once('|')
                    .map(|(owner, _)| owner != socket.unwrap_or(""))
                    .unwrap_or(true)
        };
        self.pane_running.write().await.retain(|key, _| keep(key));
        self.pane_queues.write().await.retain(|key, _| keep(key));
        self.dispatch.wake();
        self.notify.notify_waiters();
        removed
    }

    /// Stop future executions/queue advancement and release in-memory tracking on
    /// MCP shutdown. This cannot recall input already delivered to an external job.
    pub async fn purge_all(&self) {
        self.dispatch.stopped.store(true, Ordering::Release);
        self.dispatch.wake();
        let mut commands = self.active_commands.write().await;
        for (_, exec) in commands.drain() {
            self.emit(CommandEventKind::Evicted, &exec);
        }
        self.secrets.write().await.clear();
        self.pane_running.write().await.clear();
        self.pane_queues.write().await.clear();
        self.notify.notify_waiters();
    }

    /// Remove completed commands outside the configured retention window and count.
    /// 清理超出保留窗口/条数预算的已完成记录，并驱逐“超时未完成”的悬挂 pending 记录。
    ///
    /// 在 `execute_command` 与 `check_status` 入口调用，是 retention 预算的唯一执行点；
    /// 被驱逐的记录逐条发送 `CommandEventKind::Evicted` 事件。
    async fn cleanup_completed(&self) {
        let retention_minutes = self.tracking.completed_retention_minutes;
        let retention_window = Duration::from_secs(retention_minutes.saturating_mul(60));
        let now = Instant::now();

        let pending_abandon_window = Duration::from_secs(self.tracking.tracking_deadline_seconds)
            .saturating_add(retention_window)
            .max(Duration::from_secs(1));

        let mut evicted: Vec<CommandExecution> = Vec::new();
        {
            let mut commands = self.active_commands.write().await;
            let mut secrets = self.secrets.write().await;
            commands.retain(|id, exec| {
                let keep = if !exec.status.is_terminal() {
                    let age = now
                        .checked_duration_since(exec.started_at)
                        .unwrap_or(Duration::ZERO);
                    age < pending_abandon_window
                } else {
                    let completed_at = match exec.completed_at {
                        Some(instant) => instant,
                        None => return true,
                    };
                    let age = now
                        .checked_duration_since(completed_at)
                        .unwrap_or(Duration::ZERO);
                    age < retention_window
                };
                if !keep {
                    secrets.remove(id);
                    evicted.push(exec.clone());
                }
                keep
            });

            let max_entries = self.tracking.completed_max_entries as usize;
            if max_entries > 0 {
                let mut completed: Vec<(String, Instant)> = commands
                    .iter()
                    .filter_map(|(id, exec)| {
                        if !exec.status.is_terminal() {
                            return None;
                        }
                        exec.completed_at
                            .map(|completed_at| (id.clone(), completed_at))
                    })
                    .collect();

                if completed.len() > max_entries {
                    completed.sort_by_key(|(_, completed_at)| *completed_at);
                    let excess = completed.len().saturating_sub(max_entries);
                    for (id, _) in completed.into_iter().take(excess) {
                        if let Some(exec) = commands.remove(&id) {
                            secrets.remove(&id);
                            evicted.push(exec);
                        }
                    }
                }
            }
        }

        if !evicted.is_empty() {
            self.dispatch.wake();
        }
        for exec in evicted {
            let _ = self.events.send(CommandEvent {
                command_id: exec.id.clone(),
                resource_uri: command_resource_uri(&exec.id),
                kind: CommandEventKind::Evicted,
                status: exec.status,
            });
        }
        self.notify.notify_waiters();
    }
}

/// Launch a tracked command and spawn its side-channel watcher (free fn so tasks stay `Send`).
/// 执行一次 tracked launch 的完整流程：检测 pane shell、包装 side-channel、
/// 分发按键，然后 spawn side-channel watcher 等待完成信号。
///
/// 由 `start_tracked_launch`（直接启动）和 `spawn_advance_queue`（队列弹出后，
/// `launch_was_queued=true`）调用。取消/停止时返回 `dispatch_cancelled`；
/// send-keys 失败时把 queued 启动标记为 `TrackingError`（非 queued 则移除记录），
/// 并调用 `spawn_advance_queue` 让后续命令继续推进。
#[allow(clippy::too_many_arguments)]
async fn run_tracked_launch(
    active_commands: Arc<RwLock<HashMap<String, CommandExecution>>>,
    secrets: Arc<RwLock<HashMap<String, String>>>,
    pane_queues: Arc<RwLock<HashMap<String, VecDeque<QueuedLaunch>>>>,
    pane_running: Arc<RwLock<HashMap<String, String>>>,
    events: broadcast::Sender<CommandEvent>,
    notify: Arc<Notify>,
    dispatch: Arc<DispatchState>,
    tracking: TrackingConfig,
    shell_type: ShellType,
    launch: QueuedLaunch,
    launch_was_queued: bool,
) -> Result<()> {
    let QueuedLaunch {
        command_id,
        pane_id,
        command,
        delay_ms,
        socket,
        secret,
    } = launch;

    ensure_dispatchable(&active_commands, &dispatch, &command_id).await?;
    let marker_shell = match tmux::pane_info(&pane_id, socket.as_deref()).await {
        Ok(info) => shell_type_for_pane_command(shell_type, &info.current_command),
        _ => shell_type,
    };
    let wrapped = wrap_tracked_command_side_channel(
        &command,
        &command_id,
        &secret,
        &marker_shell,
        socket.as_deref(),
    );

    let running_snapshot = {
        let mut commands = active_commands.write().await;
        if dispatch.stopped.load(Ordering::Acquire) {
            None
        } else {
            commands.get_mut(&command_id).map(|exec| {
                exec.status = CommandStatus::Running;
                exec.started_at = Instant::now();
                exec.clone()
            })
        }
    };
    let Some(exec) = running_snapshot else {
        // A popped launch may have been suspended in pane_info while purge
        // removed its record. Never dispatch an untracked wrapper afterward.
        return Err(dispatch_cancelled());
    };
    let _ = events.send(CommandEvent {
        command_id: exec.id.clone(),
        resource_uri: command_resource_uri(&exec.id),
        kind: CommandEventKind::Updated,
        status: exec.status,
    });
    notify.notify_waiters();

    if let Err(e) = dispatch_keys_free(
        &active_commands,
        &dispatch,
        &command_id,
        &pane_id,
        &wrapped,
        delay_ms,
        false,
        socket.as_deref(),
    )
    .await
    {
        {
            let mut commands = active_commands.write().await;
            if launch_was_queued {
                if let Some(exec) = commands.get_mut(&command_id) {
                    if !exec.status.is_terminal() {
                        exec.status = CommandStatus::TrackingError;
                        exec.reason = Some(format!("failed to send command to pane: {e}"));
                        exec.completed_at = Some(Instant::now());
                        let _ = events.send(CommandEvent {
                            command_id: exec.id.clone(),
                            resource_uri: command_resource_uri(&exec.id),
                            kind: CommandEventKind::Terminal,
                            status: exec.status,
                        });
                    }
                }
            } else {
                commands.remove(&command_id);
            }
            secrets.write().await.remove(&command_id);
        }
        notify.notify_waiters();
        spawn_advance_queue(
            active_commands,
            secrets,
            pane_queues,
            pane_running,
            events,
            notify,
            dispatch,
            tracking,
            shell_type,
            command_id,
            pane_id,
            socket,
        );
        return Err(e);
    }

    spawn_side_channel_watcher(
        active_commands,
        secrets,
        pane_queues,
        pane_running,
        events,
        notify,
        dispatch,
        tracking,
        shell_type,
        command_id,
        pane_id,
        socket,
        secret,
    );

    Ok(())
}

/// Spawn 后台任务，等待 side-channel `wait-for` 信号并据此提交命令的 terminal 状态。
///
/// 仅由 `run_tracked_launch` 在按键成功分发后调用。信号到达后从 `set-buffer`
/// 读取退出码（0 为 Completed，非 0 为 Failed），超时或读取失败则标记
/// `TrackingError`；先做持久化状态提交并触发队列推进，再做 presentation 层的
/// marker bracket pane capture（此时状态提交已不受 capture 阻塞影响）。
#[allow(clippy::too_many_arguments)]
fn spawn_side_channel_watcher(
    active_commands: Arc<RwLock<HashMap<String, CommandExecution>>>,
    secrets: Arc<RwLock<HashMap<String, String>>>,
    pane_queues: Arc<RwLock<HashMap<String, VecDeque<QueuedLaunch>>>>,
    pane_running: Arc<RwLock<HashMap<String, String>>>,
    events: broadcast::Sender<CommandEvent>,
    notify: Arc<Notify>,
    dispatch: Arc<DispatchState>,
    tracking: TrackingConfig,
    shell_type: ShellType,
    command_id: String,
    pane_id: String,
    socket: Option<String>,
    secret: String,
) {
    tokio::spawn(async move {
        let deadline = Duration::from_secs(tracking.tracking_deadline_seconds);
        let channel = tmux::wait_signal_name(&secret);
        let wait_result =
            tokio::time::timeout(deadline, tmux::wait_for_signal(&channel, socket.as_deref()))
                .await;

        let (status, exit_code, reason, final_capture) = match wait_result {
            Ok(Ok(())) => match tmux::read_exit_code_buffer(&secret, socket.as_deref()).await {
                Ok(exit_code) => (
                    if exit_code == 0 {
                        CommandStatus::Completed
                    } else {
                        CommandStatus::Failed
                    },
                    Some(exit_code),
                    None,
                    true,
                ),
                Err(e) => (
                    CommandStatus::TrackingError,
                    None,
                    Some(format!("side-channel exit buffer unreadable: {e}")),
                    true,
                ),
            },
            Ok(Err(e)) => (
                CommandStatus::TrackingError,
                None,
                Some(format!("wait-for failed: {e}")),
                false,
            ),
            Err(_) => (
                CommandStatus::TrackingError,
                None,
                Some("tracking deadline exceeded waiting for side channel".to_string()),
                false,
            ),
        };

        // Commit lifecycle state before any presentation-only pane capture. A stalled
        // local/SSH capture must not keep a side-channel-authoritative command Running.
        let terminal_snapshot = {
            let mut commands = active_commands.write().await;
            commands.get_mut(&command_id).and_then(|exec| {
                if exec.status.is_terminal() {
                    return None;
                }
                exec.status = status;
                exec.exit_code = exit_code;
                exec.output_truncated = true;
                exec.reason = reason;
                exec.completed_at = Some(Instant::now());
                Some(exec.clone())
            })
        };
        if let Some(exec) = &terminal_snapshot {
            let _ = events.send(CommandEvent {
                command_id: exec.id.clone(),
                resource_uri: command_resource_uri(&exec.id),
                kind: CommandEventKind::Terminal,
                status: exec.status,
            });
            notify.notify_waiters();
        }

        spawn_advance_queue(
            Arc::clone(&active_commands),
            Arc::clone(&secrets),
            pane_queues,
            pane_running,
            events.clone(),
            Arc::clone(&notify),
            Arc::clone(&dispatch),
            tracking.clone(),
            shell_type,
            command_id.clone(),
            pane_id.clone(),
            socket.clone(),
        );

        secrets.write().await.remove(&command_id);
        let cleanup_socket = socket.clone();
        let cleanup_secret = secret.clone();
        tokio::spawn(async move {
            let _ = tmux::delete_exit_code_buffer(&cleanup_secret, cleanup_socket.as_deref()).await;
        });

        if terminal_snapshot.is_some() {
            let max_lines = tracking.capture_max_lines.max(1);
            let captured = if final_capture {
                capture_terminal_output(&pane_id, &command_id, max_lines, socket.as_deref()).await
            } else {
                let mut captured =
                    capture_running_output(&pane_id, &command_id, max_lines, socket.as_deref())
                        .await;
                // A tracking error without the completion signal means the command's output
                // boundary is unknown even when START remains visible.
                captured.truncated = true;
                captured
            };

            let updated_snapshot = {
                let mut commands = active_commands.write().await;
                commands.get_mut(&command_id).and_then(|exec| {
                    if !exec.status.is_terminal() {
                        return None;
                    }
                    let previous_output = exec.output.clone();
                    let previous_truncated = exec.output_truncated;
                    apply_captured_output(exec, captured);
                    (exec.output != previous_output || exec.output_truncated != previous_truncated)
                        .then(|| exec.clone())
                })
            };
            if let Some(exec) = updated_snapshot {
                let _ = events.send(CommandEvent {
                    command_id: exec.id.clone(),
                    resource_uri: command_resource_uri(&exec.id),
                    kind: CommandEventKind::Updated,
                    status: exec.status,
                });
                notify.notify_waiters();
            }
        }
    });
}

/// Pop the next queued launch for a pane and spawn `run_tracked_launch` (non-async to break cycles).
    /// Spawn 任务以推进指定 pane 的命令队列。
    ///
    /// 被 `run_tracked_launch`（send 失败路径）与 side-channel watcher（terminal 提交后）
    /// 调用：仅当 running slot 仍属于 `finished_command_id` 时清除它并弹出下一个
    /// 存活的 queued launch，再次进入 `run_tracked_launch`（`launch_was_queued=true`）。
#[allow(clippy::too_many_arguments)]
fn spawn_advance_queue(
    active_commands: Arc<RwLock<HashMap<String, CommandExecution>>>,
    secrets: Arc<RwLock<HashMap<String, String>>>,
    pane_queues: Arc<RwLock<HashMap<String, VecDeque<QueuedLaunch>>>>,
    pane_running: Arc<RwLock<HashMap<String, String>>>,
    events: broadcast::Sender<CommandEvent>,
    notify: Arc<Notify>,
    dispatch: Arc<DispatchState>,
    tracking: TrackingConfig,
    shell_type: ShellType,
    finished_command_id: String,
    pane_id: String,
    socket: Option<String>,
) {
    tokio::spawn(async move {
        if dispatch.stopped.load(Ordering::Acquire) {
            return;
        }
        let key = CommandTracker::pane_key(&pane_id, socket.as_deref());
        let next = {
            let commands = active_commands.read().await;
            if dispatch.stopped.load(Ordering::Acquire) {
                return;
            }
            let mut running = pane_running.write().await;
            // A stale watcher/failed launch must not clear a newer slot created
            // after purge, nor advance that newer command's queue prematurely.
            if running.get(&key) != Some(&finished_command_id) {
                return;
            }
            running.remove(&key);
            let mut queues = pane_queues.write().await;
            let next = queues.get_mut(&key).and_then(|queue| {
                while let Some(launch) = queue.pop_front() {
                    if commands.contains_key(&launch.command_id) {
                        return Some(launch);
                    }
                }
                None
            });
            if let Some(ref n) = next {
                running.insert(key.clone(), n.command_id.clone());
            }
            if queues.get(&key).is_some_and(|q| q.is_empty()) {
                queues.remove(&key);
            }
            next
        };
        if let Some(launch) = next {
            let _ = run_tracked_launch(
                active_commands,
                secrets,
                pane_queues,
                pane_running,
                events,
                notify,
                dispatch,
                tracking,
                shell_type,
                launch,
                true,
            )
            .await;
        }
    });
}

/// 检查指定命令是否仍可分发：tracker 未停止且记录存在且尚未到达 terminal 状态。
///
/// 被 `run_tracked_launch` 与每次 `send_keys_until_cancelled` 前后调用，
/// 不满足时返回 `dispatch_cancelled` 错误。
async fn ensure_dispatchable(
    active_commands: &RwLock<HashMap<String, CommandExecution>>,
    dispatch: &DispatchState,
    command_id: &str,
) -> Result<()> {
    if dispatch.stopped.load(Ordering::Acquire)
        || !active_commands
            .read()
            .await
            .get(command_id)
            .is_some_and(|exec| !exec.status.is_terminal())
    {
        return Err(dispatch_cancelled());
    }
    Ok(())
}

/// 发送一次 send-keys，并在等待期间持续响应 purge/shutdown 取消。
///
/// 被 `dispatch_keys_free` 逐字符（延迟模式）或整串调用：send 若被 tmux semaphore
/// 阻塞，watch channel 的取消通知优先于 send 完成（`biased` select），保证
/// purge 后不再向 pane 输入新内容。已提交给 tmux 的按键无法撤回。
#[allow(clippy::too_many_arguments)]
async fn send_keys_until_cancelled(
    active_commands: &RwLock<HashMap<String, CommandExecution>>,
    dispatch: &DispatchState,
    changes: &mut watch::Receiver<()>,
    command_id: &str,
    pane_id: &str,
    keys: &str,
    literal: bool,
    socket: Option<&str>,
) -> Result<()> {
    ensure_dispatchable(active_commands, dispatch, command_id).await?;
    let send = tmux::send_keys(pane_id, keys, literal, socket);
    tokio::pin!(send);
    loop {
        tokio::select! {
            // Cancellation wins if a send was waiting for the tmux semaphore.
            // Input already submitted to tmux cannot be recalled by memory purge.
            biased;
            _ = changes.changed() => {
                ensure_dispatchable(active_commands, dispatch, command_id).await?;
            }
            result = &mut send => {
                result?;
                return ensure_dispatchable(active_commands, dispatch, command_id).await;
            }
        }
    }
}

/// 把（已包装的）命令分发到 pane：整串或逐字符带延迟发送，最后补 Enter。
///
/// 被 `CommandTracker::dispatch_keys`（非 tracked 命令）与 `run_tracked_launch`
/// （tracked 命令）共用。每步都通过 `send_keys_until_cancelled` + watch channel
/// 检查取消，使 purge 能打断长字符延迟而不发送后续输入或 Enter。
#[allow(clippy::too_many_arguments)]
async fn dispatch_keys_free(
    active_commands: &RwLock<HashMap<String, CommandExecution>>,
    dispatch: &DispatchState,
    command_id: &str,
    pane_id: &str,
    wrapped_command: &str,
    delay_ms: Option<u64>,
    no_enter: bool,
    socket: Option<&str>,
) -> Result<()> {
    // Subscribe before checking presence so a purge cannot be lost between the
    // presence check and a long sleep. Other commands' purges only wake/recheck;
    // they neither cancel this command nor restart its delay budget.
    let mut changes = dispatch.changed.subscribe();
    ensure_dispatchable(active_commands, dispatch, command_id).await?;
    if let Some(delay) = delay_ms {
        for ch in wrapped_command.chars() {
            send_keys_until_cancelled(
                active_commands,
                dispatch,
                &mut changes,
                command_id,
                pane_id,
                &ch.to_string(),
                true,
                socket,
            )
            .await?;
            let sleep = tokio::time::sleep(Duration::from_millis(delay));
            tokio::pin!(sleep);
            loop {
                ensure_dispatchable(active_commands, dispatch, command_id).await?;
                tokio::select! {
                    _ = &mut sleep => break,
                    _ = changes.changed() => {}
                }
            }
        }
    } else {
        send_keys_until_cancelled(
            active_commands,
            dispatch,
            &mut changes,
            command_id,
            pane_id,
            wrapped_command,
            false,
            socket,
        )
        .await?;
    }
    if !no_enter {
        send_keys_until_cancelled(
            active_commands,
            dispatch,
            &mut changes,
            command_id,
            pane_id,
            "Enter",
            false,
            socket,
        )
        .await?;
    }
    ensure_dispatchable(active_commands, dispatch, command_id).await
}

/// 计算 running 命令 partial 输出刷新的行数：`capture_initial_lines` 且不超过最终捕获预算。
///
/// 仅被 `check_status` 调用；保证 partial 捕获的行数 <= `capture_max_lines`。
fn partial_capture_lines(tracking: &TrackingConfig) -> u32 {
    tracking
        .capture_initial_lines
        .max(1)
        .min(tracking.capture_max_lines.max(1))
}

/// 把一次捕获结果写回命令记录：有内容则替换 output，truncated 总是覆盖。
///
/// 被 `check_status`（running 刷新）与 side-channel watcher（terminal 后刷新）调用。
fn apply_captured_output(exec: &mut CommandExecution, captured: CapturedOutput) {
    if let Some(output) = captured.output {
        exec.output = Some(output);
    }
    exec.output_truncated = captured.truncated;
}

/// 捕获 pane 滚动（限定 `max_lines`）并按 START/DONE marker 切出 bracket 输出。
///
/// 是所有 pane 捕获的公共底层：`capture_running_output` 与 `capture_terminal_output`
/// 都经由它拿到 [`BracketedOutput`]，自身不做重试。
async fn capture_bracketed_output(
    pane_id: &str,
    command_id: &str,
    max_lines: u32,
    socket: Option<&str>,
) -> Result<BracketedOutput> {
    let captured =
        tmux::capture_pane(pane_id, Some(max_lines), false, None, None, true, socket).await?;
    Ok(extract_output_between_markers(&captured, command_id))
}

/// 单次捕获 running 命令的 presentation 输出（无重试）。
///
/// 由 `check_status` 的 Running 分支与 side-channel watcher 的 tracking-error
/// 路径调用：`Complete` 视为不截断，`Open`/`MissingStart`/错误一律标记 truncated。
async fn capture_running_output(
    pane_id: &str,
    command_id: &str,
    max_lines: u32,
    socket: Option<&str>,
) -> CapturedOutput {
    match capture_bracketed_output(pane_id, command_id, max_lines, socket).await {
        Ok(BracketedOutput::Complete(output)) => CapturedOutput {
            output: Some(output),
            truncated: false,
        },
        Ok(BracketedOutput::Open(output)) => CapturedOutput {
            output: Some(output),
            truncated: true,
        },
        Ok(BracketedOutput::MissingStart) | Err(_) => CapturedOutput::unavailable(),
    }
}

/// 命令进入 terminal 状态后的最终 presentation 捕获，带有限次重试等待 DONE 可见。
///
/// 仅由 side-channel watcher 调用（`FINAL_OUTPUT_CAPTURE_ATTEMPTS` 次、间隔
/// `FINAL_OUTPUT_CAPTURE_RETRY_DELAY`）：DONE 尚未滚入时保留最近的 `Open`
/// 输出并标记 truncated；START 缺失则丢弃无法安全隔离的输出。
async fn capture_terminal_output(
    pane_id: &str,
    command_id: &str,
    max_lines: u32,
    socket: Option<&str>,
) -> CapturedOutput {
    let mut best_open_output = None;
    for attempt in 0..FINAL_OUTPUT_CAPTURE_ATTEMPTS {
        match capture_bracketed_output(pane_id, command_id, max_lines, socket).await {
            Ok(BracketedOutput::Complete(output)) => {
                return CapturedOutput {
                    output: Some(output),
                    truncated: false,
                };
            }
            Ok(BracketedOutput::Open(output)) => best_open_output = Some(output),
            Ok(BracketedOutput::MissingStart) => {
                return CapturedOutput {
                    output: best_open_output,
                    truncated: true,
                };
            }
            Err(_) => {}
        }

        if attempt + 1 < FINAL_OUTPUT_CAPTURE_ATTEMPTS {
            tokio::time::sleep(FINAL_OUTPUT_CAPTURE_RETRY_DELAY).await;
        }
    }

    CapturedOutput {
        output: best_open_output,
        truncated: true,
    }
}

/// Extract bounded output markers for presentation only, never command completion.
fn extract_output_between_markers(captured: &str, command_id: &str) -> BracketedOutput {
    let start_marker = get_start_marker(command_id);
    let after_start = match captured.rfind(&start_marker) {
        Some(start_idx) => &captured[start_idx + start_marker.len()..],
        None => return BracketedOutput::MissingStart,
    };
    let end_prefix = end_marker_prefix(command_id);
    let Some(end_regex) = Regex::new(&format!(r"{}(\d+)", regex::escape(&end_prefix))).ok() else {
        return BracketedOutput::MissingStart;
    };
    if let Some(m) = end_regex.find_iter(after_start).last() {
        BracketedOutput::Complete(after_start[..m.start()].trim().to_string())
    } else {
        BracketedOutput::Open(after_start.trim().to_string())
    }
}

/// START marker text echoed into pane scrollback for human/debug bracketing.
///
/// Not completion authority—exit status comes only from the private side channel.
pub fn get_start_marker(command_id: &str) -> String {
    format!("{START_MARKER_PREFIX}{command_id}")
}

/// DONE marker 前缀：`END_MARKER_PREFIX` + command id + `_`，供后续 shell 退出码拼接。
///
/// 被 `get_end_marker`、`extract_output_between_markers` 与测试用 `parse_command_output` /
/// `extract_exit_code` 共用来定位 bracket 结束边界。
fn end_marker_prefix(command_id: &str) -> String {
    format!("{END_MARKER_PREFIX}{command_id}_")
}

/// DONE marker body (prefix + shell exit-status expansion) for debug echo only.
#[allow(dead_code)]
pub fn get_end_marker(shell: &ShellType, command_id: &str) -> String {
    let prefix = end_marker_prefix(command_id);
    match shell {
        ShellType::Fish => format!("{prefix}$status"),
        ShellType::Bash | ShellType::Zsh | ShellType::Unknown => format!("{prefix}$?"),
    }
}

/// Wrap a tracked command with side-channel completion + optional markers.
fn wrap_tracked_command_side_channel(
    command: &str,
    command_id: &str,
    secret: &str,
    shell: &ShellType,
    socket: Option<&str>,
) -> String {
    let start_marker = get_start_marker(command_id);
    let tmux_bin = tmux::shell_tmux_prefix(socket);
    let buf = tmux::exit_code_buffer_name(secret);
    let channel = tmux::wait_signal_name(secret);
    let buf_q = tmux::shell_single_quote(&buf);
    let chan_q = tmux::shell_single_quote(&channel);

    match shell {
        ShellType::Fish => {
            format!(
                "echo \"{start_marker}\"; {command} ; set __tmux_mcp_ec $status; {tmux_bin} set-buffer -b {buf_q} -- $__tmux_mcp_ec; {tmux_bin} wait-for -S {chan_q}; echo \"{END_MARKER_PREFIX}{command_id}_$__tmux_mcp_ec\""
            )
        }
        ShellType::Bash | ShellType::Zsh | ShellType::Unknown => {
            format!(
                "echo \"{start_marker}\"; {command} ; __tmux_mcp_ec=$?; {tmux_bin} set-buffer -b {buf_q} -- \"$__tmux_mcp_ec\"; {tmux_bin} wait-for -S {chan_q}; echo \"{END_MARKER_PREFIX}{command_id}_$__tmux_mcp_ec\""
            )
        }
    }
}

/// Prefer the pane's live shell binary over the process-wide default when wrapping markers.
///
/// Login shells (`-bash`) and absolute paths are normalized; unknown binaries keep
/// `configured_shell` so fish/zsh exit-status expansions stay correct when detectable.
fn shell_type_for_pane_command(configured_shell: ShellType, current_command: &str) -> ShellType {
    let command = current_command
        .rsplit('/')
        .next()
        .unwrap_or(current_command)
        .trim_start_matches('-');
    match command {
        "fish" => ShellType::Fish,
        "zsh" => ShellType::Zsh,
        "bash" | "sh" | "dash" | "ksh" => ShellType::Bash,
        _ => configured_shell,
    }
}

/// Legacy-style wrap used only in unit tests for marker string shape.
#[cfg(test)]
fn wrap_tracked_command(command: &str, start_marker: &str, end_marker: &str) -> String {
    format!("echo \"{start_marker}\"; {command} ; echo \"{end_marker}\"")
}

/// True when an unquoted `#` would start a shell comment and truncate the tracker wrapper.
fn has_unquoted_shell_comment_marker(command: &str) -> bool {
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let mut escaped = false;
    let mut at_word_start = true;

    for ch in command.chars() {
        if escaped {
            escaped = false;
            at_word_start = false;
            continue;
        }

        match ch {
            '\\' if !in_single_quote => escaped = true,
            '\'' if !in_double_quote => {
                in_single_quote = !in_single_quote;
                at_word_start = false;
            }
            '"' if !in_single_quote => {
                in_double_quote = !in_double_quote;
                at_word_start = false;
            }
            '#' if !in_single_quote && !in_double_quote && at_word_start => return true,
            ch if !in_single_quote
                && !in_double_quote
                && (ch.is_whitespace()
                    || matches!(ch, ';' | '&' | '|' | '(' | ')' | '<' | '>')) =>
            {
                at_word_start = true;
            }
            _ => {
                at_word_start = false;
            }
        }
    }

    false
}

/// True when an unquoted `&` would background work and skip the side-channel epilogue.
///
/// Treats `&&` and `&>` as non-background operators so normal control flow still tracks.
fn has_unquoted_shell_background_operator(command: &str) -> bool {
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let mut escaped = false;
    let mut iter = command.chars().peekable();

    while let Some(ch) = iter.next() {
        if escaped {
            escaped = false;
            continue;
        }

        match ch {
            '\\' if !in_single_quote => {
                escaped = true;
            }
            '\'' if !in_double_quote => {
                in_single_quote = !in_single_quote;
            }
            '"' if !in_single_quote => {
                in_double_quote = !in_double_quote;
            }
            '&' if !in_single_quote && !in_double_quote => {
                let next = iter.peek().copied();
                if matches!(next, Some('&')) {
                    iter.next();
                    continue;
                }
                if matches!(next, Some('>')) {
                    continue;
                }

                return true;
            }
            _ => {}
        }
    }

    false
}

/// Parse markers for output bracketing only (not completion).
#[cfg(test)]
fn parse_command_output(captured: &str, command_id: &str) -> Option<(String, i32)> {
    let start_marker = get_start_marker(command_id);
    let after_start = match captured.rfind(&start_marker) {
        Some(start_idx) => &captured[start_idx + start_marker.len()..],
        None => captured,
    };
    let end_prefix = end_marker_prefix(command_id);
    let end_regex = Regex::new(&format!(r"{}(\d+)", regex::escape(&end_prefix))).ok()?;
    let last_match = end_regex.captures_iter(after_start).last()?;
    let exit_code: i32 = last_match.get(1)?.as_str().parse().ok()?;
    let end_match = last_match.get(0)?;
    let output = after_start[..end_match.start()].trim().to_string();
    Some((output, exit_code))
}

/// 测试辅助：若一行包含本命令的 DONE 前缀，则解析出其退出码，否则返回 `None`。
#[cfg(test)]
fn extract_exit_code(line: &str, command_id: &str) -> Option<i32> {
    let end_prefix = end_marker_prefix(command_id);
    if line.contains(&end_prefix) {
        let end_regex = Regex::new(&format!(r"{}(\d+)", regex::escape(&end_prefix))).ok()?;
        let caps = end_regex.captures(line)?;
        caps.get(1)?.as_str().parse().ok()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::Error;
    use crate::test_support::TmuxStub;
    use crate::types::CommandSnapshot;
    use rstest::rstest;
    use std::sync::Arc;
    use std::time::Duration;
    use tempfile::NamedTempFile;

    /// 测试辅助：轮询直到命令到达 terminal 状态（或 2 秒超时后返回当前快照）。
    async fn wait_until_terminal(tracker: &CommandTracker, id: &str) -> CommandExecution {
        for _ in 0..100 {
            if let Some(cmd) = tracker.get_command(id).await {
                if cmd.status.is_terminal() {
                    return cmd;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tracker.get_command(id).await.expect("command should exist")
    }

    /// 测试辅助：轮询直到命令 terminal 且已有 presentation 输出（或超时返回当前快照）。
    async fn wait_until_output_refresh(tracker: &CommandTracker, id: &str) -> CommandExecution {
        for _ in 0..100 {
            if let Some(cmd) = tracker.get_command(id).await {
                if cmd.status.is_terminal() && cmd.output.is_some() {
                    return cmd;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tracker.get_command(id).await.expect("command should exist")
    }

    /// 测试断言辅助：验证命令快照（含 wire 序列化）标记 `output_truncated=true`。
    fn assert_snapshot_output_incomplete(exec: &CommandExecution) {
        assert!(exec.output_truncated);
        let snapshot = CommandSnapshot::from_execution(exec, None);
        assert!(snapshot.output_truncated);
        let wire = serde_json::to_value(snapshot).expect("serialize command snapshot");
        assert_eq!(wire["outputTruncated"], true);
    }

    /// 测试工厂：构造一个 Running 状态、无输出的最小 `CommandExecution`，供各测试按需改字段。
    fn running_execution(id: &str) -> CommandExecution {
        CommandExecution {
            id: id.to_string(),
            pane_id: "%1".to_string(),
            socket: None,
            command: "printf partial".to_string(),
            status: CommandStatus::Running,
            exit_code: None,
            output: None,
            output_truncated: false,
            reason: None,
            started_at: Instant::now(),
            completed_at: None,
            raw_mode: false,
            tracking_disabled: false,
        }
    }

    /// purge_socket 应覆盖同 socket 全部 pane（含命名 pane），且不误伤路径前缀相近的其他 socket。
    #[tokio::test]
    async fn test_purge_socket_includes_all_panes_and_preserves_other_servers() {
        let tracker = CommandTracker::new(ShellType::Bash);
        let mut events = tracker.subscribe_events();
        for (id, pane, socket) in [
            ("one", "%0", "/tmp/owned.sock"),
            ("two", "%7", "/tmp/owned.sock"),
            ("named", "workspace:build|check.0", "/tmp/owned.sock"),
            ("other", "%0", "/tmp/owned.sock.extra"),
        ] {
            let mut exec = running_execution(id);
            exec.pane_id = pane.into();
            exec.socket = Some(socket.into());
            tracker
                .active_commands
                .write()
                .await
                .insert(id.into(), exec);
            tracker
                .secrets
                .write()
                .await
                .insert(id.into(), "secret".into());
            let key = CommandTracker::pane_key(pane, Some(socket));
            tracker
                .pane_queues
                .write()
                .await
                .insert(key.clone(), VecDeque::new());
            tracker.pane_running.write().await.insert(key, id.into());
        }
        assert_eq!(tracker.purge_socket(Some("/tmp/owned.sock")).await, 3);
        assert_eq!(tracker.get_active_ids().await, vec!["other"]);
        assert_eq!(tracker.secrets.read().await.len(), 1);
        assert_eq!(tracker.pane_queues.read().await.len(), 1);
        assert_eq!(tracker.pane_running.read().await.len(), 1);
        for _ in 0..3 {
            assert_eq!(events.try_recv().unwrap().kind, CommandEventKind::Evicted);
        }
        tracker.purge_all().await;
        assert!(tracker.get_active_ids().await.is_empty());
        assert!(tracker.secrets.read().await.is_empty());
        assert!(tracker.pane_queues.read().await.is_empty());
        assert!(tracker.pane_running.read().await.is_empty());
    }

    /// 测试辅助：轮询等待 stub 碰到的 barrier/日志文件出现（非空），最多 5 秒。
    async fn wait_for_test_file(path: &std::path::Path) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !std::fs::metadata(path).is_ok_and(|metadata| metadata.len() > 0) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("stub did not reach its barrier/log");
    }

    /// drop 时向 barrier 文件写入释放内容，确保测试panic/失败也能解除 stub 阻塞。
    struct ReleaseBarrierOnDrop(std::path::PathBuf);

    impl Drop for ReleaseBarrierOnDrop {
        /// guard 被丢弃（含 panic 展开路径）时写入释放文件，解除 stub 的阻塞。
        fn drop(&mut self) {
            let _ = std::fs::write(&self.0, "release");
        }
    }

    /// 已弹出队列的 launch 在 pane_info 处挂起时遭遇 purge/shutdown，之后绝不能再分发按键。
    #[tokio::test]
    async fn test_popped_launch_cannot_dispatch_after_purge() {
        let mut stub = TmuxStub::new();
        stub.remove_var("TMUX_MCP_SSH");
        let directory = tempfile::tempdir().unwrap();
        let socket = "/tmp/purged-command-stub.sock";
        for shutdown in [false, true] {
            let started = directory.path().join(format!("started-{shutdown}"));
            let release = directory.path().join(format!("release-{shutdown}"));
            let send_log = directory.path().join(format!("send-{shutdown}"));
            let _release_on_drop = ReleaseBarrierOnDrop(release.clone());
            stub.set_var("TMUX_STUB_PANE_INFO_STARTED_FILE", &started);
            stub.set_var("TMUX_STUB_PANE_INFO_RELEASE_FILE", &release);
            stub.set_var("TMUX_STUB_PANE_INFO_TARGET", "%2");
            stub.set_var("TMUX_STUB_SEND_KEYS_LOG", &send_log);
            let tracker = Arc::new(CommandTracker::new(ShellType::Bash));
            let mut execution = running_execution("popped-command");
            execution.pane_id = "%2".into();
            execution.socket = Some(socket.into());
            execution.status = CommandStatus::Queued;
            tracker
                .active_commands
                .write()
                .await
                .insert(execution.id.clone(), execution);
            tracker
                .secrets
                .write()
                .await
                .insert("popped-command".into(), "secret".into());
            // Reproduce the exact post-pop state: the queue entry is gone, the
            // running slot is reserved, and launch is awaiting pane_info.
            tracker.pane_running.write().await.insert(
                CommandTracker::pane_key("%2", Some(socket)),
                "popped-command".into(),
            );
            let launch = QueuedLaunch {
                command_id: "popped-command".into(),
                pane_id: "%2".into(),
                command: "printf never-dispatch".into(),
                delay_ms: None,
                socket: Some(socket.into()),
                secret: "secret".into(),
            };
            let launcher = Arc::clone(&tracker);
            let task = tokio::spawn(async move {
                run_tracked_launch(
                    Arc::clone(&launcher.active_commands),
                    Arc::clone(&launcher.secrets),
                    Arc::clone(&launcher.pane_queues),
                    Arc::clone(&launcher.pane_running),
                    launcher.events.clone(),
                    Arc::clone(&launcher.notify),
                    Arc::clone(&launcher.dispatch),
                    launcher.tracking.clone(),
                    launcher.shell_type,
                    launch,
                    true,
                )
                .await
            });
            // The barrier file is touched (zero length), unlike send-key logs.
            tokio::time::timeout(Duration::from_secs(5), async {
                while !started.exists() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("popped launch did not reach pane_info");
            let purged = tokio::time::timeout(Duration::from_millis(500), async {
                if shutdown {
                    tracker.purge_all().await;
                } else {
                    assert_eq!(tracker.purge_socket(Some(socket)).await, 1);
                }
            })
            .await;
            std::fs::write(&release, "release").unwrap();
            purged.expect("purge waited for the blocked pane_info");
            let result = tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap();
            assert!(result
                .unwrap_err()
                .to_string()
                .contains("dispatch cancelled"));
            assert!(!send_log.exists(), "purged popped launch dispatched keys");
            assert!(tracker.get_active_ids().await.is_empty());
            assert!(tracker.secrets.read().await.is_empty());
            assert!(tracker.pane_running.read().await.is_empty());
            assert!(tracker.pane_queues.read().await.is_empty());
        }
    }

    /// purge 应打断逐字符长延迟分发：之后不再发送任何输入，也不补 Enter（tracked 与 raw_mode 均验证）。
    #[tokio::test]
    async fn test_purge_interrupts_long_character_delay_without_more_input_or_enter() {
        let mut stub = TmuxStub::new();
        stub.remove_var("TMUX_MCP_SSH");
        let directory = tempfile::tempdir().unwrap();
        let socket = "/tmp/delayed-command-stub.sock";
        for raw_mode in [false, true] {
            for purge_kind in ["pane", "socket", "all"] {
                let send_log = directory
                    .path()
                    .join(format!("send-{raw_mode}-{purge_kind}"));
                stub.set_var("TMUX_STUB_SEND_KEYS_LOG", &send_log);
                let tracker = Arc::new(CommandTracker::new(ShellType::Bash));
                let launcher = Arc::clone(&tracker);
                let task = tokio::spawn(async move {
                    launcher
                        .execute_command(
                            "%1",
                            "printf cancelled",
                            raw_mode,
                            false,
                            Some(60_000),
                            Some(socket.into()),
                        )
                        .await
                });
                wait_for_test_file(&send_log).await;
                // Tracked launches may already have another queued command;
                // purge must cancel both, without accidentally advancing it.
                let expected = if raw_mode {
                    1
                } else {
                    tracker
                        .execute_command(
                            "%1",
                            "printf never-queued",
                            false,
                            false,
                            None,
                            Some(socket.into()),
                        )
                        .await
                        .unwrap();
                    2
                };
                let purged = tokio::time::timeout(Duration::from_millis(500), async {
                    match purge_kind {
                        "pane" => {
                            assert_eq!(tracker.purge_pane("%1", Some(socket)).await, expected)
                        }
                        "socket" => assert_eq!(tracker.purge_socket(Some(socket)).await, expected),
                        _ => tracker.purge_all().await,
                    }
                })
                .await;
                let result = tokio::time::timeout(Duration::from_millis(500), task).await;
                purged.expect("purge waited for the 60-second character delay");
                assert!(result
                    .expect("typing delay did not observe cancellation")
                    .unwrap()
                    .is_err());
                let logged = std::fs::read_to_string(&send_log).unwrap();
                assert_eq!(
                    logged.lines().count(),
                    1,
                    "additional input after purge: {logged}"
                );
                assert!(!logged.contains("Enter"));
                assert!(tracker.get_active_ids().await.is_empty());
                assert!(tracker.pane_running.read().await.is_empty());
                assert!(tracker.pane_queues.read().await.is_empty());
                if purge_kind == "all" {
                    assert!(tracker
                        .execute_command(
                            "%1",
                            "printf stopped",
                            raw_mode,
                            false,
                            None,
                            Some(socket.into())
                        )
                        .await
                        .is_err());
                    assert_eq!(std::fs::read_to_string(&send_log).unwrap(), logged);
                }
            }
        }
    }

    /// purge_pane 需先等待 running 槽锁（避免锁序反转），再锁定队列。
    #[tokio::test]
    async fn test_purge_pane_waits_for_running_before_locking_queues() {
        let tracker = Arc::new(CommandTracker::new(ShellType::Bash));
        let running = tracker.pane_running.write().await;
        let purger = Arc::clone(&tracker);
        let task = tokio::spawn(async move { purger.purge_pane("%1", None).await });
        tokio::time::timeout(Duration::from_secs(1), async {
            while tracker.active_commands.try_read().is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let queues =
            tokio::time::timeout(Duration::from_millis(500), tracker.pane_queues.write()).await;
        assert!(
            queues.is_ok(),
            "purge holds queues while waiting for running (lock inversion)"
        );
        drop(queues);
        drop(running);
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), task)
                .await
                .unwrap()
                .unwrap(),
            0
        );
    }

    #[rstest]
    #[case(ShellType::Bash, "TMUX_MCP_DONE_cmd-1_$?")]
    #[case(ShellType::Zsh, "TMUX_MCP_DONE_cmd-1_$?")]
    #[case(ShellType::Fish, "TMUX_MCP_DONE_cmd-1_$status")]
    #[case(ShellType::Unknown, "TMUX_MCP_DONE_cmd-1_$?")]
    /// 各 shell dialect 的 DONE marker 应展开为正确的退出码变量（`$?` / `$status`）。
    fn test_get_end_marker(#[case] shell: ShellType, #[case] expected: &str) {
        assert_eq!(get_end_marker(&shell, "cmd-1"), expected);
    }

    #[rstest]
    #[case("TMUX_MCP_DONE_cmd-1_0", Some(0))]
    #[case("TMUX_MCP_DONE_cmd-1_1", Some(1))]
    #[case("no marker here", None)]
    /// DONE 行应能解析出退出码；无 marker 行返回 `None`。
    fn test_extract_exit_code(#[case] input: &str, #[case] expected: Option<i32>) {
        assert_eq!(extract_exit_code(input, "cmd-1"), expected);
    }

    #[test]
    /// 仅当 START/DONE bracket 完整时 `parse_command_output` 才返回输出与退出码。
    fn test_parse_command_output_brackets_only() {
        let input = "TMUX_MCP_START_cmd-1\nhello\nTMUX_MCP_DONE_cmd-1_0\n";
        assert_eq!(
            parse_command_output(input, "cmd-1"),
            Some(("hello".to_string(), 0))
        );
    }

    #[rstest]
    #[case(
        "TMUX_MCP_START_cmd-1\nhello\nTMUX_MCP_DONE_cmd-1_0\n",
        BracketedOutput::Complete("hello".to_string())
    )]
    #[case(
        "TMUX_MCP_START_cmd-1\nTMUX_MCP_DONE_cmd-1_0\n",
        BracketedOutput::Complete(String::new())
    )]
    #[case(
        "TMUX_MCP_START_cmd-1\npartial\n",
        BracketedOutput::Open("partial".to_string())
    )]
    #[case("tail without start", BracketedOutput::MissingStart)]
    /// `extract_output_between_markers` 应按边界完整度区分 Complete / Open / MissingStart 三种结果。
    fn extract_output_reports_capture_boundaries(
        #[case] captured: &str,
        #[case] expected: BracketedOutput,
    ) {
        assert_eq!(extract_output_between_markers(captured, "cmd-1"), expected);
    }

    #[test]
    /// 出现多个 DONE marker 时应以最后一个为输出结束边界。
    fn extract_output_uses_last_done_marker_for_the_boundary() {
        let captured = concat!(
            "TMUX_MCP_START_cmd-1\n",
            "first\n",
            "TMUX_MCP_DONE_cmd-1_0\n",
            "last\n",
            "TMUX_MCP_DONE_cmd-1_0\n",
        );
        assert_eq!(
            extract_output_between_markers(captured, "cmd-1"),
            BracketedOutput::Complete("first\nTMUX_MCP_DONE_cmd-1_0\nlast".to_string())
        );
    }

    #[test]
    /// partial 捕获行数应被 clamp：既不超过最终捕获预算，也至少为 1。
    fn partial_capture_never_exceeds_final_capture_budget() {
        let mut tracking = TrackingConfig {
            capture_initial_lines: 10_000,
            capture_max_lines: 25,
            ..TrackingConfig::default()
        };
        assert_eq!(partial_capture_lines(&tracking), 25);

        tracking.capture_initial_lines = 0;
        tracking.capture_max_lines = 0;
        assert_eq!(partial_capture_lines(&tracking), 1);
    }

    /// partial 捕获受 `capture_max_lines` 有界约束；START marker 丢失时保留旧输出且标记 truncated。
    #[tokio::test]
    async fn partial_capture_is_bounded_and_preserves_useful_output_after_marker_loss() {
        let mut stub = TmuxStub::new();
        let capture_log = NamedTempFile::new().expect("capture log");
        stub.set_var("TMUX_STUB_CAPTURE_LOG", capture_log.path());
        stub.set_var(
            "TMUX_STUB_CAPTURE_OUTPUT",
            "TMUX_MCP_START_cmd-partial\nfirst partial\n",
        );

        let tracking = TrackingConfig {
            capture_initial_lines: 100,
            capture_max_lines: 2,
            ..TrackingConfig::default()
        };
        let tracker = CommandTracker::with_tracking(ShellType::Bash, tracking);
        tracker
            .active_commands
            .write()
            .await
            .insert("cmd-partial".to_string(), running_execution("cmd-partial"));

        let first = tracker
            .check_status("cmd-partial", None)
            .await
            .expect("partial status")
            .expect("partial command");
        assert_eq!(first.output.as_deref(), Some("first partial"));
        assert_snapshot_output_incomplete(&first);

        stub.set_var(
            "TMUX_STUB_CAPTURE_OUTPUT",
            "tail after START left scrollback",
        );
        let overflowed = tracker
            .check_status("cmd-partial", None)
            .await
            .expect("overflow status")
            .expect("overflow command");
        assert_eq!(overflowed.output.as_deref(), Some("first partial"));
        assert!(overflowed.output_truncated);

        let logged = std::fs::read_to_string(capture_log.path()).expect("read capture log");
        assert_eq!(logged.lines().count(), 2);
        assert!(
            logged.lines().all(|line| line.contains("-J -S -2 -E -")),
            "partial capture exceeded final line budget: {logged}"
        );
    }

    /// 最终捕获应有限次重试，直到 DONE marker 滚入捕获窗口并返回完整输出。
    #[tokio::test]
    async fn terminal_capture_retries_boundedly_until_done_is_visible() {
        let mut stub = TmuxStub::new();
        let count_file = NamedTempFile::new().expect("capture count");
        stub.set_var("TMUX_STUB_CAPTURE_COUNT_FILE", count_file.path());
        stub.set_var("TMUX_STUB_CAPTURE_AFTER", "2");
        stub.set_var(
            "TMUX_STUB_CAPTURE_BEFORE",
            "TMUX_MCP_START_cmd-final\nfinal output\n",
        );
        stub.set_var(
            "TMUX_STUB_CAPTURE_AFTER_OUTPUT",
            "TMUX_MCP_START_cmd-final\nfinal output\nTMUX_MCP_DONE_cmd-final_0\n",
        );

        let captured = capture_terminal_output("%1", "cmd-final", 8, None).await;
        assert_eq!(captured.output.as_deref(), Some("final output"));
        assert!(!captured.truncated);
        assert_eq!(
            std::fs::read_to_string(count_file.path())
                .expect("read capture count")
                .trim(),
            "2"
        );
    }

    /// 边界缺失（无 DONE 或无 START）的最终捕获应保留可用输出并标记 truncated。
    #[tokio::test]
    async fn terminal_capture_marks_missing_boundaries_truncated() {
        let mut stub = TmuxStub::new();
        let capture_log = NamedTempFile::new().expect("capture log");
        stub.set_var("TMUX_STUB_CAPTURE_LOG", capture_log.path());
        stub.set_var(
            "TMUX_STUB_CAPTURE_OUTPUT",
            "TMUX_MCP_START_cmd-final\nbounded tail\n",
        );

        let missing_done = capture_terminal_output("%1", "cmd-final", 4, None).await;
        assert_eq!(missing_done.output.as_deref(), Some("bounded tail"));
        assert!(missing_done.truncated);
        let logged = std::fs::read_to_string(capture_log.path()).expect("read capture log");
        assert_eq!(logged.lines().count(), FINAL_OUTPUT_CAPTURE_ATTEMPTS);

        stub.set_var(
            "TMUX_STUB_CAPTURE_OUTPUT",
            "left-truncated tail\nTMUX_MCP_DONE_cmd-final_0\n",
        );
        let missing_start = capture_terminal_output("%1", "cmd-final", 4, None).await;
        assert_eq!(missing_start.output, None);
        assert!(missing_start.truncated);
    }

    /// capture-pane 与 side-channel 提交竞态时，terminal 提交必须胜出，陈旧的 Running 快照不得逸出。
    #[tokio::test]
    async fn check_status_returns_terminal_commit_that_wins_capture_race() {
        let mut stub = TmuxStub::new();
        let capture_log = NamedTempFile::new().expect("capture log");
        stub.set_var("TMUX_STUB_CAPTURE_LOG", capture_log.path());
        stub.set_var("TMUX_STUB_CAPTURE_SLEEP_SECS", "1");
        stub.set_var(
            "TMUX_STUB_CAPTURE_OUTPUT",
            "TMUX_MCP_START_cmd-race\nstale partial\n",
        );

        let tracker = Arc::new(CommandTracker::new(ShellType::Bash));
        tracker
            .active_commands
            .write()
            .await
            .insert("cmd-race".to_string(), running_execution("cmd-race"));

        let status_task = {
            let tracker = Arc::clone(&tracker);
            tokio::spawn(async move { tracker.check_status("cmd-race", None).await })
        };

        let mut capture_started = false;
        // Other command tests may still have short-lived watcher subprocesses occupying
        // the shared tmux semaphore; wait long enough for those bounded tasks to drain.
        for _ in 0..500 {
            if std::fs::metadata(capture_log.path()).is_ok_and(|metadata| metadata.len() > 0) {
                capture_started = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(capture_started, "capture-pane did not start");

        {
            let mut commands = tracker.active_commands.write().await;
            let committed = commands.get_mut("cmd-race").expect("race command");
            committed.status = CommandStatus::Completed;
            committed.exit_code = Some(0);
            committed.output = Some("authoritative final".to_string());
            committed.output_truncated = false;
            committed.completed_at = Some(Instant::now());
        }

        let observed = status_task
            .await
            .expect("join status task")
            .expect("status result")
            .expect("race command");
        assert_eq!(observed.status, CommandStatus::Completed);
        assert_eq!(observed.output.as_deref(), Some("authoritative final"));
        assert!(!observed.output_truncated);
    }

    #[test]
    /// 包装后的命令应包含 wait-for 信号、exit-code buffer、START marker 与 socket 引号参数。
    fn test_wrap_includes_side_channel() {
        let wrapped = wrap_tracked_command_side_channel(
            "true",
            "cmd-1",
            "deadbeef",
            &ShellType::Bash,
            Some("/tmp/t.sock"),
        );
        assert!(wrapped.contains("wait-for -S"));
        assert!(wrapped.contains("tmux-mcp-ec-deadbeef"));
        assert!(wrapped.contains("TMUX_MCP_START_cmd-1"));
        assert!(wrapped.contains("-S '/tmp/t.sock'") || wrapped.contains("-S /tmp/t.sock"));
    }

    #[rstest]
    #[case(ShellType::Fish, "bash", ShellType::Bash)]
    #[case(ShellType::Fish, "zsh", ShellType::Zsh)]
    #[case(ShellType::Bash, "fish", ShellType::Fish)]
    #[case(ShellType::Bash, "/bin/fish", ShellType::Fish)]
    #[case(ShellType::Fish, "vim", ShellType::Fish)]
    /// `shell_type_for_pane_command` 应根据 pane 实际 shell 二进制（含绝对路径/登录 shell 前缀）覆盖配置。
    fn test_shell_type_for_pane_command(
        #[case] configured: ShellType,
        #[case] current_command: &str,
        #[case] expected: ShellType,
    ) {
        assert_eq!(
            shell_type_for_pane_command(configured, current_command),
            expected
        );
    }

    #[test]
    /// `command_resource_uri` 应生成 `tmux://command/{id}/result` 形式的 URI。
    fn test_resource_uri_helper() {
        assert_eq!(command_resource_uri("abc"), "tmux://command/abc/result");
    }

    /// 端到端：side-channel 完成后命令应变为 Completed 且 exit_code=0。
    #[tokio::test]
    async fn execute_command_side_channel_completes() {
        let _stub = TmuxStub::new();
        let tracker = CommandTracker::new(ShellType::Bash);
        let id = tracker
            .execute_command("%1", "echo hi", false, false, None, None)
            .await
            .expect("execute");
        let terminal = wait_until_terminal(&tracker, &id).await;
        assert_eq!(terminal.status, CommandStatus::Completed);
        assert_eq!(terminal.exit_code, Some(0));
    }

    /// terminal 后 presentation 输出应有限次重试，直到 DONE marker 可见并标记为未截断。
    #[tokio::test]
    async fn execute_command_side_channel_retries_output_until_done_marker_is_visible() {
        let mut stub = TmuxStub::new();
        stub.set_var("TMUX_STUB_WAIT_FOR_SLEEP_SECS", "1");
        let count_file = NamedTempFile::new().expect("capture count");
        let tracker = CommandTracker::new(ShellType::Bash);
        let id = tracker
            .execute_command("%1", "printf final", false, false, None, None)
            .await
            .expect("execute");

        stub.set_var("TMUX_STUB_CAPTURE_COUNT_FILE", count_file.path());
        stub.set_var("TMUX_STUB_CAPTURE_AFTER", "2");
        stub.set_var(
            "TMUX_STUB_CAPTURE_BEFORE",
            format!("TMUX_MCP_START_{id}\nfinal output\n"),
        );
        stub.set_var(
            "TMUX_STUB_CAPTURE_AFTER_OUTPUT",
            format!("TMUX_MCP_START_{id}\nfinal output\nTMUX_MCP_DONE_{id}_0\n"),
        );

        let terminal = wait_until_terminal(&tracker, &id).await;
        assert_eq!(terminal.status, CommandStatus::Completed);
        assert_eq!(terminal.exit_code, Some(0));
        let cmd = wait_until_output_refresh(&tracker, &id).await;
        assert_eq!(cmd.status, CommandStatus::Completed);
        assert_eq!(cmd.exit_code, Some(0));
        assert_eq!(cmd.output.as_deref(), Some("final output"));
        assert!(!cmd.output_truncated);
        assert_eq!(
            std::fs::read_to_string(count_file.path())
                .expect("read capture count")
                .trim(),
            "2"
        );
    }

    /// DONE 不可见时保留 side-channel 状态不变，仅把未闭合的输出标记 truncated。
    #[tokio::test]
    async fn execute_command_side_channel_keeps_status_but_marks_unclosed_output_truncated() {
        let mut stub = TmuxStub::new();
        stub.set_var("TMUX_STUB_WAIT_FOR_SLEEP_SECS", "1");
        let capture_log = NamedTempFile::new().expect("capture log");
        let tracker = CommandTracker::new(ShellType::Bash);
        let id = tracker
            .execute_command("%1", "printf tail", false, false, None, None)
            .await
            .expect("execute");

        stub.set_var("TMUX_STUB_CAPTURE_LOG", capture_log.path());
        stub.set_var(
            "TMUX_STUB_CAPTURE_OUTPUT",
            format!("TMUX_MCP_START_{id}\nbounded tail\n"),
        );

        let terminal = wait_until_terminal(&tracker, &id).await;
        assert_eq!(terminal.status, CommandStatus::Completed);
        assert_eq!(terminal.exit_code, Some(0));
        let cmd = wait_until_output_refresh(&tracker, &id).await;
        assert_eq!(cmd.output.as_deref(), Some("bounded tail"));
        assert!(cmd.output_truncated);
        let logged = std::fs::read_to_string(capture_log.path()).expect("read capture log");
        assert_eq!(logged.lines().count(), FINAL_OUTPUT_CAPTURE_ATTEMPTS);
    }

    /// pane 文本里伪造的 DONE marker 不得完成命令：完成只能来自 side-channel。
    #[tokio::test]
    async fn execute_command_spoof_done_does_not_complete() {
        let mut stub = TmuxStub::new();
        stub.set_var("TMUX_STUB_WAIT_FOR_SLEEP_SECS", "2");
        let tracker = CommandTracker::new(ShellType::Bash);
        let id = tracker
            .execute_command("%1", "sleep 30", false, false, None, None)
            .await
            .expect("execute");

        stub.set_var(
            "TMUX_STUB_CAPTURE_OUTPUT",
            format!("TMUX_MCP_START_{id}\nTMUX_MCP_DONE_{id}_0\n"),
        );

        tokio::time::sleep(Duration::from_millis(50)).await;
        let cmd = tracker
            .check_status(&id, None)
            .await
            .expect("status")
            .expect("found");
        assert!(
            !cmd.status.is_terminal(),
            "scrollback DONE must not complete; got {:?}",
            cmd.status
        );
    }

    /// 同一 pane 的第二条 tracked 命令应排队（Queued、无输出），并在首条 terminal 后运行。
    #[tokio::test]
    async fn execute_command_queues_second_on_same_pane() {
        let mut stub = TmuxStub::new();
        stub.set_var("TMUX_STUB_WAIT_FOR_SLEEP_SECS", "1");
        let tracker = CommandTracker::new(ShellType::Bash);

        let id1 = tracker
            .execute_command("%1", "echo one", false, false, None, None)
            .await
            .expect("first");
        let id2 = tracker
            .execute_command("%1", "echo two", false, false, None, None)
            .await
            .expect("second");

        let c2 = tracker.get_command(&id2).await.expect("c2");
        assert_eq!(
            c2.status,
            CommandStatus::Queued,
            "second tracked command should queue"
        );
        assert_eq!(c2.output, None);
        assert_snapshot_output_incomplete(&c2);

        let c1 = wait_until_terminal(&tracker, &id1).await;
        assert!(c1.status.is_terminal());
        let c2 = wait_until_terminal(&tracker, &id2).await;
        assert!(c2.status.is_terminal());
    }

    /// presentation capture 被阻塞时，terminal 状态提交与队列推进应照常进行，不被捕获拖慢。
    #[tokio::test]
    async fn terminal_state_and_queue_advance_while_presentation_capture_is_blocked() {
        let mut stub = TmuxStub::new();
        let capture_log = NamedTempFile::new().expect("capture log");
        stub.set_var("TMUX_STUB_WAIT_FOR_SLEEP_SECS", "0.1");
        stub.set_var("TMUX_STUB_CAPTURE_SLEEP_SECS", "2");
        stub.set_var("TMUX_STUB_CAPTURE_LOG", capture_log.path());

        let tracking = TrackingConfig {
            tracking_deadline_seconds: 1,
            ..TrackingConfig::default()
        };
        let tracker = CommandTracker::with_tracking(ShellType::Bash, tracking);
        let id1 = tracker
            .execute_command("%1", "echo one", false, false, None, None)
            .await
            .expect("first");
        let id2 = tracker
            .execute_command("%1", "echo two", false, false, None, None)
            .await
            .expect("second");
        assert_eq!(
            tracker.get_command(&id2).await.expect("queued").status,
            CommandStatus::Queued
        );

        let mut capture_started = false;
        for _ in 0..100 {
            if std::fs::metadata(capture_log.path()).is_ok_and(|metadata| metadata.len() > 0) {
                capture_started = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(capture_started, "presentation capture did not start");

        let first = tokio::time::timeout(
            Duration::from_millis(1_200),
            wait_until_terminal(&tracker, &id1),
        )
        .await
        .expect("first status blocked on capture");
        assert_eq!(first.status, CommandStatus::Completed);
        assert_snapshot_output_incomplete(&first);

        let second = tokio::time::timeout(
            Duration::from_millis(1_200),
            wait_until_terminal(&tracker, &id2),
        )
        .await
        .expect("pane queue blocked on first capture");
        assert_eq!(second.status, CommandStatus::Completed);
        assert_snapshot_output_incomplete(&second);

        // Let both deliberately slow stub captures finish before restoring the environment.
        tokio::time::sleep(Duration::from_millis(2_300)).await;
    }

    /// 排队命令 send 失败应保持可轮询并落在 `TrackingError`（含 reason），而非凭空消失。
    #[tokio::test]
    async fn queued_send_failure_remains_pollable_as_tracking_error() {
        let mut stub = TmuxStub::new();
        stub.set_var("TMUX_STUB_WAIT_FOR_SLEEP_SECS", "1");
        let tracker = CommandTracker::new(ShellType::Bash);

        let id1 = tracker
            .execute_command("%1", "echo one", false, false, None, None)
            .await
            .expect("first");
        let id2 = tracker
            .execute_command("%1", "echo two", false, false, None, None)
            .await
            .expect("second");
        assert_eq!(
            tracker
                .get_command(&id2)
                .await
                .expect("queued command")
                .status,
            CommandStatus::Queued
        );

        stub.set_var("TMUX_STUB_ERROR_CMD", "send-keys");
        let _ = wait_until_terminal(&tracker, &id1).await;
        let failed = wait_until_terminal(&tracker, &id2).await;

        assert_eq!(failed.status, CommandStatus::TrackingError);
        assert!(failed.completed_at.is_some());
        assert_eq!(failed.output, None);
        assert_snapshot_output_incomplete(&failed);
        assert!(
            failed
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("failed to send command to pane")),
            "unexpected failure reason: {:?}",
            failed.reason
        );
    }

    /// `wait_for` 应在命令完成时返回 `(execution, timed_out=false)`。
    #[tokio::test]
    async fn wait_for_returns_on_completion() {
        let _stub = TmuxStub::new();
        let tracker = CommandTracker::new(ShellType::Bash);
        let id = tracker
            .execute_command("%1", "true", false, false, None, None)
            .await
            .expect("execute");
        let (cmd, timed_out) = tracker
            .wait_for(&id, 5_000)
            .await
            .expect("wait")
            .expect("found");
        assert!(!timed_out);
        assert_eq!(cmd.status, CommandStatus::Completed);
    }

    /// `wait_for` 超时应返回 `timed_out=true` 且不得改变命令状态（保持 Running）。
    #[tokio::test]
    async fn wait_for_timeout_leaves_running() {
        let mut stub = TmuxStub::new();
        stub.set_var("TMUX_STUB_WAIT_FOR_SLEEP_SECS", "3");
        let tracker = CommandTracker::new(ShellType::Bash);
        let id = tracker
            .execute_command("%1", "sleep 99", false, false, None, None)
            .await
            .expect("execute");
        let (cmd, timed_out) = tracker
            .wait_for(&id, 100)
            .await
            .expect("wait")
            .expect("found");
        assert!(timed_out);
        assert!(
            !cmd.status.is_terminal(),
            "timeout must not terminalize; got {:?}",
            cmd.status
        );
    }

    /// tracked 命令应拒绝内嵌换行符。
    #[tokio::test]
    async fn execute_command_rejects_newline() {
        let _stub = TmuxStub::new();
        let tracker = CommandTracker::new(ShellType::Bash);
        let err = tracker
            .execute_command("%1", "echo a\necho b", false, false, None, None)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidArgument { .. }));
    }

    /// tracked 命令应拒绝未加引号的 `#`（注释 marker 会截断 tracker wrapper）。
    #[tokio::test]
    async fn execute_command_rejects_unquoted_hash() {
        let _stub = TmuxStub::new();
        let tracker = CommandTracker::new(ShellType::Bash);
        let err = tracker
            .execute_command("%1", "grep x # note", false, false, None, None)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidArgument { .. }));
    }

    /// tracked 命令应拒绝尾随的 `&` 后台操作符（会跳过 side-channel epilogue）。
    #[tokio::test]
    async fn execute_command_rejects_background() {
        let _stub = TmuxStub::new();
        let tracker = CommandTracker::new(ShellType::Bash);
        let err = tracker
            .execute_command("%1", "sleep 1 &", false, false, None, None)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidArgument { .. }));
    }

    /// 词中的 `&`（如 `sleep 60&true`）同样应被拒绝。
    #[tokio::test]
    async fn execute_command_rejects_intra_word_background() {
        let _stub = TmuxStub::new();
        let tracker = CommandTracker::new(ShellType::Bash);
        let err = tracker
            .execute_command("%1", "sleep 60&true", false, false, None, None)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidArgument { .. }));
    }

    /// marker 包装应使用 pane 实际 shell 的退出码语法（bash pane 收 `$?` 而非 fish 的 `$status`）。
    #[tokio::test]
    async fn execute_command_uses_pane_shell_for_markers() {
        let mut stub = TmuxStub::new();
        let log = NamedTempFile::new().expect("log");
        stub.set_var("TMUX_STUB_SEND_KEYS_LOG", log.path());

        let tracker = CommandTracker::new(ShellType::Fish);
        tracker
            .execute_command("%1", "true", false, false, None, None)
            .await
            .expect("execute");

        let logged = std::fs::read_to_string(log.path()).expect("read log");
        assert!(
            logged.contains("__tmux_mcp_ec=$?"),
            "bash pane should use POSIX exit status syntax, got: {logged}"
        );
        assert!(
            !logged.contains("set __tmux_mcp_ec $status"),
            "bash pane must not receive fish syntax, got: {logged}"
        );
    }

    /// 非排队启动 send 失败时应回滚：记录被移除，不留悬空条目。
    #[tokio::test]
    async fn execute_command_send_failure_rolls_back() {
        let mut stub = TmuxStub::new();
        stub.set_var("TMUX_STUB_ERROR_CMD", "send-keys");
        let tracker = CommandTracker::new(ShellType::Bash);
        let err = tracker
            .execute_command("%1", "echo hi", false, false, None, None)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Tmux { .. }));
        assert!(tracker.get_active_ids().await.is_empty());
    }

    /// 同名 pane 在不同 socket 上互不影响：purge_pane 只清掉指定 socket 的运行/排队命令。
    #[tokio::test]
    async fn purge_pane_is_scoped_to_socket() {
        let mut stub = TmuxStub::new();
        stub.set_var("TMUX_STUB_WAIT_FOR_SLEEP_SECS", "2");
        let tracker = CommandTracker::new(ShellType::Bash);
        let socket_a = "/tmp/tmux-mcp-a.sock";
        let socket_b = "/tmp/tmux-mcp-b.sock";
        let id_a = tracker
            .execute_command("%1", "echo a", false, false, None, Some(socket_a.into()))
            .await
            .expect("execute on socket a");
        let queued_a = tracker
            .execute_command(
                "%1",
                "echo queued-a",
                false,
                false,
                None,
                Some(socket_a.into()),
            )
            .await
            .expect("queue on socket a");
        let id_b = tracker
            .execute_command("%1", "echo b", false, false, None, Some(socket_b.into()))
            .await
            .expect("execute on socket b");
        let queued_b = tracker
            .execute_command(
                "%1",
                "echo queued-b",
                false,
                false,
                None,
                Some(socket_b.into()),
            )
            .await
            .expect("queue on socket b");

        assert_eq!(tracker.purge_pane("%1", Some(socket_a)).await, 2);
        assert!(tracker.get_command(&id_a).await.is_none());
        assert!(tracker.get_command(&queued_a).await.is_none());
        assert!(tracker.get_command(&id_b).await.is_some());
        assert!(tracker.get_command(&queued_b).await.is_some());
        assert_eq!(tracker.purge_pane("%1", Some(socket_b)).await, 2);
    }

    /// `raw_mode` 命令应禁用 tracking：直接 Running、带诊断输出、标记 truncated。
    #[tokio::test]
    async fn raw_mode_disables_tracking() {
        let _stub = TmuxStub::new();
        let tracker = CommandTracker::new(ShellType::Bash);
        let id = tracker
            .execute_command("%1", "echo hi", true, false, None, None)
            .await
            .expect("execute");
        let cmd = tracker.get_command(&id).await.expect("found");
        assert!(cmd.tracking_disabled);
        assert_eq!(cmd.status, CommandStatus::Running);
        assert!(cmd.output.as_deref().is_some_and(|output| {
            output.contains("Tracking disabled for raw_mode or no_enter commands")
        }));
        assert_snapshot_output_incomplete(&cmd);
    }

    #[rstest]
    #[case("grep pattern # notes")]
    #[case("# all comment")]
    /// 未加引号的 `#`（词首/整行注释）应被判定为存在。
    fn test_has_unquoted_shell_comment_marker_rejects(#[case] command: &str) {
        assert!(has_unquoted_shell_comment_marker(command));
    }

    #[rstest]
    #[case("echo '# literal'")]
    #[case(r#"echo "x#y""#)]
    /// 引号内或转义上下文中的 `#` 不应被判定为注释 marker。
    fn test_has_unquoted_shell_comment_marker_allows(#[case] command: &str) {
        assert!(!has_unquoted_shell_comment_marker(command));
    }

    #[test]
    /// 旧式 wrap 应在 DONE 前保留一个空格（尾随反斜杠不与 DONE 粘连）。
    fn test_wrap_tracked_command_space_before_done() {
        let wrapped = wrap_tracked_command("grep foo\\", "START", "DONE");
        assert!(wrapped.contains("grep foo\\ ; echo"));
    }
}
