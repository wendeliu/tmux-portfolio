//! 2026-12-22
//! 目的 分离桌面审批和终端生命周期，避免窗口关闭或显示后端切换结束已交接的会话。
//! 思路 应用请求由 incoming 接收，桌面的审批与管理动作由 desktop 转发，
//! 后台的 Manager 持有申请和手动 Connection。两种方式都使用本模块的 Terminal 建立专用窗格，
//! 交接时把密封的程序快照接到 tmux 的匿名 pipe-pane 数据管道。
//! HTTP 负责发现应用申请地址，本机管理连接传状态和操作；终端数据由 tmux 和获授权的程序直接收发。
pub mod desktop;
pub mod incoming;
mod lifecycle;
pub mod manager;
use anyhow::{ensure, Context, Result};
use desktop::Environment;
use lifecycle::Lifecycle;
pub use lifecycle::{Identity, Stage, Status};
use rustix::fs::{fcntl_add_seals, memfd_create, MemfdFlags, OFlags, SealFlags};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        io::AsRawFd,
    },
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tempfile::TempDir;
use tmux_mcp_rs::tmux::managed_tmux_program;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdout, Command},
    sync::{oneshot, watch},
    time::{sleep, timeout},
};

const FLAG: &str = "--tmux-portfolio-srpc-v1";
const LIMIT: u64 = 256 * 1024 * 1024;
const LOGIN_RC: &str = r#"
alias ssh='/usr/bin/ssh -o ServerAliveInterval=15 -o ServerAliveCountMax=3'
srpc-ssh() {
    exec /usr/bin/ssh -o ControlPath=none -o ServerAliveInterval=15 -o ServerAliveCountMax=3 "$@"
}
"#;

struct Program {
    image: File,
    digest: String,
}

impl Program {
    fn load(path: &Path) -> Result<Self> {
        ensure!(path.is_absolute(), "absolute path required");
        let file = File::options()
            .read(true)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
            .open(path)?;
        Self::snapshot(file)
    }

