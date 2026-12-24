//! 2026-12-22
//! 目的 让应用继续使用既有 S-RPC 申请协议，同时由后台持有申请和交接后的终端。
//! 思路 Inbox 工作线程接收应用连接，从内核取得进程身份，校验可执行文件并创建密封快照。
//! 线程把 Request 交给后台 Manager，自己持有申请套接字、快照和后续创建的终端。
//! Manager 用 Request 上的通道批准或取消。批准携带登录环境，工作线程按原消息顺序
//! 开窗、等待应用确认并交接。交接后监视 tmux 的数据管道，写审计结果并回收终端。
use super::{Environment, Identity, Lifecycle, Program, Stage, Status, Terminal, ATTACHED, PIPED};
use anyhow::{ensure, Context, Result};
use rustix::process::geteuid;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Write,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{mpsc, Arc},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::{oneshot, watch, Semaphore},
    time::{sleep, timeout},
};

pub fn endpoint(port: u16) -> Result<PathBuf> {
    Ok(crate::local::socket()?.with_file_name(format!("srpc-{port}.sock")))
}

#[derive(Default)]
pub struct Trust(BTreeMap<PathBuf, String>);

impl Trust {
    pub fn load(file: &Path) -> Result<Self> {
        if !file.try_exists()? {
            return Ok(Self::default());
        }
        let m = file.symlink_metadata()?;
        ensure!(
            m.is_file() && m.uid() == geteuid().as_raw() && m.mode() & 0o077 == 0,
            "Invalid S-RPC trust file permissions"
        );
        Ok(Self(serde_json::from_reader(File::open(file)?)?))
    }
    pub fn matches(&self, path: &Path, digest: &str) -> bool {
        self.0.get(path).is_some_and(|v| v == digest)
    }
    pub fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.0.keys()
    }
    pub fn set(&mut self, file: &Path, path: &Path, digest: Option<String>) -> Result<()> {
        let mut next = self.0.clone();
        if let Some(value) = digest {
            next.insert(path.to_owned(), value);
        } else {
            next.remove(path);
        }
        let mut tmp = tempfile::NamedTempFile::new_in(file.parent().context("invalid path")?)?;
        serde_json::to_writer(&mut tmp, &next)?;
        tmp.flush()?;
        tmp.as_file().sync_all()?;
        tmp.persist(file)?;
        self.0 = next;
        Ok(())
    }
}

pub struct Request {
    pub identity: Identity,
    pub digest: String,
    pub status: watch::Receiver<Status>,
    // 2026-12-22 目的 把审批结果和启动窗口所需环境一起送给原申请线程。
    // 思路 Some(environment) 表示允许继续登录，None 表示拒绝。决定发出时取走此发送端。
    // cancel 是独立的生命周期信号，批准后仍保留给后台的“结束登录”操作。
    decision: Option<oneshot::Sender<Option<Environment>>>,
    cancel: Option<oneshot::Sender<()>>,
}
impl Request {
    pub fn decide(&mut self, environment: Option<Environment>) {
        if let Some(reply) = self.decision.take() {
            let _ = reply.send(environment);
        }
    }
    // 2026-12-22 目的 区分真正待批与状态通知仍暂留在 Pending 的请求。
    // 思路 程序线程和管理线程独立运行，状态通知可能晚于决定或取消。
    // 只有两个发送端都还在、程序线程也仍报告 Pending 时，窗口才可以提交审批。
    pub fn pending(&self) -> bool {
        self.cancel.is_some()
            && self.decision.is_some()
            && self.status.borrow().stage == Stage::Pending
    }
    pub fn cancel(&mut self) {
        self.cancel.take();
    }
}

