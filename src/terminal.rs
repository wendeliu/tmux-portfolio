use anyhow::{ensure, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::Path,
    process::Stdio,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
use tmux_mcp_rs::{
    managed_terminals::ManagedTerminalInfo,
    tmux::{execute_managed_tmux_with_socket, managed_tmux_program},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    task::JoinHandle,
};

#[derive(Clone, Serialize, Deserialize)]
pub struct Record {
    pub info: ManagedTerminalInfo,
    pub personal: bool,
    socket: (u64, u64),
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bash_rc: Option<(u64, u64)>,
    root: (u64, u64),
}
fn identity(m: &fs::Metadata) -> (u64, u64) {
    (m.dev(), m.ino())
}
impl Record {
    pub fn new(info: ManagedTerminalInfo, personal: bool) -> Result<Self> {
        Ok(Self {
            socket: identity(&fs::symlink_metadata(&info.socket)?),
            bash_rc: fs::symlink_metadata(Path::new(&info.socket).with_file_name("portfolio.bash"))
                .ok()
                .filter(|m| m.is_file())
                .map(|m| identity(&m)),
            root: identity(&fs::metadata(&info.cwd)?),
            info,
            personal,
        })
    }
    pub fn has_copilot(&self) -> bool {
        self.bash_rc.is_some()
    }
    pub fn check_root(&self, m: &fs::Metadata) -> Result<()> {
        ensure!(identity(m) == self.root && m.is_dir(), "WORKSPACE_CHANGED");
        Ok(())
    }
    pub fn check_socket(&self) -> Result<()> {
        let m = fs::symlink_metadata(&self.info.socket)?;
        ensure!(
            m.file_type().is_socket() && identity(&m) == self.socket,
            "SOCKET_CHANGED"
        );
        Ok(())
    }
    // tmux may leave a stale socket on natural exit. Never unlink a replaced
    // inode, or infer server death from a timeout or a failed format query.
    pub fn ended(&self) -> bool {
        use std::io::ErrorKind;
        use std::os::unix::net::UnixStream;
        let path = Path::new(&self.info.socket);
        if matches!(path.try_exists(), Ok(false)) {
            return true;
        }
        self.check_socket().is_ok()
            && matches!(UnixStream::connect(path),
            Err(e) if matches!(e.kind(),ErrorKind::NotFound|ErrorKind::ConnectionRefused))
    }
    pub fn cleanup_recovered(&self) -> Result<()> {
        let path = Path::new(&self.info.socket);
        if path.try_exists()? {
            self.check_socket()?;
            fs::remove_file(path)?;
        }
        if let Some(dir) = path.parent() {
            // Recovered servers no longer have a manager to clean up their private rc file.
            let rc = dir.join("portfolio.bash");
            if self.bash_rc.is_some_and(|saved| {
                fs::symlink_metadata(&rc).is_ok_and(|m| m.is_file() && identity(&m) == saved)
            }) {
                fs::remove_file(rc)?;
            }
            let _ = fs::remove_dir(dir);
        }
        Ok(())
    }
    pub async fn run(&self, args: &[&str]) -> Result<String> {
        self.check_socket()?;
        execute_managed_tmux_with_socket(args, &self.info.socket)
            .await
            .context("TMUX_FAILED")
    }
    // Only wait for tmux to accept the input. Never wait for a shell prompt or command result.
    pub async fn send_command(&self, command: &str) -> Result<()> {
        self.check_socket()?;
        let pane = &self.info.pane_id;
        let buffer = crate::core::uid();
        let send = async {
            // Pipe literal input so command text stays out of argv and the filesystem.
            // Bracketed paste preserves multiline scripts and tabs in interactive Bash.
            let mut child = Command::new(managed_tmux_program())
                .args(["-N", "-S", &self.info.socket])
                .args(["load-buffer", "-b", &buffer, "-", ";"])
                .args([
                    "paste-buffer",
                    "-d",
                    "-p",
                    "-r",
                    "-b",
                    &buffer,
                    "-t",
                    pane,
                    ";",
                ])
                .args(["send-keys", "-t", pane, "Enter"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()?;
            let mut input = child.stdin.take().context("TMUX_FAILED")?;
            input
                .write_all(command.trim_end_matches('\n').as_bytes())
                .await?;
            drop(input);
            ensure!(child.wait().await?.success(), "TMUX_FAILED");
            Ok::<_, anyhow::Error>(())
        };
        tokio::time::timeout(Duration::from_secs(3), send)
            .await
            .context("TMUX_FAILED")?
            .context("TMUX_FAILED")
    }
    pub async fn verify(&self) -> Result<()> {
        let i = &self.info;
        let actual = self
            .run(&[
                "display-message",
                "-p",
                "-t",
                &i.pane_id,
                "#{session_id}:#{window_id}:#{pane_id}:#{@tmuxserver}",
            ])
            .await?;
        ensure!(
            actual.trim()
                == format!(
                    "{}:{}:{}:{}",
                    i.session_id, i.window_id, i.pane_id, i.terminal_id
                ),
            "SESSION_GONE"
        );
        Ok(())
    }
    pub async fn clients(&self) -> Result<Clients> {
        self.verify().await?;
        let data = self
            .run(&[
                "list-clients",
                "-F",
                "#{client_pid} #{client_control_mode} #{client_flags}",
            ])
            .await?;
        let mut c = Clients::default();
        for row in data.lines() {
            let mut fields = row.splitn(3, ' ');
            let pid = fields.next().context("CLIENT_UNKNOWN")?.parse::<u32>()?;
            let control = fields.next().context("CLIENT_UNKNOWN")?;
            let flags = fields.next().context("CLIENT_UNKNOWN")?;
            if control == "1" {
                continue;
            }
            ensure!(control == "0", "CLIENT_UNKNOWN");
            if flags.split(',').any(|v| v == "read-only") {
                c.readers.push(pid)
            } else {
                c.writers.push(pid)
            }
        }
        Ok(c)
    }
}
#[derive(Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct Clients {
    pub readers: Vec<u32>,
    pub writers: Vec<u32>,
}
pub struct Session {
    pub record: Record,
    pub owner: Option<String>,
    pub raw: bool,
    pub activity: Instant,
    pub partial: String,
    pub reservations: Vec<Instant>,
    pub clients: Clients,
    pub recovered: bool,
    pub stream: Option<Stream>,
    pub chat: crate::copilot::chat::Slot,
}
impl Session {
    pub fn new(record: Record, owner: Option<String>, recovered: bool) -> Self {
        Self {
            record,
            owner,
            raw: false,
            activity: Instant::now(),
            partial: String::new(),
            reservations: vec![],
            clients: Clients::default(),
            recovered,
            stream: None,
            chat: Default::default(),
        }
    }
    pub fn info(&self) -> &ManagedTerminalInfo {
        &self.record.info
    }
    pub fn exclusive(&self) -> bool {
        self.reservations.iter().any(|v| Instant::now() < *v) || !self.clients.writers.is_empty()
    }
    pub fn summary(&self) -> Value {
        let i = self.info();
        json!({"sessionId":i.terminal_id,"alias":i.title,"workspace":i.cwd,"raw":self.raw,
            "exclusive":self.exclusive()})
    }
    pub async fn capture(&self, lines: usize) -> Result<Value> {
        self.record.verify().await?;
        let data = self
            .record
            .run(&[
                "capture-pane",
                "-p",
                "-J",
                "-t",
                &self.info().pane_id,
                "-S",
                "-100",
            ])
            .await?;
        let text = clean(&data);
        let tail: Vec<_> = text.trim_end().lines().rev().take(lines).collect();
        Ok(
            json!({"output":tail.into_iter().rev().collect::<Vec<_>>().join("\n"),"truncated":text.lines().count()>lines}),
        )
    }
}

// Hold incomplete lines across control frames so a split token cannot bypass a rule.
#[derive(Default)]
struct Buffer {
    bytes: Vec<u8>,
    gap: bool,
    discard: bool,
}
impl Buffer {
    fn push(&mut self, chunk: &[u8]) {
        for &b in chunk {
            if self.discard {
                self.discard = b != b'\n';
                continue;
            }
            if self.bytes.len() >= 131072 {
                self.gap = true;
                if let Some(pos) = self.bytes.iter().position(|b| *b == b'\n') {
                    self.bytes.drain(..=pos);
                } else {
                    self.bytes.clear();
                    self.discard = b != b'\n';
                    continue;
                }
            }
            self.bytes.push(b);
        }
    }
    fn take(&mut self) -> Value {
        let n = self
            .bytes
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |i| i + 1);
        let bytes: Vec<_> = self.bytes.drain(..n).collect();
        json!({"output":clean(&String::from_utf8_lossy(&bytes)),"truncated":std::mem::take(&mut self.gap),"partial":!self.bytes.is_empty()})
    }
}
pub struct Stream {
    buffer: Arc<Mutex<Buffer>>,
    recording: Arc<Mutex<Buffer>>,
    task: JoinHandle<()>,
}
impl Drop for Stream {
    fn drop(&mut self) {
        self.task.abort()
    }
}
impl Stream {
    pub async fn start(r: &Record) -> Result<Self> {
        r.verify().await?;
        let i = &r.info;
        let mut child = Command::new(managed_tmux_program())
            .args([
                "-N",
                "-S",
                &i.socket,
                "-f",
                "/dev/null",
                "-C",
                "attach-session",
                "-f",
                "ignore-size",
                "-t",
                &i.session_id,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let mut reader = BufReader::new(child.stdout.take().unwrap()).split(b'\n');
        tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(line) = reader.next_segment().await? {
                if line.starts_with(b"%session-changed ") {
                    return Ok::<_, anyhow::Error>(());
                }
            }
            anyhow::bail!("CONTROL_FAILED")
        })
        .await??;
        let buffer = Arc::new(Mutex::new(Buffer::default()));
        let sink = buffer.clone();
        let recording = Arc::new(Mutex::new(Buffer::default()));
        let frames = recording.clone();
        let prefix = format!("%output {} ", i.pane_id);
        let task = tokio::spawn(async move {
            while let Ok(Some(line)) = reader.next_segment().await {
                if let Some(payload) = line.strip_prefix(prefix.as_bytes()) {
                    let bytes = decode(payload);
                    sink.lock().unwrap().push(&bytes);
                    frames.lock().unwrap().push(&bytes);
                }
            }
            let _ = child.kill().await;
        });
        Ok(Self {
            buffer,
            task,
            recording,
        })
    }
    pub fn drain_recording(&self) -> Value {
        self.recording.lock().unwrap().take()
    }
    pub fn recv(&self) -> Result<Value> {
        ensure!(!self.task.is_finished(), "CONTROL_LOST");
        Ok(self.buffer.lock().unwrap().take())
    }
}
fn decode(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while !data.is_empty() {
        if data.len() >= 4
            && data[0] == b'\\'
            && data[1] <= b'3'
            && data[1..4].iter().all(|b| (b'0'..=b'7').contains(b))
        {
            out.push((data[1] - 48) * 64 + (data[2] - 48) * 8 + (data[3] - 48));
            data = &data[4..];
        } else {
            out.push(data[0]);
            data = &data[1..]
        }
    }
    out
}
pub fn clean(data: &str) -> String {
    static ANSI: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07]*\x07)|[\x00-\x09\x0b-\x1f\x7f]").unwrap()
    });
    let plain = ANSI.replace_all(data, "");
    credentials(&plain)
}
pub fn credentials(visible: &str) -> String {
    static SECRET: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)(?:password|passwd|token|secret|api[_-]?key|authorization)["']?\s*[:=]\s*[^\n]*|bearer\s+\S+|(?:sk-|ghp_|rsk_)[\w-]{8,}|/[^ \n'"]*tmux-mcp-[^ \n'"]+"#).unwrap()
    });
    SECRET.replace_all(visible, "[REDACTED]").into_owned()
}
pub fn workspace(path: &str) -> Result<String> {
    let p = Path::new(path);
    ensure!(p.is_absolute() && p.is_dir(), "INVALID_WORKSPACE");
    let path = p
        .canonicalize()?
        .into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("INVALID_WORKSPACE"))?;
    ensure!(!path.chars().any(char::is_control), "INVALID_WORKSPACE");
    Ok(path)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn control_frames() {
        assert_eq!(decode(br"\377"), vec![255]);
        let mut b = Buffer::default();
        b.push(&decode(br"hello\015\012pass"));
        assert_eq!(b.take()["output"], "hello\n");
        b.push(&decode(br"word=hidden\012foo\134bar\012"));
        assert_eq!(b.take()["output"], "[REDACTED]\nfoo\\bar\n");
    }
}