    fn snapshot(file: File) -> Result<Self> {
        let m = file.metadata()?;
        ensure!(
            m.is_file()
                && m.len() <= LIMIT
                && m.mode() & 0o111 != 0
                && m.mode() & 0o6022 == 0
                && [0, rustix::process::geteuid().as_raw()].contains(&m.uid()),
            "invalid executable permissions"
        );
        // Hash and execute the same immutable bytes, even if the source is
        // overwritten or replaced while the operator logs in.
        let mut image = File::from(memfd_create(
            "portfolio-srpc",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?);
        let mut input = file.take(LIMIT + 1);
        let mut hash = Sha256::new();
        let mut buf = vec![0; 65536];
        let mut offset = 0;
        let mut opt_in = false;
        let mut total = 0;
        loop {
            let n = input.read(&mut buf[offset..])?;
            if n == 0 {
                break;
            }
            let chunk = &buf[offset..offset + n];
            if total == 0 {
                ensure!(chunk.starts_with(b"\x7fELF"), "native ELF required");
            }
            image.write_all(chunk)?;
            hash.update(chunk);
            total += n as u64;
            let size = offset + n;
            if !opt_in {
                opt_in = buf[..size]
                    .windows(FLAG.len())
                    .any(|v| v == FLAG.as_bytes());
            }
            offset = size.min(FLAG.len() - 1);
            buf.copy_within(size - offset..size, 0);
        }
        // The marker is a compatibility check. Trust comes from human
        // verification of the digest, never from a program name or marker.
        ensure!(total == m.len() && opt_in, "not an S-RPC executable");
        fcntl_add_seals(
            &image,
            SealFlags::WRITE | SealFlags::SHRINK | SealFlags::GROW | SealFlags::SEAL,
        )?;
        Ok(Self {
            image,
            digest: format!("{:x}", hash.finalize()),
        })
    }
}

struct Terminal {
    dir: TempDir,
    client: Child,
    lines: Lines<BufReader<ChildStdout>>,
    // 2026-12-22 目的 保留另行打开登录窗口时所需的桌面环境。
    // 思路 从发起手动登录或批准应用的桌面复制白名单数据。实际调用窗口启动器时使用这份快照，
    // 因此之后更换管理窗口不需要修改已经建立的终端。
    #[cfg(not(test))]
    environment: Environment,
}

impl Terminal {
    // 2026-12-22 目的 从服务进程建立原来的专用登录窗格。
    // 思路 tmux 从受控的 PATH、SHELL 和用户环境启动，再补入桌面连接提供的显示和 SSH 代理变量。
    // 保留权限为 0700 的临时目录、一份独立的登录脚本和一个后台控制客户端。
    // 等到 tmux 发送会话切换事件，才把这个句柄交给后续打开登录窗口的流程。
    async fn start(environment: &Environment) -> Result<Self> {
        let dir = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .prefix("portfolio-")
            .tempdir_in("/tmp")?;
        let login_rc = dir.path().join("login.bash");
        std::fs::write(&login_rc, LOGIN_RC)?;
        let mut cmd = Command::new(managed_tmux_program());
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("SHELL", "/bin/bash")
            .env("HISTFILE", "/dev/null");
        for name in ["HOME", "USER", "LOGNAME", "LANG", "XDG_RUNTIME_DIR"] {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        cmd.envs(environment.iter());
        #[cfg(test)]
        cmd.env("QT_QPA_PLATFORM", "offscreen");
        cmd.current_dir(std::env::var_os("HOME").context("missing HOME")?);
        // Keep a backend-owned, no-output control client attached to this
        // dedicated server. It maintains the session after the login window
        // detaches and gives the backend a channel to end the terminal.
        let mut client = cmd
            .args(["-f", "/dev/null", "-S"])
            .arg(dir.path().join("tmux"))
            .args([
                "-C",
                "new-session",
                "-s",
                "srpc",
                "-f",
                "ignore-size,no-output",
                "-x",
                "120",
                "-y",
                "40",
                "/bin/bash",
                "--noprofile",
                "--rcfile",
            ])
            .arg(login_rc)
            .args([
                ";",
                "set",
                "-s",
                "exit-unattached",
                "on",
                ";",
                "set",
                "-g",
                "update-environment",
                "",
                ";",
                "set",
                "-s",
                "set-clipboard",
                "off",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let lines = BufReader::new(client.stdout.take().unwrap()).lines();
        let mut terminal = Self {
            dir,
            client,
            lines,
            #[cfg(not(test))]
            environment: environment.clone(),
        };
        while !terminal.line().await?.starts_with("%session-changed ") {}
        Ok(terminal)
    }

    async fn line(&mut self) -> Result<String> {
        let line = self.lines.next_line().await?.context("terminal closed")?;
        ensure!(
            !line.starts_with("%error ") && !line.starts_with("%exit"),
            "tmux command failed"
        );
        Ok(line)
    }

    // Only fixed control commands and numeric descriptors may enter here.
    async fn command(&mut self, command: &str) -> Result<String> {
        timeout(Duration::from_secs(3), async {
            let input = self.client.stdin.as_mut().context("terminal closed")?;
            input.write_all(command.as_bytes()).await?;
            input.write_all(b"\n").await?;
            while !self.line().await?.starts_with("%begin ") {}
            let mut result = String::new();
            loop {
                let line = self.line().await?;
                if line.starts_with("%end ") {
                    return Ok(result);
                }
                ensure!(result.len() + line.len() < 4096, "unexpected tmux response");
                result.push_str(&line);
            }
        })
        .await?
    }

    async fn state(&mut self) -> Result<String> {
        self.command("display-message -p '#{server_sessions}:#{session_windows}:#{window_panes}:#{pane_id}:#{session_attached}:#{pane_pipe}'").await
    }

    // Unit tests use an attached control client instead of a human GNOME window.
    #[cfg(test)]
    async fn login(&self) -> Result<()> {
        let mut login = Command::new(managed_tmux_program())
            .arg("-S")
            .arg(self.dir.path().join("tmux"))
            .args(["-C", "attach", "-t", "srpc"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let input = login.stdin.take();
        tokio::spawn(async move {
            let _hold = input;
            let _ = login.wait().await;
        });
        Ok(())
    }

    #[cfg(not(test))]
    async fn login(&self) -> Result<()> {
        let path = self.dir.path().join("tmux");
        let (launcher, _) = crate::terminal_window(
            "S-RPC",
            &[
                "-N",
                "-S",
                path.to_str().unwrap(),
                "attach-session",
                "-t",
                "srpc",
            ],
        )?;
        // 2026-12-22 目的 让从后台执行的窗口启动器连接到原桌面。
        // 思路 附加保存的图形环境，用新建的专用 tmux 地址作为连接目标。
        // 清理启动器环境中的 TMUX 和 TMUX_PANE，避免嵌套的 tmux 环境干扰本次附着。
        let result = Command::from(launcher)
            .envs(self.environment.iter())
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .kill_on_drop(true)
            .output()
            .await?;
        ensure!(result.status.success(), "terminal launch failed");
        Ok(())
    }

    fn seal_login(&self) -> Result<()> {
        std::fs::remove_file(self.dir.path().join("tmux"))?;
        std::fs::remove_file(self.dir.path().join("login.bash"))?;
        std::fs::remove_dir(self.dir.path())?;
        Ok(())
    }

    async fn handoff(&mut self, program: &Program) -> Result<()> {
        ensure!(!self.dir.path().exists(), "login is not sealed");
        ensure!(self.state().await? == IDLE, "terminal changed");
        self.command("clear-history -t %0").await?;
        // Neither the user-supplied filename nor any shell arguments from
        // a remote caller are interpolated into this command.
        self.command(&format!(
            "pipe-pane -IO -t %0 'exec /usr/bin/env -u TMUX -u TMUX_PANE -u SSH_AUTH_SOCK /proc/{}/fd/{} {FLAG}'",
            std::process::id(),
            program.image.as_raw_fd()
        ))
        .await?;
        Ok(())
    }
    async fn open_login(&mut self) -> Result<()> {
        timeout(Duration::from_secs(10), async {
            self.login().await?;
            while self.state().await? != ATTACHED {
                sleep(Duration::from_millis(50)).await;
            }
            self.seal_login()
        })
        .await?
    }

    async fn finish_login(&mut self) -> Result<()> {
        ensure!(self.state().await? == ATTACHED, "login terminal changed");
        // The original no-output control client is the command's current client.
        self.command("detach-client -a").await?;
        timeout(Duration::from_secs(3), async {
            while self.state().await? != IDLE {
                sleep(Duration::from_millis(30)).await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await?
    }

    async fn run(
        &mut self,
        program: &Program,
        lifecycle: &mut Lifecycle,
        mut grant: oneshot::Receiver<()>,
    ) -> Result<Stage> {
        self.open_login().await?;
        lifecycle.set(Stage::Login)?;
        while self.state().await? == ATTACHED {
            sleep(Duration::from_millis(300)).await;
        }
        ensure!(self.state().await? == IDLE, "unexpected client or pane");
        lifecycle.set(Stage::Ready)?;
        loop {
            match grant.try_recv() {
                Ok(()) => break,
                Err(oneshot::error::TryRecvError::Empty) => {}
                Err(err) => return Err(err.into()),
            }
            sleep(Duration::from_millis(250)).await;
            ensure!(
                self.state().await? == IDLE,
                "terminal changed while awaiting approval"
            );
        }
        self.handoff(program).await?;
        lifecycle.set(Stage::Running)?;
        Ok(self.wait_handoff().await)
    }

    async fn wait_handoff(&mut self) -> Stage {
        loop {
            match self.state().await {
                Ok(state) if state == PIPED => sleep(Duration::from_millis(500)).await,
                Ok(state) if state == IDLE => return Stage::Ended,
                _ => return Stage::Disconnected,
            }
        }
    }

    async fn shutdown(&mut self) {
        // Also close a still-attached login window when the operator cancels.
        if let Some(input) = self.client.stdin.as_mut() {
            let _ = input.write_all(b"kill-server\n").await;
        }
        let _ = timeout(Duration::from_secs(1), self.client.wait()).await;
    }
}

// One server, session, window and original pane. The no-output controller
// counts as one attached client even when no human is present.
const ATTACHED: &str = "1:1:1:%0:2:0";
const IDLE: &str = "1:1:1:%0:1:0";
const PIPED: &str = "1:1:1:%0:1:1";

pub struct Connection {
    pub identity: Identity,
    pub status: watch::Receiver<Status>,
    grant: Option<oneshot::Sender<()>>,
    cancel: Option<oneshot::Sender<()>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Connection {
    // 2026-12-22 目的 让手动接入和重连也由后台持有，并保留原审批顺序。
    // 思路 后台为每次尝试创建 Identity、状态通道及分开的批准和取消通道，再启动工作线程。
    // 线程先打开审计库并校验、密封指定程序，再使用桌面环境打开专用终端。
    // 原登录流程在用户分离窗口后进入 Ready，收到 grant 才交接数据管道。
    // 工作线程同时监听取消信号，结束后释放专用终端并写最终审计；Manager 保留用于展示的会话状态。
    pub fn start(
        db: PathBuf,
        path: PathBuf,
        previous: Option<String>,
        environment: Environment,
    ) -> Self {
        let identity = Identity::new(path, previous, false);
        let worker_identity = identity.clone();
        let path = identity.path.clone();
        let (tx, status) = Lifecycle::channel(Stage::Checking);
        let (grant, rx) = oneshot::channel();
        let (cancel, stop) = oneshot::channel();
        let worker = std::thread::spawn(move || {
            let Ok(mut lifecycle) = Lifecycle::open(&db, worker_identity, tx, String::new()) else {
                return;
            };
            if lifecycle.set(Stage::Checking).is_err() {
                return;
            }
            let Ok(program) = Program::load(&path) else {
                let _ = lifecycle.set(Stage::Invalid);
                return;
            };
            lifecycle.digest.clone_from(&program.digest);
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(anyhow::Error::from)
                .and_then(|runtime| {
                    runtime.block_on(async {
                        lifecycle.set(Stage::Opening)?;
                        let mut term =
                            timeout(Duration::from_secs(5), Terminal::start(&environment))
                                .await??;
                        let result = tokio::select! {
                            biased;
                            _ = stop => Ok(Stage::Cancelled),
                            result = term.run(&program, &mut lifecycle, rx) => result,
                        };
                        term.shutdown().await;
                        result
                    })
                });
            let _ = lifecycle.finish(result);
        });
        Self {
            identity,
            status,
            grant: Some(grant),
            cancel: Some(cancel),
            worker: Some(worker),
        }
    }
    pub fn approve(&mut self) {
        if self.status.borrow().stage == Stage::Ready {
            if let Some(grant) = self.grant.take() {
                let _ = grant.send(());
            }
        }
    }

    pub fn cancel(&mut self) {
        self.cancel.take();
    }

    // 2026-12-22 目的 关闭最后一个审批窗口时，取消还需要人工核对的手动登录。
    // 思路 approve() 交接批准信号时会取走 grant。只在 grant 还存在且状态未终止时发送取消，
    // 因而批准信号已经发出、工作线程尚未切换到 Running 的会话也会继续。
    pub fn cancel_if_unapproved(&mut self) {
        if self.grant.is_some() && !self.status.borrow().stage.finished() {
            self.cancel();
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.cancel.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn rejects_scripts_links_permissions_and_missing_opt_in() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("program");
        let mode = |bits| fs::set_permissions(&path, fs::Permissions::from_mode(bits));
        fs::write(&path, format!("#!/bin/sh\n# {FLAG}"))?;
        mode(0o700)?;
        assert!(Program::load(&path).is_err());
        fs::write(&path, b"\x7fELF")?;
        assert!(Program::load(&path).is_err());
        fs::write(&path, format!("\x7fELF{FLAG}"))?;
        for bits in [0o600, 0o777, 0o4755] {
            mode(bits)?;
            assert!(Program::load(&path).is_err());
        }
        mode(0o700)?;
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&path, &link)?;
        assert!(Program::load(&link).is_err());
        let mut p = Program::load(&path)?;
        assert!(p.image.write_all(b"x").is_err());
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires tmux and Unix sockets"]
    async fn exclusive_handoff_and_binary_echo() -> Result<()> {
        echo_through_handoff("srpc_echo.rs", false).await
    }

    #[tokio::test]
    #[ignore = "requires tmux and Unix sockets"]
    async fn exclusive_handoff_and_framed_echo() -> Result<()> {
        echo_through_handoff("srpc_framed_echo.rs", true).await
    }

    #[tokio::test]
    #[ignore = "requires tmux and OpenSSH"]
    // 2026-12-22 目的 在后台接管后继续检查真实窗格的保活参数和关闭识别。
    // 思路 通过空显示环境启动专用 tmux，验证登录脚本实际生效，并检查窗格退出后的最终状态。
    async fn login_installs_ssh_keepalive_and_reaps_a_closed_pane() -> Result<()> {
        let mut term = timeout(
            Duration::from_secs(5),
            Terminal::start(&Environment::default()),
        )
        .await??;
        let dir = tempfile::tempdir()?;
        let config = dir.path().join("ssh-config");
        term.command(&format!(
            "send-keys -t %0 'srpc-ssh -G -F /dev/null localhost > {}' Enter",
            config.display()
        ))
        .await?;
        timeout(Duration::from_secs(5), async {
            while term.client.try_wait()?.is_none() {
                sleep(Duration::from_millis(20)).await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        assert_eq!(
            timeout(Duration::from_secs(5), term.wait_handoff()).await?,
            Stage::Disconnected
        );
        let config = fs::read_to_string(config)?;
        assert!(config.lines().any(|line| line == "serveraliveinterval 15"));
        assert!(config.lines().any(|line| line == "serveralivecountmax 3"));
        Ok(())
    }

    #[test]
    // 2026-12-22 目的 验证后端接管后，重连仍作为独立尝试留痕。
    // 思路 两次使用相同的无效程序路径启动会话，第二次传入第一次的会话 ID，
    // 最后核对各自的会话 ID 与第二次审计中的 previousSessionId。
    fn reconnect_registers_a_new_attempt_linked_to_the_previous_session() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = dir.path().join("audit.sqlite3");
        let audit = crate::storage::Store::open(&db)?;
        let path = dir.path().join("missing-program");
        let first = Connection::start(db.clone(), path.clone(), None, Environment::default());
        let first_id = first.identity.id.clone();
        drop(first);
        let retry = Connection::start(db, path, Some(first_id.clone()), Environment::default());
        let retry_id = retry.identity.id.clone();
        assert_ne!(first_id, retry_id);
        drop(retry);
        let history = audit.history(None, Some(&retry_id))?;
        assert_eq!(history[0]["event"], "srpc_invalid");
        assert_eq!(history[1]["event"], "srpc_checking");
        assert_eq!(history[0]["detail"]["previousSessionId"], first_id);
        Ok(())
    }

    // 2026-12-22 目的 验证环境传递改造不会改变交接后的原始流和分帧数据。
    // 思路 测试用空桌面环境建立真实 tmux 窗格，以测试控制客户端替代图形窗口，
    // 然后通过原有 pipe-pane 交接路径向本机回环程序收发字节。
    async fn echo_through_handoff(example: &str, framed: bool) -> Result<()> {
        let dir = tempfile::tempdir_in("/tmp")?;
        let path = dir.path().join("program with spaces");
        let done = dir.path().join("complete");
        let example = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples")
            .join(example);
        let source = format!(
            r#"
            #[path={example:?}] mod probe;
            fn main() {{
                probe::main().unwrap();
                if std::env::args_os().nth(1).as_deref() == Some({FLAG:?}.as_ref()) {{
                    std::fs::write({done:?}, b"done").unwrap();
                }}
            }}
        "#
        );
        fs::write(dir.path().join("probe.rs"), source)?;
        let rustc = Path::new(env!("CARGO")).with_file_name("rustc");
        assert!(Command::new(rustc)
            .args(["--edition=2021", "-O", "probe.rs", "-o"])
            .arg(&path)
            .current_dir(dir.path())
            .status()
            .await?
            .success());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
        let p = Program::load(&path)?;
        let prepare = if framed {
            let peer = dir.path().join("framed-peer");
            fs::copy(&path, &peer)?;
            format!("stty raw -echo && exec {} --listen", peer.display())
        } else {
            "stty raw -echo && read x && echo SRPC-READY && exec /bin/cat".into()
        };
        fs::write(&path, b"replaced")?;
        let mut term = timeout(
            Duration::from_secs(5),
            Terminal::start(&Environment::default()),
        )
        .await??;
        let socket = term.dir.path().join("tmux");
        assert_eq!(term.state().await?, "1:1:1:%0:1:0");
        let mut other = Command::new(managed_tmux_program())
            .arg("-S")
            .arg(&socket)
            .args(["-C", "attach", "-t", "srpc"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        timeout(Duration::from_secs(3), async {
            while term.state().await? != "1:1:1:%0:2:0" {
                sleep(Duration::from_millis(20)).await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        term.seal_login()?;
        assert!(term.handoff(&p).await.is_err());
        term.finish_login().await?;
        timeout(Duration::from_secs(3), other.wait()).await??;
        term.command(&format!("send-keys -t %0 '{prepare}' Enter"))
            .await?;
        timeout(Duration::from_secs(3), async {
            while term.state().await? != IDLE {
                sleep(Duration::from_millis(20)).await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        sleep(Duration::from_millis(150)).await;
        term.handoff(&p).await?;
        assert!(!socket.exists());
        timeout(Duration::from_secs(15), async {
            while term.state().await? == "1:1:1:%0:1:1" {
                sleep(Duration::from_millis(20)).await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        assert_eq!(fs::read(done)?, b"done");
        term.shutdown().await;
        assert!(term.client.try_wait()?.is_some());
        Ok(())
    }
}