pub struct Inbox {
    requests: mpsc::Receiver<Request>,
    pub trust: Trust,
    file: PathBuf,
    stop: Option<oneshot::Sender<()>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Inbox {
    // 2026-12-22 目的 沿用已经保存的程序信任，让获信任的申请继续使用原登录流程。
    // 思路 Manager 在有在线桌面时传入该窗口环境。此处核对已验证的路径和快照指纹，
    // 匹配后走与人工允许相同的审批通道；不匹配时申请留在待批队列。
    pub fn apply_trust(&self, r: &mut Request, environment: &Environment) {
        if r.pending() && self.trust.matches(&r.identity.path, &r.digest) {
            r.decide(Some(environment.clone()));
        }
    }

    // 2026-12-22 目的 让收取申请和批准申请留在不同步骤。
    // 思路 非阻塞地取出工作线程已校验的 Request。Manager 随后根据在线桌面和程序信任，
    // 决定取消、自动允许或展示给用户审批。
    pub fn next_request(&self) -> Option<Request> {
        self.requests.try_recv().ok()
    }

    // 2026-12-22 目的 区分尚有 Inbox 对象与确实还在监听的情况。
    // 思路 检查原工作线程的 JoinHandle。线程结束后，Manager 停止公告该入口，
    // 并释放已结束的 Inbox，让后台维护周期重新绑定。
    pub(super) fn listening(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
    }

    // 2026-12-22 目的 确保“允许并加入信任”写入的是当前申请的身份。
    // 思路 先核对申请仍待批且状态通道的工作线程还在，再保存校验过的路径和指纹。
    // 保存成功后，调用方用同一个 Request 发送本次允许。保存出错会返回错误，申请仍可审批。
    pub fn remember(&mut self, r: &Request) -> Result<()> {
        ensure!(
            r.pending() && r.status.has_changed().is_ok(),
            "request expired"
        );
        self.trust
            .set(&self.file, &r.identity.path, Some(r.digest.clone()))
    }

    pub fn forget(&mut self, path: &Path) -> Result<()> {
        self.trust.set(&self.file, path, None)
    }

    // 2026-12-22 目的 从后台启动原应用入口，沿用旧客户端的发现地址和用户保存的信任。
    // 思路 先加载信任文件，拿到同地址的锁后才移除旧套接字并绑定，避免与旧版本桌面争抢路径。
    // 工作线程通过有界队列送出申请，并用信号量限制并发。Inbox 释放时通知该线程关闭，
    // 由线程先通知活跃的工作任务回收各自终端，再移除套接字文件。
    pub(super) fn bind(path: PathBuf, file: PathBuf, db: PathBuf) -> Result<Self> {
        let trust = Trust::load(&file)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path.with_extension("lock"))?;
        lock.try_lock().context("S-RPC listener already active")?;
        if path.try_exists()? {
            fs::remove_file(&path)?;
        }
        let listener = std::os::unix::net::UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (tx, requests) = mpsc::sync_channel(8);
        let (stop, mut stopped) = oneshot::channel();
        let worker = std::thread::spawn(move || {
            let _lock = lock;
            runtime.block_on(async move {
                let Ok(listener) = UnixListener::from_std(listener) else {
                    return;
                };
                let slots = Arc::new(Semaphore::new(8));
                let (lifetime, _) = watch::channel(());
                loop {
                    tokio::select! {
                        _ = &mut stopped => break,
                        accepted = listener.accept() => {
                            let Ok((mut stream, _)) = accepted else { break };
                            let Ok(slot) = slots.clone().try_acquire_owned() else { continue };
                            let tx = tx.clone();
                            let closing = lifetime.subscribe();
                            let db = db.clone();
                            tokio::spawn(async move {
                                let _permit = slot;
                                if handle(&mut stream, tx, closing, &db).await.is_err() {
                                    let _ = stream.write_all(b"FAILED\n").await;
                                }
                            });
                        }
                    }
                }
                // Dropping the control client alone can leave a human attached.
                // Give every live request time to shut down its dedicated server.
                drop(listener);
                drop(lifetime);
                let _ = timeout(Duration::from_secs(2), slots.acquire_many(8)).await;
            });
            drop(runtime);
            let _ = fs::remove_file(path);
        });
        Ok(Self {
            requests,
            trust,
            file,
            stop: Some(stop),
            worker: Some(worker),
        })
    }
}

