// 仅验证 Rust 库与真实 tmux 的接缝，不启动任何对外服务。
use std::{error::Error, io::Write, path::Path, process::Stdio, sync::Arc, time::Duration};
use tmux_mcp_rs::{
    commands::CommandTracker,
    managed_terminals::{ManagedTerminalInfo, ManagedTerminalManager},
    security::ManagedTerminalConfig,
    tmux::execute_managed_tmux_with_socket,
    types::ShellType,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    time::timeout,
};

type Check = Result<(), Box<dyn Error>>;

async fn run(
    tracker: &CommandTracker,
    term: &ManagedTerminalInfo,
    command: &str,
    code: i32,
) -> Check {
    let id = tracker
        .execute_command(
            &term.pane_id,
            command,
            false,
            false,
            None,
            Some(term.socket.clone()),
        )
        .await?;
    let (result, expired) = tracker
        .wait_for(&id, 5000)
        .await?
        .ok_or("missing command")?;
    if expired || result.exit_code != Some(code) {
        return Err(format!("unexpected command status: {:?}", result.status).into());
    }
    Ok(())
}

async fn probe(manager: &Arc<ManagedTerminalManager>, tracker: &CommandTracker) -> Check {
    let a = manager.create_headless(None, Some("A".to_owned())).await?;
    let b = manager.create_headless(None, Some("B".to_owned())).await?;
    if a.socket == b.socket || a.terminal_id == b.terminal_id || a.pane_id != b.pane_id {
        return Err("expected separate servers with identical initial pane IDs".into());
    }
    if manager.create_headless(None, None).await.is_ok() {
        return Err("active quota ignored".into());
    }
    println!("PASS: independent sockets, same pane ID, quota enforced");

    let mut observer = Command::new("/usr/bin/tmux")
        .args([
            "-S",
            &a.socket,
            "-f",
            "/dev/null",
            "-C",
            "attach-session",
            "-t",
            &a.session_id,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut lines = BufReader::new(observer.stdout.take().ok_or("no control output")?).lines();
    timeout(Duration::from_secs(3), async {
        while let Some(line) = lines.next_line().await? {
            if line.starts_with("%session-changed ") {
                return Check::Ok(());
            }
        }
        Err("control attach failed".into())
    })
    .await??;

    run(tracker, &a, "export PROBE=tmuxserver", 0).await?;
    run(tracker, &a, "printf 'observed-%s\\n' \"$PROBE\"", 0).await?;
    let prefix = format!("%output {} ", a.pane_id);
    timeout(Duration::from_secs(3), async {
        let mut data = String::new();
        while let Some(line) = lines.next_line().await? {
            if let Some(payload) = line.strip_prefix(&prefix) {
                data.push_str(payload);
                if data.contains("observed-tmuxserver") {
                    return Check::Ok(());
                }
            }
        }
        Err("missing live output".into())
    })
    .await??;
    drop(observer.stdin.take());
    timeout(Duration::from_secs(3), observer.wait()).await??;
    let current = manager.resolve_attach(&a.terminal_id).await?;
    if current.socket != a.socket || current.session_id != a.session_id {
        return Err("session changed after disconnect".into());
    }
    run(tracker, &current, "test \"$PROBE\" = tmuxserver", 0).await?;
    run(tracker, &b, "test \"$PROBE\" = tmuxserver", 1).await?;
    println!("PASS: live control output, disconnect, resume, isolated shell state and exit codes");

    let screen = execute_managed_tmux_with_socket(
        &["capture-pane", "-p", "-S", "-", "-t", &a.pane_id],
        &a.socket,
    )
    .await?;
    if !screen.contains("observed-tmuxserver") {
        return Err("missing scrollback".into());
    }
    if tracker
        .execute_command(
            &a.pane_id,
            "true\nfalse",
            false,
            false,
            None,
            Some(a.socket.clone()),
        )
        .await
        .is_ok()
    {
        return Err("upstream multiline handling changed; revisit plan".into());
    }
    println!("PASS: scrollback available, unmodified tracker rejects multiline input");

    // 仅用固定样例检查同一 Bash 中的多行执行，绝不接收用户输入。
    let mut script = tempfile::NamedTempFile::new()?;
    script.write_all(b"cd /\nexport MULTI=$(cat <<'END'\nhello world\nEND\n)\nfalse\n")?;
    let path = script.path().to_str().ok_or("invalid path")?;
    let source = format!(
        "builtin source {}",
        tmux_mcp_rs::tmux::shell_single_quote(path)
    );
    run(tracker, &a, &source, 1).await?;
    script.close()?;
    run(
        tracker,
        &a,
        "test \"$MULTI\" = 'hello world' && test \"$PWD\" = /",
        0,
    )
    .await?;
    println!("PASS: sourced heredoc preserves cwd, shell variables and nonzero exit status");

    manager.close(&a.terminal_id).await?;
    tracker.purge_socket(Some(&a.socket)).await;
    if Path::new(&a.socket).exists() || manager.resolve_attach(&a.terminal_id).await.is_ok() {
        return Err("closed terminal remains accessible".into());
    }
    run(tracker, &b, "true", 0).await?;
    println!("PASS: exact close leaves the other terminal usable");
    Ok(())
}

#[tokio::test]
async fn managed_terminal_contract() -> Check {
    let manager = Arc::new(ManagedTerminalManager::new(ManagedTerminalConfig {
        enabled: true,
        max_active: 2,
    }));
    let tracker = CommandTracker::new(ShellType::Bash);
    let result = timeout(Duration::from_secs(30), probe(&manager, &tracker)).await;
    tracker.purge_all().await;
    manager.shutdown().await?;
    if !manager.owned_sockets().await.is_empty() {
        return Err("unreleased terminal".into());
    }
    result?
}
