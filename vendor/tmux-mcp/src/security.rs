//! Security policy for the MCP tool surface, tmux targets, and shell commands.
//!
//! Loads `config.toml` / `TMUX_MCP_TOOLS` into a compiled `SecurityPolicy` that
//! gates tools by capability flags and allow/deny groups, restricts sockets/
//! sessions/panes, sandboxes buffer filesystem paths, and regex-filters shell
//! statements after splitting on `;`/`|`/`&` and command substitutions.

use regex::Regex;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::commands::TrackingConfig;
use crate::errors::{Error, Result};

const TOOLS_ENV_VAR: &str = "TMUX_MCP_TOOLS";
const DEFAULT_BUFFER_DIR_NAME: &str = "tmux-mcp-buffers";
const MAX_MANAGED_TERMINALS: usize = 128;

/// Whether `ToolFilter` items disable tools or form an exclusive allow set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ToolFilterMode {
    /// Disable the listed tools/groups; every other compiled tool remains available.
    #[default]
    Deny,
    /// Enable only the listed tools/groups.
    Allow,
}

/// Runtime tool-surface filtering configuration (`[security.tools]` / `TMUX_MCP_TOOLS`).
///
/// `items` accept tool names or group labels from the internal tool manifest
/// (for example `read`, `execute`, `interactive`).
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ToolFilter {
    #[serde(default)]
    pub mode: ToolFilterMode,
    /// Tool names or group labels expanded against the tool manifest.
    #[serde(default)]
    pub items: Vec<String>,
}

/// `ToolFilter` 编译后的内部形式：展开后的工具名集合及其 allow/deny 模式。
///
/// 由 `compile_tool_filter` 在 policy 编译期生成，供 `check_tool_filter` 查询。
#[derive(Debug, Clone)]
struct CompiledToolFilter {
    mode: ToolFilterMode,
    tools: BTreeSet<String>,
}

impl Default for CompiledToolFilter {
    /// 返回默认值：Deny 模式且工具集合为空（不额外禁用任何工具）。
    fn default() -> Self {
        Self {
            mode: ToolFilterMode::Deny,
            tools: BTreeSet::new(),
        }
    }
}

/// `TOOL_MANIFEST` 中的单个条目：MCP tool 名及其所属的 group 标签。
///
/// `groups` 用于 `@group` 形式的 tool filter 展开（例如 `@read`、`@kill`、`@all`）。
struct ToolManifestEntry {
    name: &'static str,
    groups: &'static [&'static str],
}

const TOOL_MANIFEST: &[ToolManifestEntry] = &[
    ToolManifestEntry {
        name: "socket-for-path",
        groups: &["socket", "read"],
    },
    ToolManifestEntry {
        name: "list-terminals",
        groups: &["list", "read"],
    },
    ToolManifestEntry {
        name: "list-sessions",
        groups: &["list", "read"],
    },
    ToolManifestEntry {
        name: "find-session",
        groups: &["list", "read"],
    },
    ToolManifestEntry {
        name: "list-windows",
        groups: &["list", "read"],
    },
    ToolManifestEntry {
        name: "list-panes",
        groups: &["list", "read"],
    },
    ToolManifestEntry {
        name: "list-clients",
        groups: &["list", "read"],
    },
    ToolManifestEntry {
        name: "list-buffers",
        groups: &["list", "buffer-read", "read"],
    },
    ToolManifestEntry {
        name: "capture-pane",
        groups: &["capture", "read"],
    },
    ToolManifestEntry {
        name: "show-buffer",
        groups: &["buffer-read", "read"],
    },
    ToolManifestEntry {
        name: "search-buffer",
        groups: &["buffer-read", "read"],
    },
    ToolManifestEntry {
        name: "subsearch-buffer",
        groups: &["buffer-read", "read"],
    },
    ToolManifestEntry {
        name: "save-buffer",
        groups: &["buffer-write"],
    },
    ToolManifestEntry {
        name: "load-buffer",
        groups: &["buffer-write"],
    },
    ToolManifestEntry {
        name: "delete-buffer",
        groups: &["buffer-write"],
    },
    ToolManifestEntry {
        name: "set-buffer",
        groups: &["buffer-write"],
    },
    ToolManifestEntry {
        name: "append-buffer",
        groups: &["buffer-write"],
    },
    ToolManifestEntry {
        name: "rename-buffer",
        groups: &["buffer-write"],
    },
    ToolManifestEntry {
        name: "create-terminal",
        groups: &["create"],
    },
    ToolManifestEntry {
        name: "create-session",
        groups: &["create"],
    },
    ToolManifestEntry {
        name: "create-window",
        groups: &["create"],
    },
    ToolManifestEntry {
        name: "split-pane",
        groups: &["split"],
    },
    ToolManifestEntry {
        name: "close-terminal",
        groups: &["kill"],
    },
    ToolManifestEntry {
        name: "kill-session",
        groups: &["kill"],
    },
    ToolManifestEntry {
        name: "kill-window",
        groups: &["kill"],
    },
    ToolManifestEntry {
        name: "kill-pane",
        groups: &["kill"],
    },
    ToolManifestEntry {
        name: "detach-client",
        groups: &["kill"],
    },
    ToolManifestEntry {
        name: "execute-command",
        groups: &["execute"],
    },
    ToolManifestEntry {
        name: "clear-command-queue",
        groups: &["execute"],
    },
    ToolManifestEntry {
        name: "get-command-result",
        groups: &["execute", "read"],
    },
    ToolManifestEntry {
        name: "get-current-session",
        groups: &["list", "read"],
    },
    ToolManifestEntry {
        name: "rename-session",
        groups: &["rename"],
    },
    ToolManifestEntry {
        name: "rename-window",
        groups: &["rename"],
    },
    ToolManifestEntry {
        name: "rename-pane",
        groups: &["rename"],
    },
    ToolManifestEntry {
        name: "move-window",
        groups: &["move"],
    },
    ToolManifestEntry {
        name: "select-window",
        groups: &["move"],
    },
    ToolManifestEntry {
        name: "select-pane",
        groups: &["move"],
    },
    ToolManifestEntry {
        name: "resize-pane",
        groups: &["move"],
    },
    ToolManifestEntry {
        name: "zoom-pane",
        groups: &["move"],
    },
    ToolManifestEntry {
        name: "select-layout",
        groups: &["move"],
    },
    ToolManifestEntry {
        name: "join-pane",
        groups: &["move"],
    },
    ToolManifestEntry {
        name: "break-pane",
        groups: &["move"],
    },
    ToolManifestEntry {
        name: "swap-pane",
        groups: &["move"],
    },
    ToolManifestEntry {
        name: "set-synchronize-panes",
        groups: &["move"],
    },
    ToolManifestEntry {
        name: "send-keys",
        groups: &["interactive", "raw-input"],
    },
    ToolManifestEntry {
        name: "send-hex",
        groups: &["interactive", "raw-input"],
    },
    ToolManifestEntry {
        name: "paste-text",
        groups: &["interactive", "raw-input"],
    },
    ToolManifestEntry {
        name: "send-cancel",
        groups: &["special-keys", "raw-input"],
    },
    ToolManifestEntry {
        name: "send-eof",
        groups: &["special-keys", "raw-input"],
    },
    ToolManifestEntry {
        name: "send-escape",
        groups: &["special-keys", "raw-input"],
    },
    ToolManifestEntry {
        name: "send-enter",
        groups: &["special-keys", "raw-input"],
    },
    ToolManifestEntry {
        name: "send-tab",
        groups: &["special-keys", "raw-input"],
    },
    ToolManifestEntry {
        name: "send-backspace",
        groups: &["special-keys", "raw-input"],
    },
    ToolManifestEntry {
        name: "send-up",
        groups: &["special-keys", "raw-input"],
    },
    ToolManifestEntry {
        name: "send-down",
        groups: &["special-keys", "raw-input"],
    },
    ToolManifestEntry {
        name: "send-left",
        groups: &["special-keys", "raw-input"],
    },
    ToolManifestEntry {
        name: "send-right",
        groups: &["special-keys", "raw-input"],
    },
    ToolManifestEntry {
        name: "send-page-up",
        groups: &["special-keys", "raw-input"],
    },
    ToolManifestEntry {
        name: "send-page-down",
        groups: &["special-keys", "raw-input"],
    },
    ToolManifestEntry {
        name: "send-home",
        groups: &["special-keys", "raw-input"],
    },
    ToolManifestEntry {
        name: "send-end",
        groups: &["special-keys", "raw-input"],
    },
];

/// 判断给定名称是否为 `TOOL_MANIFEST` 中的已知 MCP tool。
///
/// 被 `expand_tool_filter_item` 调用，用于拒绝未知的 filter 条目。
fn is_known_tool(name: &str) -> bool {
    TOOL_MANIFEST.iter().any(|tool| tool.name == name)
}

/// 判断给定名称是否为已知 tool group（含特殊组 `all`）。
///
/// 被 `expand_tool_filter_item` 调用，用于校验 `@group` 形式的 filter 条目。
fn is_known_group(name: &str) -> bool {
    name == "all" || TOOL_MANIFEST.iter().any(|tool| tool.groups.contains(&name))
}

/// 将单个 filter 条目展开进工具集合：`@group` 展开为该组全部 tool，其余按 tool 名收录。
///
/// 由 `compile_tool_filter` 逐条调用；未知 tool 名或 group 返回 `Error::Config`（fail-closed）。
fn expand_tool_filter_item(item: &str, tools: &mut BTreeSet<String>) -> Result<()> {
    let normalized = item.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return Ok(());
    }

    if let Some(group) = normalized.strip_prefix('@') {
        if !is_known_group(group) {
            return Err(Error::Config {
                message: format!("unknown tool group '@{group}' in tool filter"),
            });
        }
        for tool in TOOL_MANIFEST {
            if group == "all" || tool.groups.contains(&group) {
                tools.insert(tool.name.to_string());
            }
        }
        return Ok(());
    }

    if !is_known_tool(&normalized) {
        return Err(Error::Config {
            message: format!("unknown tool '{normalized}' in tool filter"),
        });
    }
    tools.insert(normalized);
    Ok(())
}

/// 把 `ToolFilter` 配置编译为 `CompiledToolFilter`（展开 group 并校验每个条目）。
///
/// 由 `SecurityPolicy::compile` 在构造 policy 时调用。
fn compile_tool_filter(filter: &ToolFilter) -> Result<CompiledToolFilter> {
    let mut tools = BTreeSet::new();
    for item in &filter.items {
        expand_tool_filter_item(item, &mut tools)?;
    }
    Ok(CompiledToolFilter {
        mode: filter.mode,
        tools,
    })
}

/// 将逗号分隔的 `TMUX_MCP_TOOLS` 条目串切分、去空白并丢弃空项。
///
/// 仅被 `tool_filter_from_env` 使用。
fn parse_tool_filter_items(items: &str) -> Vec<String> {
    items
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

/// 从 `TMUX_MCP_TOOLS` 环境变量解析 tool filter（`allow:` / `deny:` 前缀，缺省 deny）。
///
/// 由 `SecurityPolicy::from_config_with_env` 调用以覆盖 config.toml 中的 `[security.tools]`；
/// 环境变量未设置或为空白时返回 `None`（不覆盖）。
fn tool_filter_from_env() -> Result<Option<ToolFilter>> {
    let value = match std::env::var(TOOLS_ENV_VAR) {
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => return Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => {
            return Err(Error::Config {
                message: format!("{TOOLS_ENV_VAR} must be valid UTF-8"),
            });
        }
    };

    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    let (mode, items) = match trimmed.split_once(':') {
        Some((mode, items)) if mode.eq_ignore_ascii_case("allow") => (ToolFilterMode::Allow, items),
        Some((mode, items)) if mode.eq_ignore_ascii_case("deny") => (ToolFilterMode::Deny, items),
        Some((mode, _)) => {
            return Err(Error::Config {
                message: format!(
                    "invalid {TOOLS_ENV_VAR} mode '{mode}', expected 'allow:' or 'deny:'"
                ),
            });
        }
        None => (ToolFilterMode::Deny, trimmed),
    };

    Ok(Some(ToolFilter {
        mode,
        items: parse_tool_filter_items(items),
    }))
}

/// Mode for applying regex-based command filters.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CommandFilterMode {
    /// Do not apply any command filtering.
    #[default]
    Off,
    /// Allow only commands that match at least one pattern.
    Allowlist,
    /// Deny commands that match any pattern.
    Denylist,
}

