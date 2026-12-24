use crate::{
    core::{Admin, Core, Shared},
    mcp,
};
use anyhow::{ensure, Context, Result};
use rustix::process::geteuid;
use serde_json::{json, Value};
use std::{
    env, fs,
    io::{Read, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, PermissionsExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tmux_mcp_rs::tmux::managed_tmux_program;
// 2026-12-22 目的 让原本处理单次管理请求的入口也能识别 S-RPC 桌面长连接。
// 思路 用缓冲读取检查首行，同时保留同一批到达的其余字节供原 JSON 解析或桌面处理器读取。
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, UnixListener},
    sync::Mutex,
};

fn private(p: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(p)?;
    let m = p.symlink_metadata()?;
    ensure!(
        m.is_dir() && m.uid() == geteuid().as_raw() && m.mode() & 0o077 == 0,
        "expected a private directory (0700): {}",
        p.display()
    );
    Ok(())
}
pub(crate) fn data() -> Result<PathBuf> {
    let home = env::var_os("HOME").context("missing HOME")?;
    let dir = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(home).join(".local/share"))
        .join("tmuxserver");
    ensure!(dir.is_absolute(), "invalid data directory");
    private(&dir)?;
    Ok(dir)
}
pub(crate) fn socket() -> Result<PathBuf> {
    let dir = if let Some(run) = env::var_os("XDG_RUNTIME_DIR") {
        PathBuf::from(run).join("tmuxserver")
    } else {
        data()?.join("run")
    };
    ensure!(dir.is_absolute(), "invalid runtime directory");
    private(&dir)?;
    Ok(dir.join("admin.sock"))
}
#[cfg(target_os = "linux")]
fn peer_uid(stream: &UnixStream) -> Result<u32> {
    Ok(rustix::net::sockopt::socket_peercred(stream)?.uid.as_raw())
}
#[cfg(target_os = "macos")]
fn peer_uid(stream: &UnixStream) -> Result<u32> {
    use std::os::fd::AsRawFd;

    let (mut uid, mut gid) = (0, 0);
    // The connected stream owns the descriptor, and both output pointers are valid.
    if unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(uid)
}
pub fn request(action: Admin) -> Result<Value> {
    exchange(connect_admin()?, action)
}

pub(crate) fn connect_admin() -> Result<UnixStream> {
    let stream =
        UnixStream::connect(socket()?).context("cannot reach service, run tmux-portfolio serve")?;
    ensure!(
        peer_uid(&stream)? == geteuid().as_raw(),
        "invalid service uid"
    );
    stream.set_read_timeout(Some(Duration::from_secs(20)))?;
    Ok(stream)
}

pub(crate) fn exchange(mut stream: UnixStream, action: Admin) -> Result<Value> {
    stream.write_all(&serde_json::to_vec(&action)?)?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut buf = Vec::new();
    stream.take(64 * 1024 * 1024).read_to_end(&mut buf)?;
    let v: Value = serde_json::from_slice(&buf)?;
    if let Some(e) = v["error"].as_str() {
        if let (Some(msg), Some(solution)) = (v["message"].as_str(), v["solution"].as_str()) {
            anyhow::bail!("{e} · {msg}。{solution}")
        }
        anyhow::bail!("{e}")
    }
    Ok(v["result"].clone())
}

