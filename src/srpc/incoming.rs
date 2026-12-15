//! Local desktop application requests. The socket carries lifecycle messages only.
use super::{Program, Terminal, ATTACHED, PIPED};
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

#[derive(Copy, Clone, PartialEq, Debug)]
pub enum Phase {
    Pending,
    Opening,
    Login,
    Running,
    Ended,
    Failed,
}

pub struct Request {
    pub path: PathBuf,
    pub digest: String,
    pub phase: watch::Receiver<Phase>,
    decision: Option<oneshot::Sender<bool>>,
    _cancel: oneshot::Sender<()>,
}
impl Request {
    pub fn decide(&mut self, allow: bool) {
        if let Some(reply) = self.decision.take() {
            let _ = reply.send(allow);
        }
    }
    pub fn pending(&self) -> bool {
        self.decision.is_some() && *self.phase.borrow() == Phase::Pending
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
    fn apply_trust(&self, r: &mut Request) {
        if self.trust.matches(&r.path, &r.digest) {
            r.decide(true);
        }
    }

    pub fn next_request(&self) -> Option<Request> {
        let mut r = self.requests.try_recv().ok()?;
        self.apply_trust(&mut r);
        Some(r)
    }

    pub fn remember(&mut self, r: &mut Request) -> Result<()> {
        ensure!(
            r.pending() && r.phase.has_changed().is_ok(),
            "request expired"
        );
        self.trust
            .set(&self.file, &r.path, Some(r.digest.clone()))?;
        r.decide(true);
        Ok(())
    }

    pub fn forget(&mut self, path: &Path) -> Result<()> {
        self.trust.set(&self.file, path, None)
    }

    pub fn listen(port: u16) -> Result<Self> {
        let file = crate::local::data()?.join("srpc-trust.json");
        Self::bind(endpoint(port)?, file)
    }

    fn bind(path: PathBuf, file: PathBuf) -> Result<Self> {
        let trust = Trust::load(&file)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path.with_extension("lock"))?;
        lock.try_lock().context("S-RPC desktop already active")?;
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
                            tokio::spawn(async move {
                                let _permit = slot;
                                if handle(&mut stream, tx, closing).await.is_err() {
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
    mut closing: watch::Receiver<()>,
) -> Result<()> {
    let peer = stream.peer_cred()?;
    ensure!(peer.uid() == geteuid().as_raw(), "wrong uid");
    let pid = peer.pid().context("missing pid")?;
    let mut open = [0; 12];
    timeout(Duration::from_secs(4), stream.read_exact(&mut open)).await??;
    ensure!(&open == b"SRPC/1 OPEN\n", "bad request");
    let (path, program) = tokio::task::spawn_blocking(move || identify(pid)).await??;
    let (status, phase) = watch::channel(Phase::Pending);
    let (decision, approved) = oneshot::channel();
    let (cancel, mut cancelled) = oneshot::channel();
    tx.try_send(Request {
        path,
        digest: program.digest.clone(),
        phase,
        decision: Some(decision),
        _cancel: cancel,
    })
    .map_err(|_| anyhow::anyhow!("queue full"))?;
    stream.write_all(b"PENDING\n").await?;
    let mut early = [0; 1];
    let allow = tokio::select! {
        biased;
        _ = closing.changed() => false,
        _ = stream.read(&mut early) => false,
        answer = timeout(Duration::from_secs(180), approved) => matches!(answer, Ok(Ok(true))),
    };
    if !allow {
        status.send_replace(Phase::Ended);
        stream.write_all(b"DENIED\n").await?;
        return Ok(());
    }
    status.send_replace(Phase::Opening);
    stream.write_all(b"OPENING\n").await?;
    let mut terminal = timeout(Duration::from_secs(5), Terminal::start()).await??;
    let result = tokio::select! {
        biased;
        _ = closing.changed() => Ok(()),
        _ = &mut cancelled => Ok(()),
        result = login(&mut terminal, stream, &program, &status) => result,
    };
    terminal.shutdown().await;
    status.send_replace(if result.is_ok() {
        Phase::Ended
    } else {
        Phase::Failed
    });
    result
}

async fn login(
    term: &mut Terminal,
    stream: &mut UnixStream,
    program: &Program,
    status: &watch::Sender<Phase>,
) -> Result<()> {
    term.open_login().await?;
    status.send_replace(Phase::Login);
    stream.write_all(b"LOGIN\n").await?;
    let mut message = [0; 10];
    let connected = stream.read_exact(&mut message);
    tokio::pin!(connected);
    loop {
        tokio::select! {
            result = &mut connected => { result?; break; },
            _ = sleep(Duration::from_millis(400)) => {
                ensure!(term.state().await? == ATTACHED, "login window closed");
            }
        }
    }
    ensure!(&message == b"CONNECTED\n", "bad transition");
    term.finish_login().await?;
    term.handoff(program).await?;
    ensure!(term.state().await? == PIPED, "handoff failed");
    status.send_replace(Phase::Running);
    stream.write_all(b"RUNNING\n").await?;
    // The verified snapshot now owns the terminal independently of the request dialog.
    // exec replaces the login shell, so normal remote service exit can
    // close the control connection before a final pane status is available.
    while term.state().await.is_ok_and(|s| s == PIPED) {
        sleep(Duration::from_millis(500)).await;
    }
    Ok(())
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
    async fn desktop_login_request() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (app, address, mut inbox) = if let (Ok(app), Ok(port)) = (
            std::env::var("SRPC_TEST_APP"),
            std::env::var("SRPC_TEST_PORT"),
        ) {
            let port = port.parse()?;
            (
                app,
                format!("http://127.0.0.1:{port}/api/mcp"),
                Inbox::bind(endpoint(port)?, dir.path().join("trust.json"))?,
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
                        println!("exit");
                        std::thread::sleep(std::time::Duration::from_millis(300));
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
                Inbox::bind(path, dir.path().join("trust.json"))?,
            )
        };
        for index in 0..3 {
            let mut requester = tokio::process::Command::new(&app)
                .arg(&address)
                .arg(index.to_string())
                .kill_on_drop(true)
                .spawn()?;
            let mut req = inbox.requests.recv_timeout(Duration::from_secs(12))?;
            assert_eq!(req.path, Path::new(&app));
            inbox.apply_trust(&mut req);
            assert_eq!(req.pending(), index != 2);
            if index == 0 {
                req.decide(false);
            } else if index == 1 {
                inbox.remember(&mut req)?;
            }
            let code = timeout(Duration::from_secs(25), requester.wait()).await??;
            ensure!(code.success(), "test client exited: {code}");
            if index != 0 {
                timeout(Duration::from_secs(16), async {
                    while !matches!(*req.phase.borrow(), Phase::Ended | Phase::Failed) {
                        req.phase.changed().await?;
                    }
                    Ok::<_, anyhow::Error>(())
                })
                .await??;
                assert_eq!(*req.phase.borrow(), Phase::Ended);
            }
        }
        if std::env::var_os("SRPC_TEST_APP").is_none() {
            let mut requester = tokio::process::Command::new(&app)
                .arg(&address)
                .arg("3")
                .kill_on_drop(true)
                .spawn()?;
            let mut req = inbox.requests.recv_timeout(Duration::from_secs(8))?;
            inbox.apply_trust(&mut req);
            timeout(Duration::from_secs(10), async {
                while *req.phase.borrow() != Phase::Login {
                    req.phase.changed().await?;
                }
                Ok::<_, anyhow::Error>(())
            })
            .await??;
            drop(inbox);
            assert_eq!(*req.phase.borrow(), Phase::Ended);
            assert!(timeout(Duration::from_secs(3), requester.wait())
                .await??
                .success());
        }
        Ok(())
    }
}
