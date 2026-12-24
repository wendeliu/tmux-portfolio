//! An interactive SSH session owns a PTY. No remote port forwarding, local admin
//! socket or model credentials are exposed to the remote shell.
use super::LIMIT;
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use rustix::{
    fs::{fcntl_getfl, fcntl_setfl, OFlags},
    pty::{grantpt, openpt, ptsname, unlockpt, OpenptFlags},
    termios::{tcgetattr, tcgetwinsize, tcsetattr, tcsetwinsize, OptionalActions, Termios},
};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, IsTerminal, Read, Write},
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt, process::CommandExt},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tokio::{
    io::{unix::AsyncFd, AsyncWriteExt},
    signal::unix::{signal, SignalKind},
};

// Only recognize a destination with no command. Unknown options, subsystems,
// tunnels, control commands and queries must keep OpenSSH's exact argv.
fn login(args: &[OsString]) -> bool {
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let bytes = arg.as_bytes();
        if bytes == b"--" {
            return it.len() == 1;
        }
        if !bytes.starts_with(b"-") {
            return !bytes.is_empty() && it.len() == 0;
        }
        if bytes.len() == 1 {
            return false;
        }
        for (i, &flag) in bytes.iter().enumerate().skip(1) {
            if b"46AaCKkqtvXxYy".contains(&flag) {
                continue;
            }
            if !b"BbcDEeFIiJLlmopRS".contains(&flag) {
                return false;
            }
            let value = if i + 1 < bytes.len() {
                &bytes[i + 1..]
            } else if let Some(next) = it.next() {
                next.as_bytes()
            } else {
                return false;
            };
            if flag == b'o' {
                let name = value
                    .split(|b| *b == b'=' || b.is_ascii_whitespace())
                    .next()
                    .unwrap();
                if [
                    "RemoteCommand",
                    "RequestTTY",
                    "SessionType",
                    "StdinNull",
                    "ForkAfterAuthentication",
                ]
                .iter()
                .any(|n| name.eq_ignore_ascii_case(n.as_bytes()))
                {
                    return false;
                }
            }
            break;
        }
    }
    false
}

fn bootstrap(token: &str) -> String {
    let script = include_str!("remote.bash")
        .replace("@READLINE@", include_str!("readline.bash"))
        .replace("@TOKEN@", token);
    // Bash reads this rc from a descriptor owned by this login. Sourcing the
    // profile first allows it to set PROMPT_COMMAND and load Conda normally.
    format!(
        "case \"$SHELL\" in */bash) exec \"$SHELL\" --rcfile /dev/fd/3 -i 3<<'PORTFOLIO_BASH_RC'\n{script}\nPORTFOLIO_BASH_RC\n;; *) exec \"$SHELL\" -l ;; esac"
    )
}

pub fn run(args: Vec<OsString>) -> Result<i32> {
    let mut ssh = Command::new("ssh");
    if !login(&args)
        || !io::stdin().is_terminal()
        || !io::stdout().is_terminal()
        || !super::active()
    {
        return Err(ssh.args(args).exec().into());
    }
    let token = crate::core::uid();
    ssh.arg("-t").args(args).arg(bootstrap(&token));
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(relay(ssh, token))
}

struct Restore(Termios);
impl Drop for Restore {
    fn drop(&mut self) {
        let _ = tcsetattr(io::stdin(), OptionalActions::Now, &self.0);
    }
}

fn nonblocking(file: File) -> Result<AsyncFd<File>> {
    fcntl_setfl(&file, fcntl_getfl(&file)? | OFlags::NONBLOCK)?;
    Ok(AsyncFd::new(file)?)
}

async fn read(fd: &AsyncFd<File>, buf: &mut [u8]) -> io::Result<usize> {
    fd.async_io(tokio::io::Interest::READABLE, |mut file| file.read(buf))
        .await
}

async fn write(fd: &AsyncFd<File>, buf: &[u8]) -> io::Result<usize> {
    fd.async_io(tokio::io::Interest::WRITABLE, |mut file| file.write(buf))
        .await
}

// OSC records may be split at arbitrary byte boundaries. Only consume this
// login's random marker. All other output, including TUI controls, stays binary.
struct Frames {
    prefix: Vec<u8>,
    pending: Vec<u8>,
}