// 2026-12-22 目的 复用原本机管理入口，保留普通 CLI 调用，并识别需要登记在线窗口的 S-RPC 调用。
// 思路 先向内核核对对端 UID。若首行是 S-RPC 问候词，在身份复核后把整个缓冲连接交给桌面处理器，
// 其中可能已经缓冲了下一行环境数据。普通请求继续读取客户端写端的 EOF，按原协议解析完整 JSON。
// 两种请求共享原有的首包读取限长和超时。
async fn handle(stream: tokio::net::UnixStream, state: Shared) -> Result<()> {
    let peer = stream.peer_cred()?;
    ensure!(peer.uid() == geteuid().as_raw(), "invalid client uid");
    let mut input = BufReader::new(stream);
    let mut buf = Vec::new();
    let desktop = tokio::time::timeout(Duration::from_secs(3), async {
        let mut input = (&mut input).take(2097153);
        input.read_until(b'\n', &mut buf).await?;
        if buf.starts_with(crate::copilot::PREFIX) {
            return Ok(false);
        }
        #[cfg(target_os = "linux")]
        if buf == crate::srpc::desktop::GREETING {
            return Ok::<_, std::io::Error>(true);
        }
        input.read_to_end(&mut buf).await?;
        Ok(false)
    })
    .await??;
    if let Some(frame) = buf.strip_prefix(crate::copilot::PREFIX) {
        return crate::copilot::serve(input, state, frame).await;
    }
    #[cfg(target_os = "linux")]
    if desktop {
        // 2026-12-22 目的 避免同一账号下的应用申请者获得桌面管理权限。
        // 思路 使用内核报告的 PID 核对确实在运行当前 Portfolio 可执行文件，
        // 通过后才把连接交给能够提交审批和管理操作的处理器。
        crate::srpc::desktop::verify_peer(peer.pid().context("Missing desktop PID")?)?;
        return crate::srpc::desktop::serve(input, state).await;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = desktop;
    let mut stream = input.into_inner();
    let action = if buf.len() > 2097152 {
        None
    } else {
        serde_json::from_slice(&buf).ok()
    };
    let Some(action) = action else {
        let mut detail = crate::diagnostics::lookup("INVALID_ARGUMENTS").unwrap();
        if buf.len() > 2097152 {
            detail["message"] = json!("管理请求超过 2 MiB");
            detail["solution"] = json!("缩小配置或分批提交");
        } else {
            detail["message"] = json!("管理请求字段缺失、类型不正确或操作名无效");
            detail["solution"] = json!("检查参数和客户端版本，使用 tmux-portfolio --help 查阅命令");
        }
        stream.write_all(&serde_json::to_vec(&detail)?).await?;
        return Ok(());
    };
    let restart = matches!(action, Admin::PrepareRestart { .. });
    let mut core = state.lock().await;
    let reply = match core.manage(action).await {
        Ok(v) if restart => {
            // Do not let the shutdown tick exit before the desktop has the
            // acknowledgement. A disconnected desktop cancels the restart.
            let bytes = serde_json::to_vec(&json!({"result":v}))?;
            let sent = tokio::time::timeout(Duration::from_secs(2), stream.write_all(&bytes)).await;
            if !matches!(sent, Ok(Ok(()))) {
                core.stopping = false;
            }
            sent??;
            return Ok(());
        }
        Ok(v) => json!({"result":v}),
        Err(e) => {
            let mut detail = crate::diagnostics::failure(&e);
            detail["error"] = json!(format!("{e:#}"));
            detail
        }
    };
    drop(core);
    stream.write_all(&serde_json::to_vec(&reply)?).await?;
    Ok(())
}
pub fn start(port: Option<u16>, background: bool, resume: bool) -> Result<()> {
    if background {
        rustix::process::setsid()?;
    }
    rustix::process::umask(rustix::fs::Mode::RWXG | rustix::fs::Mode::RWXO);
    // Before creating any threads. Never pass caller secrets or tmux routing into Bash.
    let model = env::var("AI_REVIEW_MODEL")
        .unwrap_or_default()
        .trim()
        .to_owned();
    let model_key = env::var("AI_REVIEW_API_KEY")
        .unwrap_or_default()
        .trim()
        .to_owned();
    for (key, _) in env::vars_os() {
        if !matches!(
            key.to_str(),
            Some(
                "HOME"
                    | "USER"
                    | "LOGNAME"
                    | "LANG"
                    | "LC_ALL"
                    | "XDG_RUNTIME_DIR"
                    | "XDG_DATA_HOME"
            )
        ) {
            env::remove_var(key);
        }
    }
    #[cfg(target_os = "linux")]
    env::set_var("PATH", "/usr/bin:/bin");
    #[cfg(target_os = "macos")]
    env::set_var(
        "PATH",
        "/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin:/usr/local/bin:/opt/local/bin",
    );
    env::set_var("SHELL", "/bin/bash");
    env::set_var("TERM", "xterm-256color");
    ensure!(
        managed_tmux_program().is_file() && Path::new("/bin/bash").is_file(),
        "install tmux and Bash first (expected tmux at {})",
        managed_tmux_program().display()
    );
    let runtime = tokio::runtime::Runtime::new()?;
    let resume = if resume {
        writeln!(std::io::stdout(), "{}", crate::service::VERSION)?;
        std::io::stdout().flush()?;
        Some(serde_json::from_reader(std::io::stdin().take(65536))?)
    } else {
        None
    };
    runtime.block_on(serve(port, model_key, model, resume))
}
async fn serve(
    port: Option<u16>,
    model_key: String,
    model: String,
    resume: Option<crate::service::Resume>,
) -> Result<()> {
    let dir = data()?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("service.lock"))?;
    if resume.is_some() {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match lock.try_lock() {
                    Ok(()) => return Ok::<_, std::io::Error>(()),
                    Err(std::fs::TryLockError::WouldBlock) => {
                        tokio::time::sleep(Duration::from_millis(50)).await
                    }
                    Err(std::fs::TryLockError::Error(e)) => return Err(e),
                }
            }
        })
        .await
        .context("previous service did not stop")??;
    } else {
        lock.try_lock().context("service already running")?;
    }
    let path = socket()?;
    let db = crate::storage::Store::open(&dir.join("state.sqlite3"))?;
    let (mut settings, policy) = if let Some(ref handoff) = resume {
        crate::settings::Settings::existing(handoff.config.clone(), &dir)?
    } else {
        crate::settings::Settings::open(crate::settings::location(&dir)?, &dir, &db)?
    };
    settings.env_model = model;
    settings.set_env_key(&policy.config.ai.api_url, model_key)?;
    let port = resume
        .as_ref()
        .map(|r| r.port)
        .or(port)
        .unwrap_or(settings.port);
    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .context("MCP port unavailable")?;
    if resume.is_none() {
        settings.save_port(&policy.config, port)?;
    }
    let port = listener.local_addr()?.port();
    let url = format!("http://127.0.0.1:{port}/api/mcp");
    let state = Arc::new(Mutex::new(
        Core::new(db, settings, policy, url.clone()).await?,
    ));
    // 2026-12-22 目的 让后台启动时接管 S-RPC 入口及会话。
    // 思路 此时 TCP 已完成绑定，按实际端口计算原 S-RPC Unix 套接字。
    // 用原数据目录构造 Manager 并放到 Core，确保 HTTP 发现、管理请求和后台维护使用同一个实例。
    #[cfg(target_os = "linux")]
    {
        let endpoint = crate::srpc::incoming::endpoint(port)?;
        state.lock().await.srpc = Some(crate::srpc::manager::Manager::new(endpoint, dir));
    }
    if path.try_exists()? {
        ensure!(
            UnixStream::connect(&path).is_err(),
            "another service owns admin socket"
        );
        fs::remove_file(&path)?;
    }
    let admin = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    let router = mcp::router(state.clone(), port);
    let mut http = tokio::spawn(async move { axum::serve(listener, router).await });
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut tick = tokio::time::interval(Duration::from_millis(350));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    if resume.is_none() {
        println!("{url}");
    }
    loop {
        tokio::select! {
            _=term.recv()=>break,
            _=tokio::signal::ctrl_c()=>break,
            result=&mut http=>{result??;break},
            result=admin.accept()=>{
                let (stream,_)=result?;
                let core=state.clone();
                tokio::spawn(async move{if let Err(e)=handle(stream,core).await{eprintln!("admin: {e}");}});
            }
            _=tick.tick()=>{
                let mut core=state.lock().await;
                if core.stopping{break}
                if let Err(e)=core.tick().await{eprintln!("maintenance: {e:#}")}
            }
        }
    }
    // 2026-12-22 目的 在后台主动退出时给 S-RPC 工作线程收尾及记录终态的机会。
    // 思路 标记后台停止以拒绝新操作，再从 Core 取出 Manager。
    // 释放监听器和手动会话句柄时，原有取消信号会通知各工作线程回收会话。
    // 应用监听器最多等两秒让在途任务退出，再关闭自己的运行时。
    {
        let mut core = state.lock().await;
        core.stopping = true;
        #[cfg(target_os = "linux")]
        core.srpc.take();
    }
    http.abort();
    fs::remove_file(path)?;
    Ok(())
}