impl Drop for Inbox {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

// Never accept an executable path, process id or digest asserted by an HTTP client.
fn identify(pid: i32) -> Result<(PathBuf, Program)> {
    let exe = PathBuf::from(format!("/proc/{pid}/exe"));
    let file = File::open(&exe)?;
    let path = fs::read_link(&exe)?;
    ensure!(
        path.is_absolute() && path.to_str().is_some(),
        "invalid executable"
    );
    let actual = file.metadata()?;
    let named = path.symlink_metadata()?;
    ensure!(
        actual.dev() == named.dev() && actual.ino() == named.ino(),
        "program changed"
    );
    Ok((path, Program::snapshot(file)?))
}

async fn handle(
    stream: &mut UnixStream,
    tx: mpsc::SyncSender<Request>,
    closing: watch::Receiver<()>,
    db: &Path,
) -> Result<()> {
    let peer = stream.peer_cred()?;
    ensure!(peer.uid() == geteuid().as_raw(), "wrong uid");
    let pid = peer.pid().context("missing pid")?;
    let mut open = [0; 12];
    timeout(Duration::from_secs(4), stream.read_exact(&mut open)).await??;
    ensure!(&open == b"SRPC/1 OPEN\n", "bad request");
    let (path, program) = tokio::task::spawn_blocking(move || identify(pid)).await??;
    let identity = Identity::new(path, None, true);
    let (status_tx, status) = Lifecycle::channel(Stage::Pending);
    let mut lifecycle = Lifecycle::open(db, identity.clone(), status_tx, program.digest.clone())?;
    lifecycle.set(Stage::Pending)?;
    let (decision, approved) = oneshot::channel();
    let (cancel, cancelled) = oneshot::channel();
    let result = async {
        tx.try_send(Request {
            identity,
            digest: program.digest.clone(),
            status,
            decision: Some(decision),
            cancel: Some(cancel),
        })
        .map_err(|_| anyhow::anyhow!("queue full"))?;
        open_terminal(
            stream,
            &program,
            &mut lifecycle,
            approved,
            cancelled,
            closing,
        )
        .await
    }
    .await;
    lifecycle.finish(result)
}

// 2026-12-22 目的 将获批的应用申请交给后台打开窗口，保留原客户端的消息顺序。
// 思路 等待审批期间先送 PENDING。应用断开、后台监听停止或申请取消都以 Cancelled 收尾；
// 人工拒绝和审批超时以 Denied 收尾。两类情况都尝试向应用写 DENIED，内部审计保留不同的终止原因。
// 只有收到允许及对应的桌面环境，才发送 OPENING 并创建终端。
// login 随后发送 LOGIN、等待 CONNECTED、交接数据管道并发送 RUNNING。
// 申请套接字负责交接前的协调；交接完成后，工作线程根据 tmux 管道判断会话是否继续。
// 这时的取消信号来自后台结束操作或后台监听停止，获批会话不会因为管理窗消失而收到取消信号。
async fn open_terminal(
    stream: &mut UnixStream,
    program: &Program,
    lifecycle: &mut Lifecycle,
    approved: oneshot::Receiver<Option<Environment>>,
    mut cancelled: oneshot::Receiver<()>,
    mut closing: watch::Receiver<()>,
) -> Result<Stage> {
    stream.write_all(b"PENDING\n").await?;
    let mut early = [0; 1];
    let decision = tokio::select! {
        biased;
        _ = closing.changed() => Err(Stage::Cancelled),
        _ = &mut cancelled => Err(Stage::Cancelled),
        _ = stream.read(&mut early) => Err(Stage::Cancelled),
        answer = timeout(Duration::from_secs(180), approved) => {
            match answer {
                Ok(Ok(Some(environment))) => Ok(environment),
                _ => Err(Stage::Denied),
            }
        },
    };
    let environment = match decision {
        Ok(environment) => environment,
        Err(stage) => {
            let _ = stream.write_all(b"DENIED\n").await;
            return Ok(stage);
        }
    };
    lifecycle.set(Stage::Opening)?;
    stream.write_all(b"OPENING\n").await?;
    let mut terminal = timeout(Duration::from_secs(5), Terminal::start(&environment)).await??;
    let result = tokio::select! {
        biased;
        _ = closing.changed() => Ok(Stage::Cancelled),
        _ = &mut cancelled => Ok(Stage::Cancelled),
        result = login(&mut terminal, stream, program, lifecycle) => result,
    };
    terminal.shutdown().await;
    result
}

async fn login(
    term: &mut Terminal,
    stream: &mut UnixStream,
    program: &Program,
    lifecycle: &mut Lifecycle,
) -> Result<Stage> {
    term.open_login().await?;
    lifecycle.set(Stage::Login)?;
    stream.write_all(b"LOGIN\n").await?;
    let mut message = [0; 10];
    let connected = stream.read_exact(&mut message);
    tokio::pin!(connected);
    loop {
        tokio::select! {
            result = &mut connected => {
                match result {
                    Ok(_) => break,
                    Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(Stage::Cancelled),
                    Err(err) => return Err(err.into()),
                }
            },
            _ = sleep(Duration::from_millis(400)) => {
                ensure!(term.state().await? == ATTACHED, "login window closed");
            }
        }
    }
    ensure!(&message == b"CONNECTED\n", "bad transition");
    term.finish_login().await?;
    term.handoff(program).await?;
    ensure!(term.state().await? == PIPED, "handoff failed");
    lifecycle.set(Stage::Running)?;
    // After successful handoff, a closed request dialog cannot revoke the stream.
    let _ = timeout(Duration::from_secs(2), stream.write_all(b"RUNNING\n")).await;
    Ok(term.wait_handoff().await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_is_scoped_to_the_exact_binary_and_can_be_removed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("trust.json");
        let app = Path::new("/test/TraceQtNative");
        let mut trust = Trust::load(&file)?;
        assert!(!trust.matches(app, "first"));
        trust.set(&file, app, Some("first".into()))?;
        let mut trust = Trust::load(&file)?;
        assert!(trust.matches(app, "first"));
        assert!(!trust.matches(app, "updated"));
        assert!(!trust.matches(Path::new("/other/TraceQtNative"), "first"));
        trust.set(&file, app, None)?;
        assert!(!Trust::load(&file)?.matches(app, "first"));
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires tmux, a Rust compiler and Unix sockets"]
    // 2026-12-22 目的 验证管理权迁移后，应用仍可使用原来的批准、拒绝和信任流程。
    // 思路 用真实 Unix 套接字和测试程序走申请协议，核对拒绝、写入信任后放行以及同程序再次申请。
    // 与此同时检查后台审计中的终止原因、登录阶段和指纹，并分别验证后台监听停止和应用申请套接字断开。
    async fn desktop_login_request() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = dir.path().join("state.sqlite3");
        let audit = crate::storage::Store::open(&db)?;
        let (app, address, mut inbox) = if let (Ok(app), Ok(port)) = (
            std::env::var("SRPC_TEST_APP"),
            std::env::var("SRPC_TEST_PORT"),
        ) {
            let port = port.parse()?;
            (
                app,
                format!("http://127.0.0.1:{port}/api/mcp"),
                Inbox::bind(
                    endpoint(port)?,
                    dir.path().join("srpc-trust.json"),
                    db.clone(),
                )?,
            )
        } else {
            let source = dir.path().join("client.rs");
            let exe = dir.path().join("client");
            let path = dir.path().join("control.sock");
            fs::write(
                &source,
                r#"
                use std::{env, io::{Write, BufRead, BufReader}, os::unix::net::UnixStream};
                fn main() {
                    let args: Vec<_> = env::args().collect();
                    if args[1] == "--tmux-portfolio-srpc-v1" {
                        std::thread::sleep(std::time::Duration::from_secs(2));
                        return;
                    }
                    let mut stream = UnixStream::connect(&args[1]).unwrap();
                    let mut input = BufReader::new(stream.try_clone().unwrap()).lines();
                    writeln!(stream, "SRPC/1 OPEN").unwrap();
                    assert_eq!(input.next().unwrap().unwrap(), "PENDING");
                    if args[2] == "0" {
                        assert_eq!(input.next().unwrap().unwrap(), "DENIED");
                        return;
                    }
                    assert_eq!(input.next().unwrap().unwrap(), "OPENING");
                    assert_eq!(input.next().unwrap().unwrap(), "LOGIN");
                    if args[2] == "3" {
                        assert!(input.next().is_none());
                        return;
                    }
                    writeln!(stream, "CONNECTED").unwrap();
                    if args[2] == "4" {
                        return;
                    }
                    assert_eq!(input.next().unwrap().unwrap(), "RUNNING");
                }
            "#,
            )?;
            let rustc = Path::new(env!("CARGO")).with_file_name("rustc");
            ensure!(std::process::Command::new(rustc)
                .arg(source)
                .arg("-o")
                .arg(&exe)
                .status()?
                .success());
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))?;
            (
                exe.display().to_string(),
                path.display().to_string(),
                Inbox::bind(path, dir.path().join("srpc-trust.json"), db.clone())?,
            )
        };
        for index in 0..3 {
            let mut requester = tokio::process::Command::new(&app)
                .arg(&address)
                .arg(index.to_string())
                .kill_on_drop(true)
                .spawn()?;
            let mut req = inbox.requests.recv_timeout(Duration::from_secs(12))?;
            assert_eq!(req.identity.path, Path::new(&app));
            inbox.apply_trust(&mut req, &Environment::default());
            assert_eq!(req.pending(), index != 2);
            if index == 0 {
                req.decide(None);
            } else if index == 1 {
                inbox.remember(&req)?;
                req.decide(Some(Environment::default()));
            }
            let code = timeout(Duration::from_secs(25), requester.wait()).await??;
            ensure!(code.success(), "test client exited: {code}");
            let expected = if index == 0 {
                Stage::Denied
            } else {
                Stage::Ended
            };
            let status = req.status.wait_for(|s| s.stage.finished());
            assert_eq!(
                timeout(Duration::from_secs(16), status).await??.stage,
                expected
            );
            let history = audit.history(None, Some(&req.identity.id))?;
            let events: Vec<_> = history
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["event"].as_str().unwrap())
                .collect();
            if index == 0 {
                assert_eq!(events, ["srpc_denied", "srpc_requested"]);
            } else {
                assert_eq!(
                    events,
                    [
                        "srpc_ended",
                        "srpc_running",
                        "srpc_login",
                        "srpc_opening",
                        "srpc_requested"
                    ]
                );
                assert_eq!(history[0]["detail"]["sha256"], req.digest);
            }
        }
        if std::env::var_os("SRPC_TEST_APP").is_none() {
            let mut requester = tokio::process::Command::new(&app)
                .arg(&address)
                .arg("4")
                .kill_on_drop(true)
                .spawn()?;
            let mut req = inbox.requests.recv_timeout(Duration::from_secs(8))?;
            inbox.apply_trust(&mut req, &Environment::default());
            ensure!(timeout(Duration::from_secs(5), requester.wait())
                .await??
                .success());
            let status = req.status.wait_for(|s| s.stage.finished());
            assert_eq!(
                timeout(Duration::from_secs(16), status).await??.stage,
                Stage::Ended
            );
            let history = audit.history(None, Some(&req.identity.id))?;
            assert_eq!(history[1]["event"], "srpc_running");

            let mut requester = tokio::process::Command::new(&app)
                .arg(&address)
                .arg("3")
                .kill_on_drop(true)
                .spawn()?;
            let mut req = inbox.requests.recv_timeout(Duration::from_secs(8))?;
            inbox.apply_trust(&mut req, &Environment::default());
            timeout(Duration::from_secs(10), async {
                while req.status.borrow().stage != Stage::Login {
                    req.status.changed().await?;
                }
                Ok::<_, anyhow::Error>(())
            })
            .await??;
            drop(inbox);
            assert_eq!(req.status.borrow().stage, Stage::Cancelled);
            assert!(timeout(Duration::from_secs(3), requester.wait())
                .await??
                .success());

            // 2026-12-22 目的 验证两种窗口退出结果对应不同阶段。
            // 思路 先让受信任程序完成交接，在程序仍运行的时间内移除首个桌面，
            // 等待一次状态检查后登记替代桌面，断言原会话仍是 Running 且 ID 相同。
            // 再用未受信任的程序路径发起申请。最后一个窗口退出时，此申请应收到 DENIED，
            // 审计应留有同一申请从 srpc_requested 到 srpc_cancelled 的轨迹。
            use crate::srpc::{desktop::Action, manager::Manager};
            let mut manager = Manager::new(PathBuf::from(&address), dir.path().into());
            manager.desktop_open("first".into(), Environment::default());
            let mut requester = tokio::process::Command::new(&app)
                .arg(&address)
                .arg("2")
                .kill_on_drop(true)
                .spawn()?;
            timeout(Duration::from_secs(10), async {
                loop {
                    manager.tick();
                    if let Some(exit) = requester.try_wait()? {
                        ensure!(exit.success(), "test client exited: {exit}");
                        break;
                    }
                    sleep(Duration::from_millis(20)).await;
                }
                Ok::<_, anyhow::Error>(())
            })
            .await??;
            let first = manager.manage("first", Action::Status)?.requests.remove(0);
            assert_eq!(first.status.stage, Stage::Running);

            manager.desktop_close("first");
            sleep(Duration::from_millis(650)).await;
            manager.desktop_open("replacement".into(), Environment::default());
            let restored = manager
                .manage("replacement", Action::Status)?
                .requests
                .remove(0);
            assert_eq!(restored.identity.id, first.identity.id);
            assert_eq!(restored.status.stage, Stage::Running);

            let untrusted = dir.path().join("untrusted-client");
            fs::copy(&app, &untrusted)?;
            let mut requester = tokio::process::Command::new(&untrusted)
                .arg(&address)
                .arg("0")
                .kill_on_drop(true)
                .spawn()?;
            let pending_id = timeout(Duration::from_secs(5), async {
                loop {
                    let state = manager.manage("replacement", Action::Status)?;
                    if let Some(request) = state.requests.iter().find(|r| r.pending) {
                        return Ok::<_, anyhow::Error>(request.identity.id.clone());
                    }
                    sleep(Duration::from_millis(20)).await;
                }
            })
            .await??;
            manager.desktop_close("replacement");
            assert!(timeout(Duration::from_secs(3), requester.wait())
                .await??
                .success());
            let cancelled = timeout(Duration::from_secs(3), async {
                loop {
                    let history = audit.history(None, Some(&pending_id))?;
                    if history[0]["event"] == "srpc_cancelled" {
                        return Ok::<_, anyhow::Error>(history);
                    }
                    sleep(Duration::from_millis(20)).await;
                }
            })
            .await??;
            assert_eq!(cancelled[1]["event"], "srpc_requested");
        }
        Ok(())
    }
}
