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
    let mut stream =
        UnixStream::connect(socket()?).context("cannot reach service, run tmux-portfolio serve")?;
    ensure!(
        peer_uid(&stream)? == geteuid().as_raw(),
        "invalid service uid"
    );
    stream.set_read_timeout(Some(Duration::from_secs(20)))?;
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
    let reply = match state.lock().await.manage(action).await {
        Ok(v) => json!({"result":v}),
        Err(e) => {
            let mut detail = crate::diagnostics::failure(&e);
            detail["error"] = json!(format!("{e:#}"));
            detail
        }
    };
    stream.write_all(&serde_json::to_vec(&reply)?).await?;
    Ok(())
}
pub fn start(port: Option<u16>, background: bool) -> Result<()> {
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
    tokio::runtime::Runtime::new()?.block_on(serve(port, model_key, model))
}
async fn serve(port: Option<u16>, model_key: String, model: String) -> Result<()> {
    let dir = data()?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("service.lock"))?;
    lock.try_lock().context("service already running")?;
    let path = socket()?;
    let db = crate::storage::Store::open(&dir.join("state.sqlite3"))?;
    let (mut settings, policy) =
        crate::settings::Settings::open(crate::settings::location(&dir)?, &dir, &db)?;
    settings.env_model = model;
    settings.set_env_key(&policy.config.ai.api_url, model_key)?;
    let port = port.unwrap_or(settings.port);
    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .context("MCP port unavailable")?;
    settings.save_port(&policy.config, port)?;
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
    println!("{url}");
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