// 2026-12-22 目的 验证桌面连接 EOF 由后台正确处理，重开窗口可以还原原会话视图。
// 思路 使用 Unix 套接字对调用实际的 handle，发送与桌面相同的问候词、环境和操作。
// 用不存在的程序获得独立的手动尝试 ID，关闭前一条连接并等待后端结束登记。
// 后一条连接拉取 Status 必须得到同一个 ID。本测试核验记录的所有权，运行中的应用传输由入站测试覆盖。
#[cfg(all(test, target_os = "linux"))]
mod srpc_desktop_tests {
    use super::*;
    use crate::srpc::desktop::{Action, Environment, State, GREETING};

    async fn send_request(
        stream: &mut BufReader<tokio::net::UnixStream>,
        action: Action,
    ) -> Result<State> {
        let mut frame = serde_json::to_vec(&action)?;
        frame.push(b'\n');
        stream.get_mut().write_all(&frame).await?;
        let mut reply = String::new();
        stream.read_line(&mut reply).await?;
        serde_json::from_str::<Result<State, String>>(&reply)?.map_err(anyhow::Error::msg)
    }

    async fn connect_desktop(
        core: Shared,
    ) -> Result<(
        BufReader<tokio::net::UnixStream>,
        tokio::task::JoinHandle<Result<()>>,
    )> {
        let (server, mut client) = tokio::net::UnixStream::pair()?;
        let worker = tokio::spawn(handle(server, core));
        client.write_all(GREETING).await?;
        let mut environment = serde_json::to_vec(&Environment::default())?;
        environment.push(b'\n');
        client.write_all(&environment).await?;
        Ok((BufReader::new(client), worker))
    }

    #[tokio::test]
    async fn srpc_desktop_admin_reconnect_keeps_backend_session_view() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = crate::storage::Store::open(&dir.path().join("state.sqlite3"))?;
        let (settings, policy) =
            crate::settings::Settings::open(dir.path().join("settings.json"), dir.path(), &db)?;
        let mut backend = Core::new(db, settings, policy, String::new()).await?;
        backend.srpc = Some(crate::srpc::manager::Manager::new(
            dir.path().join("srpc.sock"),
            dir.path().into(),
        ));
        let core = Arc::new(Mutex::new(backend));
        let (mut client, worker) = connect_desktop(core.clone()).await?;
        let original = send_request(&mut client, Action::Open(dir.path().join("absent"))).await?;
        let id = original
            .manual
            .context("Missing manual attempt")?
            .identity
            .id;
        drop(client);
        worker.await??;

        let (mut client, worker) = connect_desktop(core).await?;
        let reopened = send_request(&mut client, Action::Status).await?;
        assert_eq!(
            reopened
                .manual
                .context("Missing original attempt")?
                .identity
                .id,
            id
        );
        drop(client);
        worker.await??;
        Ok(())
    }
}