/// `[shell]` section: default dialect for tracked-command marker wrapping.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ShellConfig {
    /// One of `bash`, `zsh`, or `fish` (CLI `--shell-type` wins when unset).
    #[serde(rename = "type")]
    pub shell_type: Option<String>,
}

/// `[ssh]` section: optional remote tmux control via OpenSSH.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SshConfig {
    /// Connection string accepted by `parse_ssh_args` (for example `user@host`).
    #[serde(default)]
    pub remote: Option<String>,
}

/// `[search]` section: when paste-buffer scans spill from memory to temp files.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchConfig {
    /// Buffer size above which search streams `show-buffer` to a temp file first.
    #[serde(default = "default_streaming_threshold_bytes")]
    pub streaming_threshold_bytes: u64,
}

/// `SearchConfig::streaming_threshold_bytes` 的 serde 默认值（256 KiB）。
fn default_streaming_threshold_bytes() -> u64 {
    262_144
}

/// 返回默认的 `SearchConfig`，流式阈值取 `default_streaming_threshold_bytes`。
impl Default for SearchConfig {
    /// 构造流式阈值取 serde 默认值（256 KiB）的 `SearchConfig`。
    fn default() -> Self {
        Self {
            streaming_threshold_bytes: default_streaming_threshold_bytes(),
        }
    }
}

/// Regex-based command filtering configuration for `execute-command` statements.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct CommandFilter {
    #[serde(default)]
    pub mode: CommandFilterMode,
    /// Rust regex patterns applied per split shell statement (not the raw line alone).
    #[serde(default)]
    pub patterns: Vec<String>,
}

/// `[security.managed_terminals]`: opt-in process-owned desktop terminals.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedTerminalConfig {
    /// Explicit opt-in, required even when the security master switch is off.
    #[serde(default)]
    pub enabled: bool,
    /// Maximum starting/active terminals per MCP process (default 8; valid 1..=128).
    /// The bound is validated when compiling policy, even if this feature is disabled.
    #[serde(default = "default_managed_terminal_max_active")]
    pub max_active: usize,
}

/// `ManagedTerminalConfig::max_active` 的 serde 默认值（8）。
fn default_managed_terminal_max_active() -> usize {
    8
}

/// 返回默认配置：未启用 managed-terminal，配额取 `default_managed_terminal_max_active`。
impl Default for ManagedTerminalConfig {
    /// 构造未启用、配额为 8 的 `ManagedTerminalConfig`。
    fn default() -> Self {
        Self {
            enabled: false,
            max_active: default_managed_terminal_max_active(),
        }
    }
}

/// `[security]` section of config.toml: capability flags, target allowlists, filters.
///
/// When `enabled` is false, enforcement methods short-circuit to allow, except
/// managed-terminal tools still require their explicit feature opt-in. Optional
/// allowlists (`None`) mean unrestricted for that dimension; `Some(empty)` denies all.
/// Capability flags and the tool filter both apply when enforcement is enabled.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecurityConfig {
    /// Master switch; when false checks allow except the managed-terminal opt-in.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Gates command execution, result retrieval, and queue clearing.
    #[serde(default = "default_true")]
    pub allow_execute_command: bool,
    /// Gates `rawMode` on `execute-command` (tracked wrappers skipped).
    #[serde(default = "default_true")]
    pub allow_raw_mode: bool,
    /// Gates interactive and special-key injection tools (`send-keys`, `paste-text`, …).
    #[serde(default = "default_true")]
    pub allow_send_keys: bool,
    /// Gates `kill-session` / `kill-window` / `kill-pane` / `detach-client` / `close-terminal`.
    #[serde(default = "default_true")]
    pub allow_kill: bool,
    /// Gates `create-session`, `create-window`, and `create-terminal`.
    #[serde(default = "default_true")]
    pub allow_create: bool,
    /// Gates `split-pane`.
    #[serde(default = "default_true")]
    pub allow_split: bool,
    /// Gates `rename-session` / `rename-window` / `rename-pane`.
    #[serde(default = "default_true")]
    pub allow_rename: bool,
    /// Gates focus/layout tools (`select-*`, `resize-pane`, `join-pane`, …).
    #[serde(default = "default_true")]
    pub allow_move: bool,
    /// Gates `capture-pane` and all paste-buffer read/write/search tools.
    #[serde(default = "default_true")]
    pub allow_capture: bool,
    /// Gates inventory tools (`list-*`, `find-session`, `socket-for-path`, …).
    #[serde(default = "default_true")]
    pub allow_list: bool,
    /// `None` = unrestricted; `Some([])` denies every socket.
    #[serde(default)]
    pub allowed_sockets: Option<Vec<String>>,
    /// Match by session id or session name when present.
    #[serde(default)]
    pub allowed_sessions: Option<Vec<String>>,
    /// Exact pane id allowlist (`%N`); `None` unrestricted, `Some([])` denies all.
    #[serde(default)]
    pub allowed_panes: Option<Vec<String>>,
    /// Absolute dirs for buffer save/load; unset uses the process temp sandbox.
    #[serde(default)]
    pub allowed_buffer_paths: Option<Vec<String>>,
    /// Regex allow/deny applied per split shell statement on `execute-command`.
    #[serde(default)]
    pub command_filter: CommandFilter,
    /// Fine-grained tool name/group surface filter (`@read`, `execute-command`, …).
    #[serde(default)]
    pub tools: ToolFilter,
    /// Explicit opt-in and per-process quota for managed desktop terminals.
    #[serde(default)]
    pub managed_terminals: ManagedTerminalConfig,
}

/// serde 默认值辅助函数：所有 capability flag 均缺省为 `true`（默认放行）。
fn default_true() -> bool {
    true
}

/// 返回默认的 `SecurityConfig`：全部开关开启、允许列表均为 `None`（不限制）。
impl Default for SecurityConfig {
    /// 构造全放行、无任何 allowlist 约束的 `SecurityConfig`。
    fn default() -> Self {
        Self {
            enabled: true,
            allow_execute_command: true,
            allow_raw_mode: true,
            allow_send_keys: true,
            allow_kill: true,
            allow_create: true,
            allow_split: true,
            allow_rename: true,
            allow_move: true,
            allow_capture: true,
            allow_list: true,
            allowed_sockets: None,
            allowed_sessions: None,
            allowed_panes: None,
            allowed_buffer_paths: None,
            command_filter: CommandFilter::default(),
            tools: ToolFilter::default(),
            managed_terminals: ManagedTerminalConfig::default(),
        }
    }
}

/// Full config.toml schema (shell, ssh, security, tracking, search sections).
///
/// Unknown keys are rejected so typos fail closed at load time rather than
/// silently disabling policy or tracking budgets.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ConfigFile {
    /// Default shell dialect for tracked-command wrappers.
    #[serde(default)]
    pub shell: ShellConfig,
    /// Optional remote tmux via OpenSSH (`TMUX_MCP_SSH` / CLI can override).
    #[serde(default)]
    pub ssh: SshConfig,
    /// Capability flags, allowlists, and command/tool filters.
    #[serde(default)]
    pub security: SecurityConfig,
    /// Capture, retention, and side-channel deadline budgets.
    #[serde(default)]
    pub tracking: TrackingConfig,
    /// When paste-buffer search spills large buffers to temp files.
    #[serde(default)]
    pub search: SearchConfig,
}

/// Compiled runtime enforcer for tool, target, path, and command policy checks.
#[derive(Debug, Clone)]
pub struct SecurityPolicy {
    config: SecurityConfig,
    compiled_patterns: Vec<Regex>,
    tool_filter: CompiledToolFilter,
}

impl Default for SecurityPolicy {
    /// 由 `SecurityConfig::default()` 编译出的默认放行 policy。
    fn default() -> Self {
        Self::from_config(SecurityConfig::default()).expect("default security policy")
    }
}

impl SecurityPolicy {
    /// Compile a policy from a deserialized `SecurityConfig` (no env overlay).
    pub fn from_config(config: SecurityConfig) -> Result<Self> {
        Self::compile(config)
    }

    /// Compile a policy, letting `TMUX_MCP_TOOLS` override the tool filter when set.
    pub fn from_config_with_env(mut config: SecurityConfig) -> Result<Self> {
        if let Some(filter) = tool_filter_from_env()? {
            config.tools = filter;
        }
        Self::compile(config)
    }

    /// Default-permissive capability flags with optional `TMUX_MCP_TOOLS` overlay.
    pub fn default_with_env() -> Result<Self> {
        Self::from_config_with_env(SecurityConfig::default())
    }

    /// Load `config.toml`, take the `[security]` section, and apply env overlays.
    pub fn load(path: &Path) -> Result<Self> {
        let content = std::fs::read_to_string(path).map_err(|e| Error::Config {
            message: format!("failed to read config file: {e}"),
        })?;

        let config_file: ConfigFile = toml::from_str(&content).map_err(|e| Error::Config {
            message: format!("failed to parse config file: {e}"),
        })?;

        Self::from_config_with_env(config_file.security)
    }

    /// Managed-terminal opt-in and validated per-process quota.
    pub fn managed_terminal_config(&self) -> &ManagedTerminalConfig {
        &self.config.managed_terminals
    }

    /// 编译期校验与预编译：检查 managed-terminal 配额、编译 command_filter regex、
    /// 展开 tool filter。
    ///
    /// 由 `from_config` / `from_config_with_env` 共同调用；无效 regex 或未知 filter
    /// 条目在此处以 `Error::Config` fail-closed。
    fn compile(config: SecurityConfig) -> Result<Self> {
        if !(1..=MAX_MANAGED_TERMINALS).contains(&config.managed_terminals.max_active) {
            return Err(Error::Config {
                message: format!(
                    "security.managed_terminals.max_active must be between 1 and {MAX_MANAGED_TERMINALS}"
                ),
            });
        }

        let compiled_patterns = config
            .command_filter
            .patterns
            .iter()
            .map(|p| Regex::new(p))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| Error::Config {
                message: format!("invalid regex pattern: {e}"),
            })?;
        let tool_filter = compile_tool_filter(&config.tools)?;

