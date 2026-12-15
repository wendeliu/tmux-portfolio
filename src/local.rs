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
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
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

async fn handle(mut stream: tokio::net::UnixStream, state: Shared) -> Result<()> {
    ensure!(
        stream.peer_cred()?.uid() == geteuid().as_raw(),
        "invalid client uid"
    );
    let mut buf = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(3),
        (&mut stream).take(2097153).read_to_end(&mut buf),
    )
    .await??;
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
    state.lock().await.stopping = true;
    http.abort();
    fs::remove_file(path)?;
    Ok(())
}