impl Frames {
    fn new(token: &str) -> Self {
        Self {
            prefix: format!("\x1b]777;portfolio;{token};").into_bytes(),
            pending: Vec::new(),
        }
    }

    fn feed(&mut self, bytes: &[u8], out: &mut impl Write) -> io::Result<Option<Vec<u8>>> {
        self.pending.extend_from_slice(bytes);
        let mut start = 0;
        let mut request = None;
        while let Some(i) = self.pending[start..].iter().position(|&b| b == 27) {
            let pos = start + i;
            out.write_all(&self.pending[start..pos])?;
            let data = &self.pending[pos..];
            if data.len() < self.prefix.len() && self.prefix.starts_with(data) {
                start = pos;
                break;
            }
            if let Some(body) = data.strip_prefix(self.prefix.as_slice()) {
                if let Some(end) = body.iter().position(|&b| b == 7) {
                    request = Some(STANDARD.decode(&body[..end]).unwrap_or_default());
                    start = pos + self.prefix.len() + end + 1;
                    continue;
                }
                if body.len() <= 2 * LIMIT {
                    start = pos;
                    break;
                }
            }
            out.write_all(&[27])?;
            start = pos + 1;
        }
        if !self.pending[start..].starts_with(&[27]) {
            out.write_all(&self.pending[start..])?;
            start = self.pending.len();
        }
        self.pending.drain(..start);
        out.flush()?;
        Ok(request)
    }
}

async fn suggest(prompt: Vec<u8>) -> Result<Vec<u8>> {
    ensure!(prompt.len() <= LIMIT, "COPILOT_SINGLE_LINE");
    let mut child = tokio::process::Command::new(std::env::current_exe()?)
        .arg("copilot")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut input = child.stdin.take().context("missing Copilot input")?;
    input.write_all(&prompt).await?;
    input.write_all(b"\n").await?;
    drop(input);
    let output = child.wait_with_output().await?;
    ensure!(output.status.success(), "Copilot unavailable");
    Ok(output.stdout)
}

// A terminal escape sequence alone must not authorize a model request.
// Remember only the slash pair and Enter, never the user's keyboard input.
#[derive(Default)]
struct Trigger {
    slash: bool,
    pair: bool,
    submitted: Option<Instant>,
}

impl Trigger {
    fn observe(&mut self, keys: &[u8]) {
        for &key in keys {
            if key == 3 {
                *self = Self::default();
            } else if key == b'\r' {
                if self.pair {
                    self.submitted = Some(Instant::now());
                }
                self.pair = false;
            } else if key == b'/' && self.slash {
                self.pair = true;
            }
            self.slash = key == b'/';
        }
    }

    fn take(&mut self) -> bool {
        self.submitted
            .take()
            .is_some_and(|t| t.elapsed() < Duration::from_secs(10))
    }
}