        Ok(Self {
            config,
            compiled_patterns,
            tool_filter,
        })
    }

    /// Validate whether a tool is allowed under the current policy.
    pub fn check_tool(&self, tool_name: &str) -> Result<()> {
        if matches!(
            tool_name,
            "create-terminal" | "list-terminals" | "close-terminal"
        ) && !self.config.managed_terminals.enabled
        {
            return Err(Error::PolicyDenied {
                message: "managed terminal tools require security.managed_terminals.enabled = true"
                    .to_string(),
            });
        }

        if !self.config.enabled {
            return Ok(());
        }

        let allowed = match tool_name {
            "execute-command" | "get-command-result" | "clear-command-queue" => {
                self.config.allow_execute_command
            }
            "send-keys" | "send-hex" | "paste-text" | "send-cancel" | "send-eof"
            | "send-escape" | "send-enter" | "send-tab" | "send-backspace" | "send-up"
            | "send-down" | "send-left" | "send-right" | "send-page-up" | "send-page-down"
            | "send-home" | "send-end" => self.config.allow_send_keys,
            "kill-session" | "kill-window" | "kill-pane" | "detach-client" | "close-terminal" => {
                self.config.allow_kill
            }
            "create-session" | "create-window" | "create-terminal" => self.config.allow_create,
            "split-pane" => self.config.allow_split,
            "rename-session" | "rename-window" | "rename-pane" => self.config.allow_rename,
            "move-window"
            | "select-window"
            | "select-pane"
            | "resize-pane"
            | "zoom-pane"
            | "select-layout"
            | "join-pane"
            | "break-pane"
            | "swap-pane"
            | "set-synchronize-panes" => self.config.allow_move,
            "capture-pane" | "show-buffer" | "save-buffer" | "load-buffer" | "delete-buffer"
            | "set-buffer" | "append-buffer" | "rename-buffer" | "search-buffer"
            | "subsearch-buffer" => self.config.allow_capture,
            "socket-for-path"
            | "list-terminals"
            | "list-sessions"
            | "list-windows"
            | "list-panes"
            | "find-session"
            | "get-current-session"
            | "list-clients"
            | "list-buffers" => self.config.allow_list,
            _ => true,
        };

        if !allowed {
            return Err(Error::PolicyDenied {
                message: format!("tool '{tool_name}' is not allowed by security policy"),
            });
        }

        if !self.check_tool_filter(tool_name) {
            return Err(Error::PolicyDenied {
                message: format!("tool '{tool_name}' is not allowed by configured tool filter"),
            });
        }

        Ok(())
    }

    /// 按编译后的 `CompiledToolFilter`（allow/deny 模式）判断单个 tool 是否放行。
    ///
    /// 仅被 `check_tool` 在 capability 检查通过后调用； managed-terminal 工具的
    /// 开关检查不在此处。
    fn check_tool_filter(&self, tool_name: &str) -> bool {
        match self.tool_filter.mode {
            ToolFilterMode::Deny => !self.tool_filter.tools.contains(tool_name),
            ToolFilterMode::Allow => self.tool_filter.tools.contains(tool_name),
        }
    }

    /// 对单条 shell statement 应用已编译的 allowlist/denylist regex。
    ///
    /// 由 `check_command` 对每条切分出的 statement 调用；`CommandFilterMode::Off`
    /// 时直接放行。
    fn check_command_line(&self, command: &str) -> Result<()> {
        match self.config.command_filter.mode {
            CommandFilterMode::Off => Ok(()),
            CommandFilterMode::Allowlist => {
                let matches = self.compiled_patterns.iter().any(|re| re.is_match(command));
                if matches {
                    Ok(())
                } else {
                    Err(Error::PolicyDenied {
                        message: format!("command '{command}' is not in the allowlist"),
                    })
                }
            }
            CommandFilterMode::Denylist => {
                let matches = self.compiled_patterns.iter().any(|re| re.is_match(command));
                if matches {
                    Err(Error::PolicyDenied {
                        message: format!("command '{command}' is in the denylist"),
                    })
                } else {
                    Ok(())
                }
            }
        }
    }

    /// Validate command text against allow/deny patterns.
    ///
    /// The executed command is interpolated unquoted into a shell line, so the
    /// shell would run every statement separated by `;`, `|`, `&` (and inside
    /// command substitutions `$(...)`/`` `...` ``). Validating the raw line as a
    /// single regex match would let an allowed prefix smuggle extra statements
    /// past the filter, so split the command into the statements the shell would
    /// actually execute and check each one.
    pub fn check_command(&self, command: &str) -> Result<()> {
        if !self.config.enabled {
            return Ok(());
        }

        if matches!(self.config.command_filter.mode, CommandFilterMode::Off) {
            return Ok(());
        }

        reject_unsupported_shell_filter_syntax(command)?;

        let mut statements = Vec::new();
        collect_shell_statements(command, &mut statements);

        if statements.is_empty() {
            return self.check_command_line(command.trim());
        }

        for statement in &statements {
            self.check_command_line(statement)?;
        }
        Ok(())
    }

    /// Validate a socket path against the allowed sockets list.
    pub fn check_socket(&self, socket: Option<&str>) -> Result<()> {
        if !self.config.enabled {
            return Ok(());
        }

        match &self.config.allowed_sockets {
            None => Ok(()),
            Some(allowed) => match socket {
                None => Err(Error::PolicyDenied {
                    message: "effective socket is not in allowed sockets list".to_string(),
                }),
                Some(socket) => {
                    if allowed.iter().any(|s| s == socket) {
                        Ok(())
                    } else {
                        Err(Error::PolicyDenied {
                            message: format!("socket '{socket}' is not in allowed sockets list"),
                        })
                    }
                }
            },
        }
    }

    /// Validate a session id against the allowed sessions list.
    pub fn check_session(&self, session: &str) -> Result<()> {
        self.check_session_identity(session, None)
    }

    /// Validate a session id/name pair against the allowed sessions list.
    pub fn check_session_identity(
        &self,
        session_id: &str,
        session_name: Option<&str>,
    ) -> Result<()> {
        if !self.config.enabled {
            return Ok(());
        }

        match &self.config.allowed_sessions {
            None => Ok(()),
            Some(allowed) => {
                if allowed
                    .iter()
                    .any(|s| s == session_id || session_name.is_some_and(|name| s == name))
                {
                    Ok(())
                } else {
                    let target = format!("session '{session_id}'");
                    let detail = session_name
                        .map(|name| format!(" (name '{name}')"))
                        .unwrap_or_default();
                    Err(Error::PolicyDenied {
                        message: format!("{target} is not in allowed sessions list{detail}"),
                    })
                }
            }
        }
    }

    /// Validate a pane id against the allowed panes list.
    pub fn check_pane(&self, pane_id: &str) -> Result<()> {
        if !self.config.enabled {
            return Ok(());
        }

        match &self.config.allowed_panes {
            None => Ok(()),
            Some(allowed) => {
                if allowed.iter().any(|p| p == pane_id) {
                    Ok(())
                } else {
                    Err(Error::PolicyDenied {
                        message: format!("pane '{pane_id}' is not in allowed panes list"),
                    })
                }
            }
        }
    }

    /// Validate that raw mode is permitted by policy.
    pub fn check_raw_mode(&self) -> Result<()> {
        if !self.config.enabled {
            return Ok(());
        }

        if self.config.allow_raw_mode {
            Ok(())
        } else {
            Err(Error::PolicyDenied {
                message: "raw mode is not allowed by security policy".to_string(),
            })
        }
    }

    /// Returns true if session allowlist enforcement is configured.
    pub fn has_session_allowlist(&self) -> bool {
        self.config.allowed_sessions.is_some()
    }

    /// Returns true if pane allowlist enforcement is configured.
    pub fn has_pane_allowlist(&self) -> bool {
        self.config.allowed_panes.is_some()
    }

    /// Validate a local buffer *source* path (must already exist) and return the
    /// canonical path to pass to tmux.
    ///
    /// Rejects `..` traversal. With no `allowed_buffer_paths`, only relative paths
    /// under the process temp sandbox are accepted.
    pub fn resolve_local_buffer_path(&self, path: &str) -> Result<String> {
        if !self.config.enabled {
            return Ok(path.to_string());
        }

        let path_obj = Path::new(path);
        if path_has_parent_traversal(path_obj) {
            return Err(Error::PolicyDenied {
                message: format!("buffer path '{path}' contains parent directory traversal ('..')"),
            });
        }

        match &self.config.allowed_buffer_paths {
            None => {
                if path_obj.is_absolute() {
                    return Err(Error::PolicyDenied {
                        message: format!(
                            "buffer path '{path}' must be relative when no allowed_buffer_paths are configured"
                        ),
                    });
                }

                let default_dir = default_buffer_dir();
                let candidate = default_dir.join(path_obj);
                canonical_buffer_path_under_dirs(path, &candidate, &[default_dir])
            }
            Some(allowed_dirs) => {
                let allowed_dirs = allowed_dirs.iter().map(PathBuf::from).collect::<Vec<_>>();
                canonical_buffer_path_under_dirs(path, path_obj, &allowed_dirs)
            }
        }
    }

    /// Validate a local buffer *destination* path (may not exist yet) and return
    /// the path to pass to tmux, creating the default sandbox dir when needed.
    pub fn resolve_local_buffer_destination_path(&self, path: &str) -> Result<String> {
        if !self.config.enabled {
            return Ok(path.to_string());
        }

        let path_obj = Path::new(path);
        if path_has_parent_traversal(path_obj) {
            return Err(Error::PolicyDenied {
                message: format!("buffer path '{path}' contains parent directory traversal ('..')"),
            });
        }

        match &self.config.allowed_buffer_paths {
            None => {
                if path_obj.is_absolute() {
                    return Err(Error::PolicyDenied {
                        message: format!(
                            "buffer path '{path}' must be relative when no allowed_buffer_paths are configured"
                        ),
                    });
                }

                let default_dir = default_buffer_dir();
                std::fs::create_dir_all(&default_dir).map_err(|e| Error::PolicyDenied {
                    message: format!("default buffer path is not accessible: {e}"),
                })?;
                let candidate = default_dir.join(path_obj);
                writable_buffer_path_under_dirs(path, &candidate, &[default_dir])
            }
            Some(allowed_dirs) => {
                let allowed_dirs = allowed_dirs.iter().map(PathBuf::from).collect::<Vec<_>>();
                writable_buffer_path_under_dirs(path, path_obj, &allowed_dirs)
            }
        }
    }

    /// Validate a remotely canonicalized buffer path and return the path to pass to remote tmux.
    pub fn resolve_remote_buffer_path(
        &self,
        path: &str,
        canonical_path: &str,
        canonical_allowed_dirs: &[String],
    ) -> Result<String> {
        if !self.config.enabled {
            return Ok(path.to_string());
        }

        let path_obj = Path::new(path);
        if path_has_parent_traversal(path_obj) {
            return Err(Error::PolicyDenied {
                message: format!("buffer path '{path}' contains parent directory traversal ('..')"),
            });
        }

        if self.config.allowed_buffer_paths.is_none() && path_obj.is_absolute() {
            return Err(Error::PolicyDenied {
                message: format!(
                    "buffer path '{path}' must be relative when no allowed_buffer_paths are configured"
                ),
            });
        }

        let allowed = canonical_allowed_dirs
            .iter()
            .any(|dir| remote_path_is_under_allowed_dir(canonical_path, dir));

        if allowed {
            Ok(canonical_path.to_string())
        } else {
            Err(Error::PolicyDenied {
                message: format!("buffer path '{path}' is not under allowed buffer paths"),
            })
        }
    }

    /// Remote dirs that must pass SSH path checks when validating buffer paths.
    pub fn remote_buffer_allowlist_candidates(&self) -> Vec<String> {
        match &self.config.allowed_buffer_paths {
            Some(paths) => paths.clone(),
            None => vec![default_remote_buffer_dir()],
        }
    }

    /// True when policy is on and buffer IO defaults to the temp sandbox directory.
    pub fn uses_default_buffer_dir(&self) -> bool {
        self.config.enabled && self.config.allowed_buffer_paths.is_none()
    }

    /// Map a caller buffer path into a remote candidate before SSH realpath.
    pub fn remote_buffer_path_candidate(&self, path: &str) -> Result<String> {
        if !self.config.enabled {
            return Ok(path.to_string());
        }

        let path_obj = Path::new(path);
        if path_has_parent_traversal(path_obj) {
            return Err(Error::PolicyDenied {
                message: format!("buffer path '{path}' contains parent directory traversal ('..')"),
            });
        }

        if self.config.allowed_buffer_paths.is_some() {
            return Ok(path.to_string());
        }

        if path_obj.is_absolute() {
            return Err(Error::PolicyDenied {
                message: format!(
                    "buffer path '{path}' must be relative when no allowed_buffer_paths are configured"
                ),
            });
        }

        Ok(format!(
            "{}/{}",
            default_remote_buffer_dir().trim_end_matches('/'),
            path
        ))
    }

    /// Split a remote buffer path into parent directory and filename for staged writes.
    pub fn remote_buffer_destination_path_candidate(&self, path: &str) -> Result<(String, String)> {
        let candidate = self.remote_buffer_path_candidate(path)?;
        let candidate_path = Path::new(&candidate);
        let filename = candidate_path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .ok_or_else(|| Error::PolicyDenied {
                message: format!("buffer path '{path}' must include a file name"),
            })?
            .to_string();
        let parent = candidate_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .ok_or_else(|| Error::PolicyDenied {
                message: format!("buffer path '{path}' must include a parent directory"),
            })?
            .to_string_lossy()
            .into_owned();

        Ok((parent, filename))
    }

    /// Finalize a remote buffer write path after the parent has been canonicalized over SSH.
    pub fn resolve_remote_buffer_destination_path(
        &self,
        path: &str,
        canonical_parent: &str,
        filename: &str,
        canonical_allowed_dirs: &[String],
    ) -> Result<String> {
        if !self.config.enabled {
            return Ok(path.to_string());
        }

        let path_obj = Path::new(path);
        if path_has_parent_traversal(path_obj) {
            return Err(Error::PolicyDenied {
                message: format!("buffer path '{path}' contains parent directory traversal ('..')"),
            });
        }

        if self.config.allowed_buffer_paths.is_none() && path_obj.is_absolute() {
            return Err(Error::PolicyDenied {
                message: format!(
                    "buffer path '{path}' must be relative when no allowed_buffer_paths are configured"
                ),
            });
        }

        let allowed = canonical_allowed_dirs
            .iter()
            .any(|dir| remote_path_is_under_allowed_dir(canonical_parent, dir));

        if allowed {
            Ok(format!(
                "{}/{}",
                canonical_parent.trim_end_matches('/'),
                filename
            ))
        } else {
            Err(Error::PolicyDenied {
                message: format!("buffer path '{path}' is not under allowed buffer paths"),
            })
        }
    }
}

