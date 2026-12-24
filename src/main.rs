mod copilot;
mod core;
mod diagnostics;
mod export;
mod files;
mod local;
mod mcp;
mod policy;
mod reviewer;
mod service;
mod settings;
mod skill;
#[cfg(target_os = "linux")]
mod srpc;
mod storage;

const NAME: &str = "tmux portfolio";
mod terminal;
mod ui;

use anyhow::{bail, ensure, Context, Result};
use clap::{Parser, Subcommand};
use core::Admin;
use local::request;
use std::{
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::Duration,
};
use tmux_mcp_rs::managed_terminals::ManagedTerminalInfo;
use tmux_mcp_rs::tmux::managed_tmux_program;

#[derive(Parser)]
#[command(version, about)]
struct Args {
    #[command(subcommand)]
    command: Option<Action>,
}
#[derive(Subcommand)]
enum Action {
    #[command(hide = true)]
    Copilot {
        #[arg(long)]
        chat: bool,
    },
    #[command(hide = true)]
    CopilotPanel {
        socket: PathBuf,
    },
    #[command(hide = true, disable_help_flag = true)]
    CopilotSsh {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<std::ffi::OsString>,
    },
    /// Start the local service without a GUI
    Serve {
        /// Override and remember the MCP port. Use 0 for a temporary free port.
        #[arg(long)]
        port: Option<u16>,
        #[arg(long, hide = true)]
        background: bool,
        #[arg(long, hide = true, requires = "background", conflicts_with = "port")]
        resume: bool,
    },
    /// Open the native management window
    Desktop,
    /// Show active sessions, requests and clients
    Status,
    History,
    /// Query audit, commands, sessions, frames or AI history. --out exports all matching rows.
    Query {
        #[arg(value_parser=["audit","sessions","commands","frames","ai"])]
        kind: String,
        #[arg(long)]
        session_id: Option<String>,
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        search: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        risk: Option<String>,
        #[arg(long)]
        since: Option<i64>,
        #[arg(long)]
        until: Option<i64>,
        #[arg(long, default_value_t = 0)]
        offset: usize,
        #[arg(long, default_value_t = 100)]
        limit: usize,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Export chronological session metadata, commands and results
    Recording {
        id: String,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Inspect current policy or export it to a private JSON file
    Config {
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Validate or replace the local policy from JSON
    Configure {
        path: PathBuf,
        #[arg(long)]
        check: bool,
    },
    /// Add missing built-in rules
    Seed {
        #[arg(value_parser=["risk","whitelist"])]
        kind: String,
    },
    /// Simulate a decision without creating or writing a terminal
    Simulate {
        command: String,
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
        #[arg(long)]
        raw: bool,
    },
    Stats,
    Health,
    Backup,
    Ai {
        #[arg(value_parser=["status","reset","test"],default_value="status")]
        action: String,
    },
    Reject {
        id: String,
        reason: String,
    },
    Batch {
        #[arg(value_parser=["close","purge","revoke","reject"])]
        operation: String,
        #[arg(required = true)]
        ids: Vec<String>,
    },
    /// Create a personal session
    Create {
        #[arg(default_value = ".")]
        workspace: PathBuf,
        #[arg(long)]
        alias: Option<String>,
    },
    /// Attach to an existing terminal in this TTY or a system terminal window
    Connect {
        id: String,
        #[arg(long)]
        window: bool,
        #[arg(long)]
        readonly: bool,
    },
    /// Review one pending request in a real TTY
    Review {
        id: String,
        /// Verify the requested workspace for shell.open. Cannot override it.
        #[arg(long)]
        workspace: Option<PathBuf>,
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
    /// Stop the service, preserving running tmux tasks
    Stop,
}
fn directory(p: &Path) -> Result<String> {
    terminal::workspace(p.canonicalize()?.to_str().context("invalid directory")?)
}
fn confirm(message: &str) -> Result<bool> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "interactive TTY required"
    );
    print!("{message} [yes/no] ");
    io::stdout().flush()?;
    let mut buf = String::new();
    io::stdin().read_line(&mut buf)?;
    match buf.trim() {
        "yes" => Ok(true),
        "no" => Ok(false),
        _ => bail!("cancelled"),
    }
}
fn terminal_window(
    title: &str,
    args: &[&str],
) -> Result<(Command, Option<tempfile::NamedTempFile>)> {
    #[cfg(target_os = "linux")]
    {
        let mut cmd = Command::new("/usr/bin/gnome-terminal");
        cmd.arg("--window")
            .arg(format!("--title={title}"))
            .arg("--")
            .arg(managed_tmux_program())
            .args(args);
        Ok((cmd, None))
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::PermissionsExt;
        use tmux_mcp_rs::tmux::shell_single_quote;

        let mut script = tempfile::Builder::new()
            .prefix("tmux-portfolio-")
            .suffix(".command")
            .tempfile()?;
        writeln!(script, "#!/bin/sh")?;
        writeln!(
            script,
            "printf '\\033]0;%s\\007' {}",
            shell_single_quote(title)
        )?;
        write!(script, "exec /usr/bin/env -u TMUX -u TMUX_PANE")?;
        let tmux = managed_tmux_program()
            .to_str()
            .context("invalid tmux path")?;
        for arg in std::iter::once(tmux).chain(args.iter().copied()) {
            write!(script, " {}", shell_single_quote(arg))?;
        }
        writeln!(script)?;
        script
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o700))?;
        let mut cmd = Command::new("/usr/bin/open");
        cmd.args(["-a", "/System/Applications/Utilities/Terminal.app"])
            .arg(script.path());
        Ok((cmd, Some(script)))
    }
}
fn connect(id: &str, window: bool, readonly: bool) -> Result<()> {
    ensure!(
        window || (io::stdin().is_terminal() && io::stdout().is_terminal()),
        "connect requires a TTY or --window"
    );
    let v = request(Admin::Connect {
        id: id.into(),
        readonly,
    })?;
    let info: ManagedTerminalInfo = serde_json::from_value(v["info"].clone())?;
    let before: Vec<u32> = serde_json::from_value(v["before"].clone())?;
    ensure!(
        Path::new(&info.socket).is_absolute()
            && info
                .session_id
                .strip_prefix('$')
                .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())),
        "invalid attach descriptor"
    );
    let mut args = vec![
        "-N",
        "-S",
        &info.socket,
        "-f",
        "/dev/null",
        "attach-session",
    ];
    if readonly {
        args.push("-r");
    }
    args.extend(["-t", &info.session_id]);
    let (mut cmd, _launcher_script) = if window {
        terminal_window(&info.title, &args)?
    } else {
        let mut cmd = Command::new(managed_tmux_program());
        cmd.args(args);
        (cmd, None)
    };
    cmd.env_remove("TMUX").env_remove("TMUX_PANE");
    if !window {
        ensure!(cmd.status()?.success(), "attach failed");
        return Ok(());
    }
    let fallback = format!(
        "请在已有终端运行 tmux-portfolio connect {id}{}",
        if readonly { " --readonly" } else { "" }
    );
    let mut launcher = cmd.spawn().context(fallback.clone())?;
    let mut exited = false;
    for _ in 0..60 {
        if !exited {
            if let Some(code) = launcher.try_wait()? {
                ensure!(code.success(), "{fallback}");
                exited = true;
            }
        }
        if request(Admin::Confirm {
            id: id.into(),
            readonly,
            before: before.clone(),
        })?["attached"]
            == true
        {
            if !exited {
                thread::spawn(move || launcher.wait());
            }
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    if !exited {
        let _ = launcher.kill();
        let _ = launcher.wait();
    }
    bail!("attach timed out. {fallback}")
}
fn desktop() -> Result<()> {
    #[cfg(target_os = "linux")]
    let (wayland, x11) = {
        let set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
        let wayland = set("WAYLAND_DISPLAY") || set("WAYLAND_SOCKET");
        let x11 = set("DISPLAY");
        ensure!(
            wayland || x11,
            "no desktop session, run tmux-portfolio serve"
        );
        (wayland, x11)
    };

    let (state, notice) = service::startup()?;
    let root = directory(&std::env::current_dir()?)?;
    let result = ui::run(root, state, notice);
    #[cfg(target_os = "linux")]
    if let Err(error) = &result {
        if wayland && matches!(error, eframe::Error::WinitEventLoop(_)) {
            ensure!(
                x11,
                "{error}. Reopen tmux portfolio in a working Wayland or X11 session."
            );
            // winit cannot create a second event loop in this process. The
            // replacement uses X11 and will reconnect to the existing service.
            use std::os::unix::process::CommandExt;
            eprintln!("Wayland event loop failed ({error}). Reopening tmux portfolio on X11.");
            return Err(Command::new(std::env::current_exe()?)
                .arg("desktop")
                .env_remove("WAYLAND_DISPLAY")
                .env_remove("WAYLAND_SOCKET")
                .exec())
            .context("could not restart the desktop on X11");
        }
    }
    result.map_err(|error| anyhow::anyhow!("{error}"))
}
fn main() -> Result<()> {
    let action = match Args::parse().command.unwrap_or(Action::Desktop) {
        Action::Copilot { chat } => return copilot::client(chat),
        Action::CopilotPanel { socket } => return copilot::chat::client(&socket),
        Action::CopilotSsh { args } => std::process::exit(copilot::ssh::run(args)?),
        Action::Serve {
            port,
            background,
            resume,
        } => return local::start(port, background, resume),
        Action::Desktop => return desktop(),
        Action::Status => Admin::Status,
        Action::History => Admin::History,
        Action::Query {
            kind,
            session_id,
            id,
            agent,
            search,
            status,
            risk,
            since,
            until,
            offset,
            limit,
            out,
        } => {
            let query = storage::Query {
                kind,
                session_id,
                id,
                agent,
                search,
                status,
                risk,
                since,
                until,
                offset,
                limit,
                cursor: None,
                ceiling: None,
            };
            if let Some(p) = out {
                println!("已导出 {} 条记录", export::all(query, &p)?);
                return Ok(());
            }
            Admin::Query { query }
        }
        Action::Recording { id, out } => {
            if let Some(p) = out {
                return export::save(&p, &request(Admin::Recording { id })?);
            }
            Admin::Recording { id }
        }
        Action::Config { out } => {
            if let Some(p) = out {
                return export::save(&p, &request(Admin::Config)?);
            }
            Admin::Config
        }
        Action::Configure { path, check } => {
            let config: policy::Config = serde_json::from_slice(&std::fs::read(&path)?)?;
            let policy = policy::Policy::new(config)?;
            let (origin, external) = reviewer::destination(&policy.config.ai.api_url)?;
            println!(
                "AI 审核接口  {}  {origin}",
                if external { "外部 HTTPS" } else { "本机" }
            );
            if policy.config.ai.copilot_enabled {
                println!("Terminal Copilot 已开启，// 生成命令，?? 发送问题及最近 6 轮对话");
                if policy.config.ai.advanced_copilot_enabled {
                    println!(
                        "Advanced Copilot 将同时发送当前窗格脱密后的可见内容，最多 40 行、8 KiB"
                    );
                }
            }
            if check {
                println!("配置校验通过");
                return Ok(());
            }
            println!(
                "审批模式 {}，直发 {}，AI 审核 {}",
                policy.config.review_mode, policy.config.direct_send_mode, policy.config.ai.enabled
            );
            ensure!(confirm("确认替换策略并取消待批申请及传输？")?, "cancelled");
            Admin::Configure {
                config: Box::new(policy.config),
            }
        }
        Action::Seed { kind } => {
            ensure!(
                confirm("确认导入规则并使旧的待批请求及传输失效？")?,
                "cancelled"
            );
            Admin::Seed { kind }
        }
        Action::Simulate {
            command,
            workspace,
            raw,
        } => {
            let (tool, args) = if raw {
                ("shell.send", serde_json::json!({"data":command,"raw":true}))
            } else {
                ("shell.exec", serde_json::json!({"command":command}))
            };
            Admin::Simulate {
                workspace: directory(&workspace)?,
                tool: tool.into(),
                args,
            }
        }
        Action::Stats => Admin::Stats,
        Action::Health => Admin::Health,
        Action::Backup => Admin::Backup,
        Action::Ai { action } => match action.as_str() {
            "test" => Admin::AiTest,
            "reset" => Admin::AiReset,
            _ => Admin::AiStatus,
        },
        Action::Reject { id, reason } => Admin::Reject { id, reason },
        Action::Batch { operation, ids } => {
            ensure!(
                confirm(&format!("确认批量执行 {operation} {ids:?}？"))?,
                "cancelled"
            );
            Admin::Batch { operation, ids }
        }
        Action::Create { workspace, alias } => Admin::Create {
            workspace: directory(&workspace)?,
            alias,
        },
        Action::Connect {
            id,
            window,
            readonly,
        } => return connect(&id, window, readonly),
        Action::Review { id, workspace } => {
            let v = request(Admin::Status)?;
            let r = v["pending"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["requestId"] == id)
                .context("NOT_PENDING")?;
            println!("{}", serde_json::to_string_pretty(r)?);
            let workspace = if r["tool"] == "shell.open" {
                let root = r["args"]["workspace"]
                    .as_str()
                    .context("INVALID_WORKSPACE")?;
                if let Some(expected) = workspace {
                    ensure!(directory(&expected)? == root, "WORKSPACE_CHANGED");
                }
                println!("申请工作区 {root:?}");
                Some(root.to_owned())
            } else {
                None
            };
            let approve = confirm("以当前系统账号执行以上请求？客户端名称为自报信息")?;
            Admin::Decide {
                id,
                approve,
                workspace,
            }
        }
        Action::Revoke { id } => Admin::Revoke { id },
        Action::Disconnect { agent } => Admin::Disconnect { agent },
        Action::Close { id } => {
            ensure!(
                confirm(&format!("结束终端 {id} 及其中的任务？"))?,
                "cancelled"
            );
            Admin::Close { id }
        }
        Action::Stop => {
            println!("{}", request(Admin::Status)?["sessions"]);
            ensure!(
                confirm("停止服务并撤销全部授权？运行中的终端将保留")?,
                "cancelled"
            );
            Admin::Stop
        }
    };
    println!("{}", serde_json::to_string_pretty(&request(action)?)?);
    Ok(())
}