async fn relay(mut ssh: Command, token: String) -> Result<i32> {
    let stdin = io::stdin();
    let attr = tcgetattr(&stdin)?;
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let path = ptsname(&master, Vec::new())?;
    let slave = File::options()
        .read(true)
        .write(true)
        .custom_flags(OFlags::NOCTTY.bits() as i32)
        .open(OsStr::from_bytes(path.to_bytes()))?;
    tcsetattr(&slave, OptionalActions::Now, &attr)?;
    tcsetwinsize(&slave, tcgetwinsize(&stdin)?)?;
    let tty = nonblocking(File::open("/dev/tty")?)?;
    let master = nonblocking(File::from(master))?;
    let mut resize = signal(SignalKind::window_change())?;
    ssh.stdin(slave.try_clone()?)
        .stdout(slave.try_clone()?)
        .stderr(slave);
    // SAFETY: only setsid and ioctl on the child's already redirected stdin.
    unsafe {
        ssh.pre_exec(|| {
            rustix::process::setsid()?;
            rustix::process::ioctl_tiocsctty(std::os::fd::BorrowedFd::borrow_raw(0))?;
            Ok(())
        });
    }
    let mut raw = attr.clone();
    raw.make_raw();
    tcsetattr(&stdin, OptionalActions::Now, &raw)?;
    let _restore = Restore(attr);
    let mut child = tokio::process::Command::from(ssh)
        .kill_on_drop(true)
        .spawn()?;
    let mut frames = Frames::new(&token);
    let mut output = io::stdout().lock();
    let mut incoming = [0; 16384];
    let mut keys = [0; 8192];
    let mut queue = Vec::new();
    let mut trigger = Trigger::default();
    loop {
        tokio::select! {
            _ = resize.recv() => tcsetwinsize(master.get_ref(), tcgetwinsize(&stdin)?)?,
            n = read(&tty, &mut keys), if queue.is_empty() => {
                let n = n?;
                if n == 0 { break; }
                trigger.observe(&keys[..n]);
                queue.extend_from_slice(&keys[..n]);
            }
            n = write(&master, &queue), if !queue.is_empty() => {
                let n = n?;
                if n == 0 { break; }
                queue.drain(..n);
            }
            n = read(&master, &mut incoming) => {
                let n = match n {
                    Err(e) if e.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error()) => break,
                    Ok(0) => break,
                    other => other?,
                };
                if let Some(prompt) = frames.feed(&incoming[..n], &mut output)? {
                    let mut reply = Vec::new();
                    if trigger.take() {
                        let request = suggest(prompt);
                        tokio::pin!(request);
                        loop {
                            tokio::select! {
                                result = &mut request => {
                                    reply = result.unwrap_or_default();
                                    break;
                                }
                                n = read(&tty, &mut keys) => {
                                    let n = n?;
                                    if n == 0 || keys[..n].contains(&3) {
                                        eprint!("\r\x1b[K");
                                        break;
                                    }
                                }
                                _ = resize.recv() => tcsetwinsize(master.get_ref(), tcgetwinsize(&stdin)?)?,
                            }
                        }
                        // Empty replies keep the original // line for another attempt.
                        trigger.pair = reply.is_empty();
                    }
                    // A reply cannot send Enter or any terminal control characters.
                    queue.extend_from_slice(format!("#{token};{}:", STANDARD.encode(reply)).as_bytes());
                }
            }
        }
    }
    output.write_all(&frames.pending)?;
    Ok(child.wait().await?.code().unwrap_or(255))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_interactive_destinations_receive_the_hook() {
        for line in [
            "host",
            "user@host",
            "-p 2222 -J jump user@host",
            "-vvti/path host",
            "-o ServerAliveInterval=5 host",
            "-F custom -l name host",
            "-- user@host",
        ] {
            assert!(
                login(
                    &line
                        .split_whitespace()
                        .map(OsString::from)
                        .collect::<Vec<_>>()
                ),
                "{line}"
            );
        }
        for line in [
            "",
            "-V",
            "-G host",
            "-N -L 1000:localhost:80 host",
            "host pwd",
            "-p 22 host bash",
            "host -t bash",
            "-T host",
            "-oRemoteCommand=pwd host",
            "-n host",
            "-o SessionType=none host",
            "-s host sftp",
            "-W host:22 jump",
            "-p 22",
        ] {
            assert!(
                !login(
                    &line
                        .split_whitespace()
                        .map(OsString::from)
                        .collect::<Vec<_>>()
                ),
                "{line}"
            );
        }
    }

    #[test]
    fn only_consume_the_current_login_frame_across_read_boundaries() {
        let mut frames = Frames::new("current");
        let before = b"\x1b[?2004h\x1b]777;portfolio;other;dGVzdA==\x07";
        let after = b"\x1b[?2004l\xff";
        let msg = format!("\x1b]777;portfolio;current;{}\x07", STANDARD.encode("测试"));
        let data = [before.as_slice(), msg.as_bytes(), after.as_slice()].concat();
        let mut out = Vec::new();
        let mut requests = Vec::new();
        for b in data {
            if let Some(req) = frames.feed(&[b], &mut out).unwrap() {
                requests.push(req);
            }
        }
        assert_eq!(out, [before.as_slice(), after.as_slice()].concat());
        assert_eq!(requests, ["测试".as_bytes()]);
        assert!(frames.pending.is_empty());
    }

    #[test]
    fn prompt_requires_local_slashes_and_submission() {
        let mut trigger = Trigger::default();
        trigger.observe(b"pwd\r");
        assert!(!trigger.take());
        trigger.observe(b"/");
        trigger.observe(b"/hello");
        assert!(!trigger.take());
        trigger.observe(b"\r");
        assert!(trigger.take());
        assert!(!trigger.take());
        trigger.observe(b"//cancel\x03\r");
        assert!(!trigger.take());
    }
}