/// Local default sandbox directory for buffer save/load when no allowlist is set.
pub fn default_buffer_dir() -> PathBuf {
    std::env::temp_dir().join(DEFAULT_BUFFER_DIR_NAME)
}

/// Remote default sandbox directory for buffer paths under SSH (`/tmp/...`).
pub fn default_remote_buffer_dir() -> String {
    format!("/tmp/{DEFAULT_BUFFER_DIR_NAME}")
}

/// 检测路径是否含 `..`（`ParentDir` 组件）。
///
/// 所有 buffer 路径检查（`resolve_local_buffer_path` 等四个 resolve 入口）都会
/// 先调用它直接拒绝 parent traversal。
fn path_has_parent_traversal(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
}

/// 将已存在的 buffer 源路径 canonicalize，并要求其落在某个 allowed dir 之内。
///
/// 由 `resolve_local_buffer_path`（load-buffer 源路径）与
/// `writable_buffer_path_under_dirs`（目标路径已存在时）调用，防止 symlink 逃逸出 sandbox。
fn canonical_buffer_path_under_dirs<P: AsRef<Path>>(
    original_path: &str,
    candidate: P,
    allowed_dirs: &[PathBuf],
) -> Result<String> {
    let canonical_path =
        std::fs::canonicalize(candidate.as_ref()).map_err(|e| Error::PolicyDenied {
            message: format!("buffer path '{original_path}' is not accessible: {e}"),
        })?;

    let allowed = allowed_dirs
        .iter()
        .any(|dir| path_is_under_allowed_dir(dir, &canonical_path));

    if allowed {
        Ok(canonical_path.to_string_lossy().into_owned())
    } else {
        Err(Error::PolicyDenied {
            message: format!("buffer path '{original_path}' is not under allowed buffer paths"),
        })
    }
}

/// 校验 buffer 目标路径（文件可尚不存在）并返回可写路径。
///
/// 目标已存在（含 symlink）时 canonicalize 整条路径防止逃逸；不存在时只
/// canonicalize 父目录再拼回文件名。由 `resolve_local_buffer_destination_path`
/// （save-buffer 目标）调用。
fn writable_buffer_path_under_dirs<P: AsRef<Path>>(
    original_path: &str,
    candidate: P,
    allowed_dirs: &[PathBuf],
) -> Result<String> {
    let candidate = candidate.as_ref();
    if candidate.as_os_str().is_empty() || candidate.file_name().is_none() {
        return Err(Error::PolicyDenied {
            message: format!("buffer path '{original_path}' must include a file name"),
        });
    }

    if std::fs::symlink_metadata(candidate).is_ok() {
        return canonical_buffer_path_under_dirs(original_path, candidate, allowed_dirs);
    }

    let parent = candidate.parent().unwrap_or_else(|| Path::new("."));
    let canonical_parent = std::fs::canonicalize(parent).map_err(|e| Error::PolicyDenied {
        message: format!("buffer path '{original_path}' parent is not accessible: {e}"),
    })?;

    let allowed = allowed_dirs
        .iter()
        .any(|dir| path_is_under_allowed_dir(dir, &canonical_parent));

    if allowed {
        Ok(canonical_parent
            .join(candidate.file_name().expect("checked file name"))
            .to_string_lossy()
            .into_owned())
    } else {
        Err(Error::PolicyDenied {
            message: format!("buffer path '{original_path}' is not under allowed buffer paths"),
        })
    }
}

/// 判断 canonical 化后的路径是否位于 allowed dir（同样 canonicalize）之内。
///
/// 由 `canonical_buffer_path_under_dirs` / `writable_buffer_path_under_dirs`
/// 逐个 allowed dir 调用；dir 无法 canonicalize 时视为不匹配。
fn path_is_under_allowed_dir(dir_path: &Path, canonical_path: &Path) -> bool {
    let canonical_dir = match std::fs::canonicalize(dir_path) {
        Ok(path) => path,
        Err(_) => return false,
    };

    canonical_path.starts_with(&canonical_dir)
}

/// 远端（SSH）版本的路径包含检查：按字符串判断 canonical path 是否在 canonical dir 内。
///
/// 与本地 `path_is_under_allowed_dir` 配合，供 `resolve_remote_buffer_path` /
/// `resolve_remote_buffer_destination_path` 验证远端 realpath 结果。
fn remote_path_is_under_allowed_dir(canonical_path: &str, canonical_dir: &str) -> bool {
    if canonical_path == canonical_dir {
        return true;
    }

    let dir = canonical_dir.trim_end_matches('/');
    canonical_path
        .strip_prefix(dir)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// 命令过滤前的语法预检：拒绝 `$'...'`（ANSI-C quoting）与 `shell -c` 包装。
///
/// 由 `check_command` 在切分 statements 之前调用——这两类语法会让 regex 匹配
/// 与实际执行内容脱节，因此 fail-closed 整体拒绝。
fn reject_unsupported_shell_filter_syntax(command: &str) -> Result<()> {
    if has_ansi_c_quote(command) {
        return Err(Error::PolicyDenied {
            message: "command filter rejects ANSI-C quoted strings ($'...')".to_string(),
        });
    }

    if has_shell_c_wrapper(command) {
        return Err(Error::PolicyDenied {
            message: "command filter rejects shell -c wrappers".to_string(),
        });
    }

    Ok(())
}

/// 检测命令是否含 `$'...'`（ANSI-C quoting）。
///
/// 引号状态感知（跳过单/双引号字面量与反斜杠转义），供
/// `reject_unsupported_shell_filter_syntax` 调用。
fn has_ansi_c_quote(input: &str) -> bool {
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut in_single = false;
    let mut in_double = false;

    while i < chars.len() {
        match chars[i] {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '\\' if !in_single => {
                i += 1;
            }
            '$' if !in_single && !in_double && i + 1 < chars.len() && chars[i + 1] == '\'' => {
                return true;
            }
            _ => {}
        }
        i += 1;
    }

    false
}

/// 检测是否有任一 statement 通过 `sh`/`bash` 等 shell 的 `-c` 选项执行内嵌脚本。
///
/// 切分 statements 后逐条用 `shell_words::split` 分词，再经
/// `shell_command_index` 定位 shell 命令并由 `shell_args_include_c_option`
/// 检查选项；供 `reject_unsupported_shell_filter_syntax` 调用。
fn has_shell_c_wrapper(command: &str) -> bool {
    let mut statements = Vec::new();
    collect_shell_statements(command, &mut statements);
    if statements.is_empty() {
        statements.push(command.trim().to_string());
    }

    statements.iter().any(|statement| {
        let Ok(args) = shell_words::split(statement) else {
            return false;
        };
        let Some(shell_idx) = shell_command_index(&args) else {
            return false;
        };
        shell_args_include_c_option(&args[shell_idx + 1..])
    })
}

/// 在分词后的参数列表中定位 shell 命令（`sh`/`bash`/...）的下标。
///
/// 跳过 `env VAR=x ...` 与 `command ...` 前缀（含各自选项）后返回 shell 的
/// 位置；未找到返回 `None`。供 `has_shell_c_wrapper` 使用。
fn shell_command_index(args: &[String]) -> Option<usize> {
    let mut idx = 0;
    while idx < args.len() {
        let arg = &args[idx];
        if is_shell_command(arg) {
            return Some(idx);
        }

        match command_basename(arg) {
            "env" => {
                idx += 1;
                while idx < args.len() {
                    let arg = &args[idx];
                    if arg == "--" {
                        idx += 1;
                        break;
                    }
                    if arg.contains('=') {
                        idx += 1;
                        continue;
                    }
                    if !arg.starts_with('-') {
                        break;
                    }
                    idx += env_option_arity(arg) + 1;
                }
            }
            "command" => {
                idx += 1;
                while idx < args.len() {
                    let arg = &args[idx];
                    if arg == "--" {
                        idx += 1;
                        break;
                    }
                    if !arg.starts_with('-') {
                        break;
                    }
                    idx += 1;
                }
            }
            _ => return None,
        }
    }
    None
}

/// 返回 `env` 命令带参数选项（`-u`/`-C`/`-S` 等）的参数个数，用于前缀跳过。
///
/// 仅被 `shell_command_index` 使用。
fn env_option_arity(arg: &str) -> usize {
    match arg {
        "-u" | "--unset" | "-C" | "--chdir" | "-S" | "--split-string" => 1,
        _ => 0,
    }
}

/// 检查 shell 命令的选项区是否含 `-c`（含合并短选项如 `-lc`）。
///
/// 遇到 `--`、非选项参数或带参数选项时终止；由 `has_shell_c_wrapper` 调用。
fn shell_args_include_c_option(args: &[String]) -> bool {
    let mut idx = 0;
    while idx < args.len() {
        let arg = &args[idx];
        if arg == "--" {
            return false;
        }
        if !arg.starts_with('-') {
            return false;
        }
        if arg.chars().skip(1).any(|ch| ch == 'c') {
            return true;
        }
        idx += shell_option_arity(arg) + 1;
    }
    false
}

/// 返回 shell 带参数选项（`-O`/`+O`/`-o`/`+o`）的参数个数。
///
/// 仅被 `shell_args_include_c_option` 用于跳过带参数的选项。
fn shell_option_arity(arg: &str) -> usize {
    match arg {
        "-O" | "+O" | "-o" | "+o" => 1,
        _ => 0,
    }
}

/// 判断给定词是否为常见 POSIX shell 命令名（按 basename 匹配 `sh`、`bash`、`zsh` 等）。
///
/// 由 `shell_command_index` 调用。
fn is_shell_command(command: &str) -> bool {
    matches!(
        command_basename(command),
        "sh" | "bash" | "zsh" | "fish" | "dash" | "ksh"
    )
}

/// 去掉路径部分返回最后一个 `/` 之后的 basename。
///
/// 由 `shell_command_index` / `is_shell_command` 使用以匹配 `/bin/bash` 之类的绝对路径。
fn command_basename(command: &str) -> &str {
    command.rsplit('/').next().unwrap_or(command)
}

/// Append a trimmed, non-empty statement to the output list.
fn flush_statement(current: &mut String, out: &mut Vec<String>) {
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_string());
    }
    current.clear();
}

/// 在 `find_matching_paren` / `find_matching_brace` 的括号扫描中定位匹配的右括号。
///
/// 从 `start` 起扫描，quote-aware（单引号字面、双引号内不计数、反斜杠转义跳过），
/// 深度归零处即匹配位置；未找到则返回切片末尾。
fn find_matching_paren(chars: &[char], start: usize) -> usize {
    let mut depth = 1usize;
    let mut j = start;
    let mut in_single = false;
    let mut in_double = false;

    while j < chars.len() {
        match chars[j] {
            '\'' if !in_double => {
                in_single = !in_single;
            }
            '"' if !in_single => {
                in_double = !in_double;
            }
            '\\' if !in_single => {
                j += 2;
                continue;
            }
            '(' if !in_single && !in_double => {
                depth += 1;
            }
            ')' if !in_single && !in_double => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        j += 1;
    }

    j
}

/// `find_matching_paren` 的花括号版本：为 brace group `{ ...; }` 定位匹配的 `}`。
fn find_matching_brace(chars: &[char], start: usize) -> usize {
    let mut depth = 1usize;
    let mut j = start;
    let mut in_single = false;
    let mut in_double = false;

    while j < chars.len() {
        match chars[j] {
            '\'' if !in_double => {
                in_single = !in_single;
            }
            '"' if !in_single => {
                in_double = !in_double;
            }
            '\\' if !in_single => {
                j += 2;
                continue;
            }
            '{' if !in_single && !in_double => {
                depth += 1;
            }
            '}' if !in_single && !in_double => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        j += 1;
    }

    j
}

/// 判断位置 `index` 处的 `{` 是否开启 brace group（而非 `${...}` 或字面量）。
///
/// 前一字符为 `$`（参数展开）时返回 false；向前跳过空白后须命中 `;`、`|`、
/// `&`、括号或行首才视为 group。由 `collect_shell_statements` 调用。
fn is_shell_group_open_brace(chars: &[char], index: usize) -> bool {
    if index > 0 && chars[index - 1] == '$' {
        return false;
    }

    let mut j = index;
    while j > 0 {
        j -= 1;
        if chars[j].is_whitespace() {
            continue;
        }
        return matches!(chars[j], ';' | '|' | '&' | '(' | ')');
    }

    true
}

/// Split a command into the individual shell statements the shell would run.
///
/// Separators are unquoted `;`, `|`, shell-control `&`, and newlines. Escapes
/// (`\;`) keep the next character literal so they are not treated as separators.
/// Single quotes are fully literal (no split/substitution). Inside double quotes,
/// separators do not split but command substitutions still run. Nested `$(...)`,
/// backticks, unquoted `<(...)`/`>(...)`, subshells, and brace groups are
/// extracted recursively; matching uses quote-aware paren/brace walkers so a
/// quoted closer cannot end the group early.
fn collect_shell_statements(input: &str, out: &mut Vec<String>) {
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;

    while i < chars.len() {
        let c = chars[i];

        if in_single {
            if c == '\'' {
                in_single = false;
            }
            current.push(c);
            i += 1;
            continue;
        }

        match c {
            '\'' if !in_double => {
                in_single = true;
                current.push(c);
                i += 1;
            }
            '"' => {
                in_double = !in_double;
                current.push(c);
                i += 1;
            }
            '\\' => {
                current.push(c);
                if i + 1 < chars.len() {
                    current.push(chars[i + 1]);
                    i += 2;
                } else {
                    i += 1;
                }
            }
            '`' => {
                let start = i + 1;
                let mut j = start;
                while j < chars.len() && chars[j] != '`' {
                    if chars[j] == '\\' {
                        j += 2;
                    } else {
                        j += 1;
                    }
                }
                let inner: String = chars[start..j.min(chars.len())].iter().collect();
                collect_shell_statements(&inner, out);
                i = j + 1;
            }
            '$' if i + 1 < chars.len() && chars[i + 1] == '(' => {
                let start = i + 2;
                let j = find_matching_paren(&chars, start);
                let inner: String = chars[start..j.min(chars.len())].iter().collect();
                collect_shell_statements(&inner, out);
                i = j + 1;
            }
            '<' | '>' if !in_double && i + 1 < chars.len() && chars[i + 1] == '(' => {
                let start = i + 2;
                let j = find_matching_paren(&chars, start);
                let inner: String = chars[start..j.min(chars.len())].iter().collect();
                collect_shell_statements(&inner, out);
                i = j + 1;
            }
            '(' if !in_double => {
                let start = i + 1;
                let j = find_matching_paren(&chars, start);
                let inner: String = chars[start..j.min(chars.len())].iter().collect();
                collect_shell_statements(&inner, out);
                i = j + 1;
            }
            '{' if !in_double && is_shell_group_open_brace(&chars, i) => {
                let start = i + 1;
                let j = find_matching_brace(&chars, start);
                let inner: String = chars[start..j.min(chars.len())].iter().collect();
                collect_shell_statements(&inner, out);
                i = j + 1;
            }
            ';' | '|' | '\n' | '\r' if !in_double => {
                flush_statement(&mut current, out);
                i += 1;
            }
            '&' if !in_double && is_shell_control_ampersand(&chars, i) => {
                flush_statement(&mut current, out);
                i += 1;
            }
            _ => {
                current.push(c);
                i += 1;
            }
        }
    }

    flush_statement(&mut current, out);
}

/// 判断位置 `index` 处的 `&` 是 shell 控制符（后台/AND）而非重定向（`>&`、`&>`）。
///
/// 由 `collect_shell_statements` 调用，避免把重定向 ampersand 误当 statement 分隔符。
fn is_shell_control_ampersand(chars: &[char], index: usize) -> bool {
    let prev = index.checked_sub(1).and_then(|idx| chars.get(idx)).copied();
    let next = chars.get(index + 1).copied();

    !matches!(prev, Some('>')) && !matches!(next, Some('>'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    const MANAGED_TERMINAL_TOOLS: [&str; 3] =
        ["create-terminal", "list-terminals", "close-terminal"];

    #[test]
    /// 验证 managed-terminal 配置默认值：空/部分 TOML 均得到 disabled 且配额 8。
    fn test_managed_terminal_config_defaults() {
        let default = ManagedTerminalConfig::default();
        assert!(!default.enabled);
        assert_eq!(default.max_active, 8);

        for source in ["", "[security]", "[security.managed_terminals]"] {
            let config: ConfigFile = toml::from_str(source).expect("parse default config");
            let policy = SecurityPolicy::from_config(config.security).expect("compile policy");
            assert!(!policy.managed_terminal_config().enabled);
            assert_eq!(policy.managed_terminal_config().max_active, 8);
        }

        let enabled: ConfigFile = toml::from_str("[security.managed_terminals]\nenabled = true")
            .expect("parse enabled config");
        assert!(enabled.security.managed_terminals.enabled);
        assert_eq!(enabled.security.managed_terminals.max_active, 8);

        let quota_only: ConfigFile =
            toml::from_str("[security.managed_terminals]\nmax_active = 16")
                .expect("parse quota-only config");
        assert!(!quota_only.security.managed_terminals.enabled);
        assert_eq!(quota_only.security.managed_terminals.max_active, 16);
    }

    #[test]
    /// 默认 policy 下 managed-terminal 工具被拒，而其余 TOOL_MANIFEST 工具仍放行。
    fn test_managed_terminal_tools_are_disabled_by_default() {
        let policy = SecurityPolicy::default();
        for tool in MANAGED_TERMINAL_TOOLS {
            assert!(policy.check_tool(tool).is_err(), "{tool} must be opt-in");
        }
        for tool in TOOL_MANIFEST {
            if !MANAGED_TERMINAL_TOOLS.contains(&tool.name) {
                assert!(
                    policy.check_tool(tool.name).is_ok(),
                    "legacy tool {} must remain allowed by default",
                    tool.name
                );
            }
        }
    }

    #[test]
    /// managed-terminal 工具要求显式 opt-in，`security.enabled = false` 也不能绕过。
    fn test_managed_terminal_tools_require_opt_in_even_with_security_disabled() {
        for enabled in [false, true] {
            let config = SecurityConfig {
                enabled,
                tools: ToolFilter {
                    mode: ToolFilterMode::Allow,
                    items: vec!["@all".to_string()],
                },
                ..Default::default()
            };
            let policy = SecurityPolicy::from_config(config).expect("compile policy");
            for tool in MANAGED_TERMINAL_TOOLS {
                assert!(matches!(
                    policy.check_tool(tool),
                    Err(Error::PolicyDenied { message })
                        if message.contains("security.managed_terminals.enabled")
                ));
            }
        }
    }

    #[test]
    /// opt-in 之外还须同时满足对应 capability flag 与 tool filter 才放行 managed-terminal 工具。
    fn test_managed_terminal_tools_require_capabilities_and_tool_filter() {
        for tool in MANAGED_TERMINAL_TOOLS {
            for capability_allowed in [false, true] {
                let filter_cases = [
                    (ToolFilterMode::Deny, Vec::new(), true),
                    (ToolFilterMode::Deny, vec![tool.to_string()], false),
                    (ToolFilterMode::Allow, Vec::new(), false),
                    (ToolFilterMode::Allow, vec![tool.to_string()], true),
                ];
                for (mode, items, filter_allowed) in filter_cases {
                    let config = SecurityConfig {
                        managed_terminals: ManagedTerminalConfig {
                            enabled: true,
                            ..Default::default()
                        },
                        allow_create: tool != "create-terminal" || capability_allowed,
                        allow_list: tool != "list-terminals" || capability_allowed,
                        allow_kill: tool != "close-terminal" || capability_allowed,
                        tools: ToolFilter { mode, items },
                        ..Default::default()
                    };
                    let policy = SecurityPolicy::from_config(config).expect("compile policy");
                    assert_eq!(
                        policy.check_tool(tool).is_ok(),
                        capability_allowed && filter_allowed,
                        "{tool}: capability={capability_allowed}, filter={filter_allowed}"
                    );
                }
            }
        }
    }

    #[test]
    /// 验证 `@create`/`@list`/`@read`/`@kill`/`@all` group 展开正确覆盖 managed-terminal 工具。
    fn test_managed_terminal_tool_groups() {
        let groups = [
            ("@create", vec!["create-terminal"], "create-session"),
            ("@list", vec!["list-terminals"], "list-sessions"),
            ("@read", vec!["list-terminals"], "capture-pane"),
            ("@kill", vec!["close-terminal"], "kill-session"),
            ("@all", MANAGED_TERMINAL_TOOLS.to_vec(), "execute-command"),
        ];
        for (group, members, legacy_member) in groups {
            for mode in [ToolFilterMode::Allow, ToolFilterMode::Deny] {
                let config = SecurityConfig {
                    managed_terminals: ManagedTerminalConfig {
                        enabled: true,
                        ..Default::default()
                    },
                    tools: ToolFilter {
                        mode,
                        items: vec![group.to_string()],
                    },
                    ..Default::default()
                };
                let policy = SecurityPolicy::from_config(config).expect("compile group filter");
                for tool in MANAGED_TERMINAL_TOOLS {
                    let expected = match mode {
                        ToolFilterMode::Allow => members.contains(&tool),
                        ToolFilterMode::Deny => !members.contains(&tool),
                    };
                    assert_eq!(
                        policy.check_tool(tool).is_ok(),
                        expected,
                        "{group} in {mode:?} mode for {tool}"
                    );
                }
                assert_eq!(
                    policy.check_tool(legacy_member).is_ok(),
                    mode == ToolFilterMode::Allow,
                    "{group} must retain legacy member {legacy_member}"
                );
            }
        }
    }

    #[test]
    /// `max_active` 越界（0、129、usize::MAX）时编译失败，边界值 1/8/128 可接受。
    fn test_managed_terminal_max_active_bounds() {
        for enabled in [false, true] {
            for managed_enabled in [false, true] {
                for max_active in [0, 129, usize::MAX] {
                    let config = SecurityConfig {
                        enabled,
                        managed_terminals: ManagedTerminalConfig {
                            enabled: managed_enabled,
                            max_active,
                        },
                        ..Default::default()
                    };
                    assert!(matches!(
                        SecurityPolicy::from_config(config),
                        Err(Error::Config { message })
                            if message.contains("security.managed_terminals.max_active")
                                && message.contains("1 and 128")
                    ));
                }
            }
        }

        for max_active in [1, 8, 128] {
            let config = SecurityConfig {
                managed_terminals: ManagedTerminalConfig {
                    enabled: true,
                    max_active,
                },
                ..Default::default()
            };
            let policy = SecurityPolicy::from_config(config).expect("valid quota");
            assert_eq!(policy.managed_terminal_config().max_active, max_active);
        }
    }

    #[test]
    /// 经 `SecurityPolicy::load` 读取 config.toml 时同样拒绝越界的 `max_active`。
    fn test_load_rejects_managed_terminal_max_active_out_of_bounds() {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("config.toml");
        for max_active in [0, 129] {
            let source = format!(
                "[security]\nenabled = false\n[security.managed_terminals]\nmax_active = {max_active}"
            );
            std::fs::write(&path, source).expect("write quota config");
            assert!(matches!(
                SecurityPolicy::load(&path),
                Err(Error::Config { message })
                    if message.contains("security.managed_terminals.max_active")
            ));
        }
    }

    #[test]
    /// managed-terminal opt-in 不会绕过 socket/session/pane allowlist 的目标限制。
    fn test_managed_terminal_opt_in_preserves_target_allowlists() {
        let config = SecurityConfig {
            managed_terminals: ManagedTerminalConfig {
                enabled: true,
                ..Default::default()
            },
            allowed_sockets: Some(Vec::new()),
            allowed_sessions: Some(vec!["work".to_string()]),
            allowed_panes: Some(vec!["%1".to_string()]),
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config.clone()).expect("compile policy");
        assert!(policy.check_tool("create-terminal").is_ok());
        assert!(policy.check_socket(None).is_err());
        assert!(policy.check_socket(Some("/tmp/managed/tmux.sock")).is_err());
        assert!(policy.check_session_identity("$0", Some("work")).is_ok());
        assert!(policy.check_session_identity("$0", Some("other")).is_err());
        assert!(policy.check_pane("%1").is_ok());
        assert!(policy.check_pane("%0").is_err());

        let policy = SecurityPolicy::from_config(SecurityConfig {
            allowed_sockets: Some(vec!["/tmp/exact.sock".to_string()]),
            ..config
        })
        .expect("compile exact socket policy");
        assert!(policy.check_socket(Some("/tmp/exact.sock")).is_ok());
        assert!(policy.check_socket(Some("/tmp/exact.sock/child")).is_err());
        assert!(policy.check_socket(Some("/tmp/exact.sock-other")).is_err());
    }

    #[test]
    /// 默认 policy（全开关、无 allowlist）放行工具、命令、session 与 pane。
    fn test_default_policy_allows_all() {
        let policy = SecurityPolicy::default();
        assert!(policy.check_tool("execute-command").is_ok());
        assert!(policy.check_tool("send-keys").is_ok());
        assert!(policy.check_tool("kill-session").is_ok());
        assert!(policy.check_command("rm -rf /").is_ok());
        assert!(policy.check_session("any-session").is_ok());
        assert!(policy.check_pane("%99").is_ok());
    }

    #[test]
    /// 各级配置 key 拼写错误均因 `deny_unknown_fields` 在解析期报 "unknown field"。
    fn config_rejects_unknown_fields() {
        let cases = [
            (
                "misspelled security allowlist key",
                r#"
                    [security]
                    allowed_session = ["work"]
                "#,
            ),
            (
                "misspelled nested command filter key",
                r#"
                    [security.command_filter]
                    moed = "denylist"
                "#,
            ),
            (
                "misspelled managed-terminal table",
                r#"
                    [security.managed_terminal]
                    enabled = true
                "#,
            ),
            (
                "misspelled managed-terminal enable key",
                r#"
                    [security.managed_terminals]
                    enable = true
                "#,
            ),
            (
                "unsupported managed-terminal camelCase quota key",
                r#"
                    [security.managed_terminals]
                    maxActive = 8
                "#,
            ),
            (
                "misspelled root security table",
                r#"
                    [secrity]
                    allowed_sessions = ["work"]
                "#,
            ),
        ];

        for (name, config) in cases {
            let err = toml::from_str::<ConfigFile>(config)
                .expect_err(&format!("{name} should fail to parse"));
            assert!(
                err.to_string().contains("unknown field"),
                "{name} should reject an unknown field, got: {err}"
            );
        }
    }

    #[test]
    /// 关闭 `allow_kill` 只拦截 kill 系工具，不影响 execute-command。
    fn test_tool_denial() {
        let config = SecurityConfig {
            enabled: true,
            allow_kill: false,
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_tool("kill-session").is_err());
        assert!(policy.check_tool("kill-window").is_err());
        assert!(policy.check_tool("kill-pane").is_err());
        assert!(policy.check_tool("execute-command").is_ok());
    }

    #[test]
    /// Allowlist 模式下仅匹配任一 pattern 的命令放行。
    fn test_command_allowlist() {
        let config = SecurityConfig {
            enabled: true,
            command_filter: CommandFilter {
                mode: CommandFilterMode::Allowlist,
                patterns: vec!["^git ".to_string(), "^ls".to_string()],
            },
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_command("git status").is_ok());
        assert!(policy.check_command("ls -la").is_ok());
        assert!(policy.check_command("rm -rf /").is_err());
    }

    #[test]
    /// Denylist 模式下匹配任一 pattern 的命令被拒，其余放行。
    fn test_command_denylist() {
        let config = SecurityConfig {
            enabled: true,
            command_filter: CommandFilter {
                mode: CommandFilterMode::Denylist,
                patterns: vec!["^rm ".to_string(), "^sudo".to_string()],
            },
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_command("git status").is_ok());
        assert!(policy.check_command("rm -rf /").is_err());
        assert!(policy.check_command("sudo apt install").is_err());
    }

    #[test]
    /// 多行命令逐行检查：任一行命中 denylist 即拒绝，空行不参与匹配。
    fn test_command_filter_checks_each_non_empty_line() {
        let config = SecurityConfig {
            enabled: true,
            command_filter: CommandFilter {
                mode: CommandFilterMode::Denylist,
                patterns: vec!["^rm ".to_string()],
            },
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_command("echo ok\nrm -rf /").is_err());
        assert!(policy.check_command("echo ok\r\nrm -rf /").is_err());
        assert!(policy.check_command("echo ok\n\nprintf done").is_ok());
    }

    #[test]
    /// Allowlist 模式同样要求每一行都命中 pattern。
    fn test_command_allowlist_checks_each_non_empty_line() {
        let config = SecurityConfig {
            enabled: true,
            command_filter: CommandFilter {
                mode: CommandFilterMode::Allowlist,
                patterns: vec!["^echo ".to_string(), "^printf ".to_string()],
            },
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_command("echo ok\nprintf done").is_ok());
        assert!(policy.check_command("echo ok\nrm -rf /").is_err());
    }

    #[test]
    /// 参数展开（`${VAR}`、`${VAR:-default}` 等）不破坏 allowlist 前缀匹配。
    fn test_command_allowlist_preserves_parameter_expansions() {
        let config = SecurityConfig {
            enabled: true,
            command_filter: CommandFilter {
                mode: CommandFilterMode::Allowlist,
                patterns: vec!["^echo ".to_string()],
            },
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_command("echo ${HOME}").is_ok());
        assert!(policy.check_command("echo ${HOME:-/tmp}").is_ok());
        assert!(policy
            .check_command("echo ${HOME/path/replacement}")
            .is_ok());
    }

    #[test]
    /// 链式语句（`;`、`|`、`&&`、`&`）、命令替换与 subshell/brace group 均被逐条过滤。
    fn test_command_filter_blocks_chained_statements() {
        let config = SecurityConfig {
            enabled: true,
            command_filter: CommandFilter {
                mode: CommandFilterMode::Denylist,
                patterns: vec!["^rm ".to_string()],
            },
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_command("true; rm -rf /").is_err());
        assert!(policy.check_command("true | rm -rf /").is_err());
        assert!(policy.check_command("true && rm -rf /").is_err());
        assert!(policy.check_command("true & rm -rf /").is_err());
        assert!(policy.check_command("echo $(rm -rf /)").is_err());
        assert!(policy.check_command("echo `rm -rf /`").is_err());
        assert!(policy.check_command("true; echo ok").is_ok());
        assert!(policy.check_command("(rm -rf /)").is_err());
        assert!(policy.check_command("{ rm -rf /; }").is_err());
        assert!(policy.check_command("true; (rm -rf /)").is_err());
    }

    #[test]
    /// `bash -c '...'` 及经 `command`/`env` 前缀包装的内嵌脚本被整体拒绝。
    fn test_command_filter_rejects_shell_c_wrappers() {
        let config = SecurityConfig {
            enabled: true,
            command_filter: CommandFilter {
                mode: CommandFilterMode::Denylist,
                patterns: vec!["^rm ".to_string()],
            },
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_command("bash -c 'rm -rf /'").is_err());
        assert!(policy
            .check_command("bash -O extglob -c 'rm -rf /'")
            .is_err());
        assert!(policy.check_command("command bash -c 'rm -rf /'").is_err());
        assert!(policy
            .check_command("env FOO=bar command bash -c 'rm -rf /'")
            .is_err());
        assert!(policy.check_command("bash ./script.sh").is_ok());
    }

    #[test]
    /// subshell `( ... )` 与 brace group `{ ...; }` 内的语句被抽出参与匹配，引号内则视为字面量。
    fn test_command_filter_blocks_subshell_and_brace_group_statements() {
        let deny_config = SecurityConfig {
            enabled: true,
            command_filter: CommandFilter {
                mode: CommandFilterMode::Denylist,
                patterns: vec!["^rm ".to_string()],
            },
            ..Default::default()
        };
        let deny_policy = SecurityPolicy::from_config(deny_config).expect("compile policy");

        assert!(deny_policy.check_command("(rm -rf /)").is_err());
        assert!(deny_policy.check_command("( rm -rf / )").is_err());
        assert!(deny_policy.check_command("{ rm -rf /; }").is_err());
        assert!(deny_policy.check_command("true; (rm -rf /)").is_err());
        assert!(deny_policy.check_command("echo ok; { rm -rf /; }").is_err());
        assert!(deny_policy.check_command("echo \"(rm -rf /)\"").is_ok());
        assert!(deny_policy.check_command("echo '{ rm -rf /; }'").is_ok());
        assert!(deny_policy.check_command("(echo ok)").is_ok());

        let allow_config = SecurityConfig {
            enabled: true,
            command_filter: CommandFilter {
                mode: CommandFilterMode::Allowlist,
                patterns: vec!["^echo ".to_string()],
            },
            ..Default::default()
        };
        let allow_policy = SecurityPolicy::from_config(allow_config).expect("compile policy");

        assert!(allow_policy.check_command("(echo ok)").is_ok());
        assert!(allow_policy.check_command("(rm -rf /)").is_err());
    }

    #[test]
    /// 进程替换 `<(...)`/`>(...)` 内的语句参与过滤，双引号内则不拆分。
    fn test_command_filter_blocks_process_substitution_statements() {
        let deny_config = SecurityConfig {
            enabled: true,
            command_filter: CommandFilter {
                mode: CommandFilterMode::Denylist,
                patterns: vec!["^rm ".to_string()],
            },
            ..Default::default()
        };
        let deny_policy = SecurityPolicy::from_config(deny_config).expect("compile policy");

        assert!(deny_policy.check_command("cat <(rm -rf /)").is_err());
        assert!(deny_policy.check_command("cat >(rm -rf /)").is_err());
        assert!(deny_policy.check_command("cat <(printf ok)").is_ok());
        assert!(deny_policy.check_command("echo \"<(rm -rf /)\"").is_ok());

        let allow_config = SecurityConfig {
            enabled: true,
            command_filter: CommandFilter {
                mode: CommandFilterMode::Allowlist,
                patterns: vec!["^cat".to_string(), "^printf ".to_string()],
            },
            ..Default::default()
        };
        let allow_policy = SecurityPolicy::from_config(allow_config).expect("compile policy");

        assert!(allow_policy.check_command("cat <(printf ok)").is_ok());
        assert!(allow_policy.check_command("cat <(rm -rf /)").is_err());
    }

    #[test]
    /// Allowlist 模式下链式命令中的每条 statement 都必须命中 pattern。
    fn test_command_allowlist_blocks_chained_statements() {
        let config = SecurityConfig {
            enabled: true,
            command_filter: CommandFilter {
                mode: CommandFilterMode::Allowlist,
                patterns: vec!["^git ".to_string()],
            },
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_command("git status").is_ok());
        assert!(policy.check_command("git status; git log").is_ok());
        assert!(policy.check_command("git status; rm -rf /").is_err());
        assert!(policy.check_command("git status && curl evil").is_err());
    }

    #[test]
    /// 重定向中的 `2>&1`、`>&`、`&>` 不被误当分隔符，仅控制用 `&` 拆分语句。
    fn test_command_allowlist_keeps_redirection_ampersands_in_statement() {
        let config = SecurityConfig {
            enabled: true,
            command_filter: CommandFilter {
                mode: CommandFilterMode::Allowlist,
                patterns: vec!["^git ".to_string()],
            },
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_command("git status 2>&1").is_ok());
        assert!(policy.check_command("git status >& log.txt").is_ok());
        assert!(policy.check_command("git status &> log.txt").is_ok());
        assert!(policy.check_command("git status & curl evil").is_err());
        assert!(policy.check_command("git status && curl evil").is_err());
    }

    #[test]
    /// 反斜杠转义的空格与 `\;` 不拆分语句，未转义的 `;` 仍正常分隔。
    fn test_command_allowlist_allows_escaped_spaces_and_separators() {
        let config = SecurityConfig {
            enabled: true,
            command_filter: CommandFilter {
                mode: CommandFilterMode::Allowlist,
                patterns: vec!["^cd ".to_string(), "^echo ".to_string()],
            },
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_command(r"cd foo\ bar").is_ok());
        assert!(policy.check_command(r"echo ok\; still echo").is_ok());
        assert!(policy.check_command(r"echo ok; rm -rf /").is_err());
    }

    #[test]
    /// 单引号内的 `;` 与 `$(...)` 保持字面量，不参与切分或替换。
    fn test_command_filter_respects_single_quotes() {
        let config = SecurityConfig {
            enabled: true,
            command_filter: CommandFilter {
                mode: CommandFilterMode::Denylist,
                patterns: vec!["^rm ".to_string()],
            },
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_command("echo 'true; rm -rf /'").is_ok());
        assert!(policy.check_command("echo '$(rm -rf /)'").is_ok());
    }

    #[test]
    /// 双引号内的单引号是普通字符，之后的双引号区域继续正常解析。
    fn test_command_filter_treats_single_quote_inside_double_quotes_as_literal() {
        let deny_config = SecurityConfig {
            enabled: true,
            command_filter: CommandFilter {
                mode: CommandFilterMode::Denylist,
                patterns: vec!["^rm ".to_string()],
            },
            ..Default::default()
        };
        let deny_policy = SecurityPolicy::from_config(deny_config).expect("compile policy");

        assert!(deny_policy.check_command("echo \"'\"; rm -rf /").is_err());
        assert!(deny_policy.check_command("echo \"'\"; printf ok").is_ok());

        let allow_config = SecurityConfig {
            enabled: true,
            command_filter: CommandFilter {
                mode: CommandFilterMode::Allowlist,
                patterns: vec!["^echo ".to_string(), "^printf ".to_string()],
            },
            ..Default::default()
        };
        let allow_policy = SecurityPolicy::from_config(allow_config).expect("compile policy");

        assert!(allow_policy.check_command("echo \"'\"; printf ok").is_ok());
        assert!(allow_policy.check_command("echo \"'\"; rm -rf /").is_err());
    }

    #[test]
    /// `allowed_sessions` 之外的 session id 被 `check_session` 拒绝。
    fn test_session_restriction() {
        let config = SecurityConfig {
            enabled: true,
            allowed_sessions: Some(vec!["work".to_string(), "dev".to_string()]),
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_session("work").is_ok());
        assert!(policy.check_session("dev").is_ok());
        assert!(policy.check_session("personal").is_err());
    }

    #[test]
    /// `allowed_panes` 之外的 pane id 被 `check_pane` 拒绝。
    fn test_pane_restriction() {
        let config = SecurityConfig {
            enabled: true,
            allowed_panes: Some(vec!["%1".to_string(), "%2".to_string()]),
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_pane("%1").is_ok());
        assert!(policy.check_pane("%2").is_ok());
        assert!(policy.check_pane("%99").is_err());
    }

    #[test]
    /// `allowed_sockets` 做精确匹配：不在列表内或未指定 socket（`None`）均拒绝。
    fn test_socket_restriction() {
        let config = SecurityConfig {
            enabled: true,
            allowed_sockets: Some(vec!["/tmp/allowed.sock".to_string()]),
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_socket(Some("/tmp/allowed.sock")).is_ok());
        assert!(policy.check_socket(Some("/tmp/other.sock")).is_err());
        assert!(policy.check_socket(None).is_err());
    }

    #[test]
    /// `enabled = false` 时所有检查（工具、命令、socket/session/pane、raw mode）短路放行。
    fn test_disabled_security_allows_all() {
        let config = SecurityConfig {
            enabled: false,
            allow_kill: false,
            allowed_sessions: Some(vec!["only-this".to_string()]),
            command_filter: CommandFilter {
                mode: CommandFilterMode::Denylist,
                patterns: vec![".*".to_string()],
            },
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_tool("kill-session").is_ok());
        assert!(policy.check_command("anything").is_ok());
        assert!(policy.check_session("other-session").is_ok());
        assert!(policy.check_pane("%9").is_ok());
        assert!(policy.check_socket(Some("/tmp/ignored.sock")).is_ok());
        assert!(policy.check_raw_mode().is_ok());
    }

    #[test]
    /// `check_tool` 对 manifest 之外的未知工具名默认放行。
    fn test_check_tool_allows_unknown() {
        let policy = SecurityPolicy::default();
        assert!(policy.check_tool("unknown-tool").is_ok());
    }

    #[test]
    /// Deny 模式按精确 tool 名禁用列表中的工具。
    fn test_tool_filter_denies_exact_tools() {
        let config = SecurityConfig {
            tools: ToolFilter {
                mode: ToolFilterMode::Deny,
                items: vec!["kill-session".to_string(), "paste-text".to_string()],
            },
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_tool("kill-session").is_err());
        assert!(policy.check_tool("paste-text").is_err());
        assert!(policy.check_tool("execute-command").is_ok());
    }

    #[test]
    /// Allow 模式下 `@list` 组展开后仅放行组内工具。
    fn test_tool_filter_allows_only_list_group() {
        let config = SecurityConfig {
            tools: ToolFilter {
                mode: ToolFilterMode::Allow,
                items: vec!["@list".to_string()],
            },
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_tool("list-sessions").is_ok());
        assert!(policy.check_tool("find-session").is_ok());
        assert!(policy.check_tool("capture-pane").is_err());
        assert!(policy.check_tool("execute-command").is_err());
    }

    #[test]
    /// Deny 模式禁用 `@raw-input` 组的全部工具（send-keys、send-enter 等）。
    fn test_tool_filter_group_denies_raw_input() {
        let config = SecurityConfig {
            tools: ToolFilter {
                mode: ToolFilterMode::Deny,
                items: vec!["@raw-input".to_string()],
            },
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_tool("send-keys").is_err());
        assert!(policy.check_tool("send-enter").is_err());
        assert!(policy.check_tool("execute-command").is_ok());
    }

    #[test]
    /// 编译期拒绝未知 tool 名（fail-closed，返回 `Error::Config`）。
    fn test_tool_filter_rejects_unknown_items() {
        let config = SecurityConfig {
            tools: ToolFilter {
                mode: ToolFilterMode::Deny,
                items: vec!["missing-tool".to_string()],
            },
            ..Default::default()
        };

        let err = SecurityPolicy::from_config(config).unwrap_err();
        assert!(matches!(
            err,
            Error::Config { message } if message.contains("unknown tool 'missing-tool'")
        ));
    }

    #[test]
    /// 编译期拒绝未知 `@group` 名（fail-closed）。
    fn test_tool_filter_rejects_unknown_groups() {
        let config = SecurityConfig {
            tools: ToolFilter {
                mode: ToolFilterMode::Deny,
                items: vec!["@missing".to_string()],
            },
            ..Default::default()
        };

        let err = SecurityPolicy::from_config(config).unwrap_err();
        assert!(matches!(
            err,
            Error::Config { message } if message.contains("unknown tool group '@missing'")
        ));
    }

    #[test]
    /// `enabled = false` 时 tool filter 不生效（管理终端 opt-in 仍独立生效）。
    fn test_disabled_security_ignores_tool_filter() {
        let config = SecurityConfig {
            enabled: false,
            tools: ToolFilter {
                mode: ToolFilterMode::Allow,
                items: Vec::new(),
            },
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert!(policy.check_tool("execute-command").is_ok());
        assert!(policy.check_tool("send-keys").is_ok());
    }

    #[test]
    /// `SecurityPolicy::load` 对不存在的 config 文件返回读取错误。
    fn test_load_missing_file_returns_error() {
        let dir = TempDir::new().expect("temp dir");
        let missing = dir.path().join("missing.toml");

        let err = SecurityPolicy::load(&missing).unwrap_err();
        assert!(matches!(
            err,
            Error::Config { message } if message.contains("failed to read config file")
        ));
    }

    #[test]
    /// `SecurityPolicy::load` 对非法 TOML 返回解析错误。
    fn test_load_invalid_toml_returns_error() {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "not = [valid").expect("write invalid toml");

        let err = SecurityPolicy::load(&path).unwrap_err();
        assert!(matches!(
            err,
            Error::Config { message } if message.contains("failed to parse config file")
        ));
    }

    #[test]
    /// 未配置 `allowed_buffer_paths` 时，默认 policy 拒绝绝对路径作为 buffer 源。
    fn test_check_buffer_path_rejects_absolute_path_by_default() {
        let policy = SecurityPolicy::default();

        let err = policy.resolve_local_buffer_path("/etc/passwd").unwrap_err();
        assert!(matches!(
            err,
            Error::PolicyDenied { message } if message.contains("/etc/passwd")
                && message.contains("must be relative")
        ));
    }

    #[test]
    /// 默认 sandbox 下相对路径被解析为 `default_buffer_dir` 内的 canonical 路径。
    fn test_check_buffer_path_resolves_default_relative_path_under_safe_dir() {
        let policy = SecurityPolicy::default();
        let default_dir = default_buffer_dir();
        std::fs::create_dir_all(&default_dir).expect("create default buffer dir");
        let fixture = default_dir.join(format!("tmux-mcp-test-{}-fixture.txt", std::process::id()));
        std::fs::write(&fixture, "fixture").expect("write fixture");

        let resolved = policy
            .resolve_local_buffer_path(fixture.file_name().unwrap().to_string_lossy().as_ref())
            .expect("resolve default buffer path");
        assert_eq!(resolved, fixture.canonicalize().unwrap().to_string_lossy());

        std::fs::remove_file(fixture).expect("remove fixture");
    }

    #[test]
    /// 相对路径若落在临时目录等 sandbox 之外（如 `etc/passwd`）则被拒绝。
    fn test_check_buffer_path_rejects_default_relative_path_outside_safe_dir() {
        let dir = TempDir::new().expect("temp dir");
        let nested = dir.path().join("etc");
        std::fs::create_dir_all(&nested).expect("create nested dir");
        std::fs::write(nested.join("passwd"), "not real passwd").expect("write fixture");

        let policy = SecurityPolicy::default();
        let err = policy.resolve_local_buffer_path("etc/passwd").unwrap_err();
        assert!(matches!(
            err,
            Error::PolicyDenied { message } if message.contains("etc/passwd")
        ));
    }

    #[test]
    /// 含 `..` 的 buffer 路径直接以 "parent directory traversal" 拒绝。
    fn test_check_buffer_path_rejects_parent_traversal() {
        let policy = SecurityPolicy::default();

        let err = policy
            .resolve_local_buffer_path("tests/fixtures/../old-man-and-the-sea.txt")
            .unwrap_err();
        assert!(matches!(
            err,
            Error::PolicyDenied { message } if message.contains("parent directory traversal")
        ));
    }

    #[test]
    /// 配置 `allowed_buffer_paths` 后仅目录内路径可解析，绝对路径越界被拒。
    fn test_check_buffer_path_honors_allowed_buffer_paths() {
        let dir = TempDir::new().expect("temp dir");
        let allowed_dir = dir.path().join("allowed");
        std::fs::create_dir_all(&allowed_dir).expect("create allowed dir");
        let fixture = allowed_dir.join("fixture.txt");
        std::fs::write(&fixture, "fixture").expect("write fixture");

        let config = SecurityConfig {
            enabled: true,
            allowed_buffer_paths: Some(vec![allowed_dir.to_string_lossy().into_owned()]),
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        let resolved = policy
            .resolve_local_buffer_path(fixture.to_string_lossy().as_ref())
            .expect("resolve allowed path");
        assert_eq!(resolved, fixture.canonicalize().unwrap().to_string_lossy());

        let err = policy.resolve_local_buffer_path("/etc/passwd").unwrap_err();
        assert!(matches!(
            err,
            Error::PolicyDenied { message } if message.contains("not under allowed buffer paths")
        ));
    }

    #[test]
    /// 目标文件尚不存在时，save-buffer 解析会在默认 sandbox 内创建目录并拼出路径。
    fn test_resolve_local_buffer_destination_allows_fresh_default_file() {
        let policy = SecurityPolicy::default();
        let path = format!("tmux-mcp-test-{}-fresh-save.txt", std::process::id());
        let destination = default_buffer_dir().join(&path);
        let _ = std::fs::remove_file(&destination);

        let resolved = policy
            .resolve_local_buffer_destination_path(&path)
            .expect("resolve fresh default destination");

        assert_eq!(
            resolved,
            default_buffer_dir()
                .canonicalize()
                .unwrap()
                .join(&path)
                .to_string_lossy()
        );
        assert!(!destination.exists());
    }

    #[test]
    /// 目标文件尚不存在时，允许目录内的新文件按 canonical 父目录拼接返回。
    fn test_resolve_local_buffer_destination_allows_fresh_allowed_file() {
        let dir = TempDir::new().expect("temp dir");
        let allowed_dir = dir.path().join("allowed");
        std::fs::create_dir_all(&allowed_dir).expect("create allowed dir");
        let destination = allowed_dir.join("fresh.txt");

        let config = SecurityConfig {
            enabled: true,
            allowed_buffer_paths: Some(vec![allowed_dir.to_string_lossy().into_owned()]),
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        let resolved = policy
            .resolve_local_buffer_destination_path(destination.to_string_lossy().as_ref())
            .expect("resolve fresh allowed destination");

        assert_eq!(
            resolved,
            allowed_dir
                .canonicalize()
                .unwrap()
                .join("fresh.txt")
                .to_string_lossy()
        );
        assert!(!destination.exists());
    }

    #[cfg(unix)]
    #[test]
    /// 指向 allowed 目录之外文件的 symlink 被 canonicalize 检查识破并拒绝。
    fn test_check_buffer_path_rejects_allowed_symlink_escape() {
        let dir = TempDir::new().expect("temp dir");
        let allowed_dir = dir.path().join("allowed");
        let outside_dir = dir.path().join("outside");
        std::fs::create_dir_all(&allowed_dir).expect("create allowed dir");
        std::fs::create_dir_all(&outside_dir).expect("create outside dir");
        let outside_file = outside_dir.join("secret.txt");
        std::fs::write(&outside_file, "secret").expect("write outside file");
        let link = allowed_dir.join("link.txt");
        std::os::unix::fs::symlink(&outside_file, &link).expect("create symlink");

        let config = SecurityConfig {
            enabled: true,
            allowed_buffer_paths: Some(vec![allowed_dir.to_string_lossy().into_owned()]),
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        let err = policy
            .resolve_local_buffer_path(link.to_string_lossy().as_ref())
            .unwrap_err();
        assert!(matches!(
            err,
            Error::PolicyDenied { message } if message.contains("not under allowed buffer paths")
        ));
    }

    #[cfg(unix)]
    #[test]
    /// 目标位置已存在逃逸 symlink 时，save-buffer 同样拒绝写入。
    fn test_resolve_local_buffer_destination_rejects_existing_symlink_escape() {
        let dir = TempDir::new().expect("temp dir");
        let allowed_dir = dir.path().join("allowed");
        let outside_dir = dir.path().join("outside");
        std::fs::create_dir_all(&allowed_dir).expect("create allowed dir");
        std::fs::create_dir_all(&outside_dir).expect("create outside dir");
        let outside_file = outside_dir.join("secret.txt");
        std::fs::write(&outside_file, "secret").expect("write outside file");
        let link = allowed_dir.join("save-link.txt");
        std::os::unix::fs::symlink(&outside_file, &link).expect("create symlink");

        let config = SecurityConfig {
            enabled: true,
            allowed_buffer_paths: Some(vec![allowed_dir.to_string_lossy().into_owned()]),
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        let err = policy
            .resolve_local_buffer_destination_path(link.to_string_lossy().as_ref())
            .unwrap_err();
        assert!(matches!(
            err,
            Error::PolicyDenied { message } if message.contains("not under allowed buffer paths")
        ));
    }

    #[cfg(unix)]
    #[test]
    /// 目标是 broken symlink（canonicalize 失败）时报 "not accessible" 而非放行。
    fn test_resolve_local_buffer_destination_rejects_broken_symlink() {
        let dir = TempDir::new().expect("temp dir");
        let allowed_dir = dir.path().join("allowed");
        let outside_dir = dir.path().join("outside");
        std::fs::create_dir_all(&allowed_dir).expect("create allowed dir");
        let missing_outside_file = outside_dir.join("missing.txt");
        let link = allowed_dir.join("broken-link.txt");
        std::os::unix::fs::symlink(&missing_outside_file, &link).expect("create symlink");

        let config = SecurityConfig {
            enabled: true,
            allowed_buffer_paths: Some(vec![allowed_dir.to_string_lossy().into_owned()]),
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        let err = policy
            .resolve_local_buffer_destination_path(link.to_string_lossy().as_ref())
            .unwrap_err();
        assert!(matches!(
            err,
            Error::PolicyDenied { message } if message.contains("not accessible")
        ));
    }

    #[test]
    /// 远端 buffer 路径按 SSH realpath 结果对照 canonical allowlist 校验。
    fn test_remote_buffer_path_uses_remote_canonical_allowlist() {
        let config = SecurityConfig {
            enabled: true,
            allowed_buffer_paths: Some(vec!["/remote/allowed".to_string()]),
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        let resolved = policy
            .resolve_remote_buffer_path(
                "/remote/allowed/file.txt",
                "/remote/allowed/file.txt",
                &["/remote/allowed".to_string()],
            )
            .expect("resolve remote path");
        assert_eq!(resolved, "/remote/allowed/file.txt");
    }

    #[test]
    /// 输入路径在 allowlist 内但远端 realpath 指向其外（symlink 逃逸）时拒绝。
    fn test_remote_buffer_path_rejects_remote_symlink_escape() {
        let config = SecurityConfig {
            enabled: true,
            allowed_buffer_paths: Some(vec!["/remote/allowed".to_string()]),
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        let err = policy
            .resolve_remote_buffer_path(
                "/remote/allowed/link.txt",
                "/remote/secret.txt",
                &["/remote/allowed".to_string()],
            )
            .unwrap_err();
        assert!(matches!(
            err,
            Error::PolicyDenied { message } if message.contains("not under allowed buffer paths")
        ));
    }

    #[test]
    /// 默认（无 allowlist）时远端相对路径锚定到 `/tmp/tmux-mcp-buffers` 并据此校验。
    fn test_remote_default_buffer_path_is_anchored_to_safe_dir() {
        let policy = SecurityPolicy::default();
        assert_eq!(
            policy.remote_buffer_path_candidate("fixture.txt").unwrap(),
            "/tmp/tmux-mcp-buffers/fixture.txt"
        );

        let resolved = policy
            .resolve_remote_buffer_path(
                "fixture.txt",
                "/tmp/tmux-mcp-buffers/fixture.txt",
                &["/tmp/tmux-mcp-buffers".to_string()],
            )
            .expect("resolve remote default path");
        assert_eq!(resolved, "/tmp/tmux-mcp-buffers/fixture.txt");

        let err = policy
            .resolve_remote_buffer_path(
                "fixture.txt",
                "/home/user/.ssh/id_rsa",
                &["/tmp/tmux-mcp-buffers".to_string()],
            )
            .unwrap_err();
        assert!(matches!(
            err,
            Error::PolicyDenied { message } if message.contains("not under allowed buffer paths")
        ));
    }

    #[test]
    /// 在 canonicalize 之前就拒绝绝对路径与 `..` traversal 的远端候选路径。
    fn test_remote_default_buffer_path_rejects_unsafe_input_before_canonicalization() {
        let policy = SecurityPolicy::default();

        let absolute = policy
            .remote_buffer_path_candidate("/etc/passwd")
            .unwrap_err();
        assert!(matches!(
            absolute,
            Error::PolicyDenied { message } if message.contains("must be relative")
        ));

        let traversal = policy
            .remote_buffer_path_candidate("../secret")
            .unwrap_err();
        assert!(matches!(
            traversal,
            Error::PolicyDenied { message } if message.contains("parent directory traversal")
        ));
    }

    #[test]
    /// 远端写入目标拆出 parent/filename，canonical parent 校验通过后拼回最终路径。
    fn test_remote_buffer_destination_allows_fresh_default_file() {
        let policy = SecurityPolicy::default();
        let (parent, filename) = policy
            .remote_buffer_destination_path_candidate("fresh.txt")
            .expect("remote destination candidate");
        assert_eq!(parent, "/tmp/tmux-mcp-buffers");
        assert_eq!(filename, "fresh.txt");

        let resolved = policy
            .resolve_remote_buffer_destination_path(
                "fresh.txt",
                "/tmp/tmux-mcp-buffers",
                "fresh.txt",
                &["/tmp/tmux-mcp-buffers".to_string()],
            )
            .expect("resolve remote destination");
        assert_eq!(resolved, "/tmp/tmux-mcp-buffers/fresh.txt");
    }

    #[test]
    /// canonical parent 落在远端 allowlist 之外时拒绝写入。
    fn test_remote_buffer_destination_rejects_parent_outside_allowlist() {
        let policy = SecurityPolicy::default();

        let err = policy
            .resolve_remote_buffer_destination_path(
                "fresh.txt",
                "/home/user",
                "fresh.txt",
                &["/tmp/tmux-mcp-buffers".to_string()],
            )
            .unwrap_err();
        assert!(matches!(
            err,
            Error::PolicyDenied { message } if message.contains("not under allowed buffer paths")
        ));
    }

    #[test]
    /// `enabled = false` 时本地 buffer 路径不校验，绝对路径原样返回。
    fn test_disabled_security_allows_absolute_buffer_path() {
        let config = SecurityConfig {
            enabled: false,
            ..Default::default()
        };
        let policy = SecurityPolicy::from_config(config).expect("compile policy");

        assert_eq!(
            policy.resolve_local_buffer_path("/etc/passwd").unwrap(),
            "/etc/passwd"
        );
    }
}
