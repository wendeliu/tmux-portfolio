//! Local Readline editor in front of an unmodified interactive SSH client.
mod prompt;
use anyhow::{ensure, Result};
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
    time::Duration,
};
use tokio::{
    io::unix::AsyncFd,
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

pub fn run(args: Vec<OsString>) -> Result<i32> {
    let mut ssh = Command::new("ssh");
    if !login(&args)
        || !io::stdin().is_terminal()
        || !io::stdout().is_terminal()
        || !super::active()
    {
        return Err(ssh.args(args).exec().into());
    }
    ssh.args(args);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(relay(ssh))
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

// Both children have their own controlling terminal. SSH gets the original
// argument list. Only the local editor has a private stdout pipe.
fn spawn(
    mut command: Command,
    attr: &Termios,
    capture: bool,
) -> Result<(AsyncFd<File>, tokio::process::Child)> {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let path = ptsname(&master, Vec::new())?;
    let slave = File::options()
        .read(true)
        .write(true)
        .custom_flags(OFlags::NOCTTY.bits() as i32)
        .open(OsStr::from_bytes(path.to_bytes()))?;
    tcsetattr(&slave, OptionalActions::Now, attr)?;
    tcsetwinsize(&slave, tcgetwinsize(io::stdin())?)?;
    let master = nonblocking(File::from(master))?;
    command
        .stdin(slave.try_clone()?)
        .stdout(if capture {
            Stdio::piped()
        } else {
            slave.try_clone()?.into()
        })
        .stderr(slave);
    // SAFETY: only setsid and ioctl on the child's already redirected stdin.
    unsafe {
        command.pre_exec(|| {
            rustix::process::setsid()?;
            rustix::process::ioctl_tiocsctty(std::os::fd::BorrowedFd::borrow_raw(0))?;
            Ok(())
        });
    }
    let child = tokio::process::Command::from(command)
        .kill_on_drop(true)
        .spawn()?;
    Ok((master, child))
}

async fn read_pty(fd: &AsyncFd<File>, buf: &mut [u8]) -> io::Result<usize> {
    match read(fd, buf).await {
        Err(e) if e.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error()) => Ok(0),
        other => other,
    }
}

async fn edit(
    tty: &AsyncFd<File>,
    attr: &Termios,
    mut initial: Vec<u8>,
    output: &mut impl Write,
) -> Result<Vec<u8>> {
    let script =
        include_str!("ssh-editor.bash").replace("@READLINE@", include_str!("readline.bash"));
    let mut bash = Command::new("/bin/bash");
    bash.args(["--noprofile", "--norc", "-c", &script, "copilot-editor"])
        .arg(std::env::current_exe()?)
        .env_remove("BASH_ENV")
        .env("INPUTRC", "/dev/null");
    let (master, editor) = spawn(bash, attr, true)?;
    let mut resize = signal(SignalKind::window_change())?;
    output.write_all(b"\r\n")?;
    let pump = async {
        let mut incoming = [0; 16384];
        let mut keys = [0; 8192];
        // Wait for Readline to enter editing mode before replaying the
        // trigger. Otherwise a fast paste can hit the canonical tty driver.
        let mut ready = false;
        loop {
            tokio::select! {
                _ = resize.recv() => tcsetwinsize(master.get_ref(), tcgetwinsize(io::stdin())?)?,
                n = read_pty(&master, &mut incoming) => {
                    let n = n?;
                    if n == 0 { break; }
                    ready |= incoming[..n].contains(&b'>');
                    output.write_all(&incoming[..n])?;
                    output.flush()?;
                }
                n = write(&master, &initial), if ready && !initial.is_empty() => {
                    initial.drain(..n?);
                }
                n = read(tty, &mut keys), if initial.is_empty() => {
                    let n = n?;
                    ensure!(n > 0, "terminal disconnected");
                    initial.extend_from_slice(&keys[..n]);
                }
            }
        }
        Ok::<_, anyhow::Error>(())
    };
    let (_, result) = tokio::try_join!(pump, async { Ok(editor.wait_with_output().await?) })?;
    // The local Readline chat binding consumed the question. Keep the
    // original SSH prompt armed without sending it even an empty Enter.
    if result.status.code() == Some(42) {
        output.write_all(b"\r\x1b[K")?;
        return Ok(Vec::new());
    }
    if !result.status.success()
        || result.stdout.starts_with(b"//")
        || result.stdout.starts_with(b"??")
        || result.stdout.iter().any(u8::is_ascii_control)
    {
        return Ok(vec![3]);
    }
    // Remove the accepted local line before SSH echoes the confirmed command.
    output.write_all(b"\x1b[A\r\x1b[K")?;
    let mut line = result.stdout;
    line.push(b'\r');
    Ok(line)
}

async fn relay(ssh: Command) -> Result<i32> {
    let stdin = io::stdin();
    let attr = tcgetattr(&stdin)?;
    let tty = nonblocking(File::open("/dev/tty")?)?;
    let mut resize = signal(SignalKind::window_change())?;
    let mut raw = attr.clone();
    raw.make_raw();
    tcsetattr(&stdin, OptionalActions::Now, &raw)?;
    let restore = Restore(attr);
    let (master, mut child) = spawn(ssh, &restore.0, false)?;
    let mut output = io::stdout().lock();
    let mut incoming = [0; 16384];
    let mut keys = [0; 8192];
    let mut queue = Vec::new();
    let mut prompt = prompt::Prompt::default();
    loop {
        tokio::select! {
            _ = resize.recv() => tcsetwinsize(master.get_ref(), tcgetwinsize(&stdin)?)?,
            _ = tokio::time::sleep(Duration::from_millis(100)), if prompt.partial_escape() => {
                prompt.flush(&mut queue);
            }
            n = read(&tty, &mut keys), if queue.is_empty() => {
                let n = n?;
                if n == 0 { break; }
                if !prompt.visible_prefix().is_empty() {
                    output.write_all(b"\x08 \x08")?;
                }
                if let Some(initial) = prompt.input(&keys[..n], &mut queue) {
                    let line = tokio::select! {
                        status = child.wait() => return Ok(status?.code().unwrap_or(255)),
                        result = edit(&tty, &restore.0, initial, &mut output) => result?,
                    };
                    if prompt.bracketed {
                        output.write_all(b"\x1b[?2004h")?;
                    }
                    if !line.is_empty() {
                        prompt.submitted();
                        queue.extend_from_slice(&line);
                    }
                } else {
                    output.write_all(prompt.visible_prefix())?;
                }
                output.flush()?;
            }
            n = write(&master, &queue), if !queue.is_empty() => {
                let n = n?;
                if n == 0 { break; }
                queue.drain(..n);
            }
            n = read_pty(&master, &mut incoming) => {
                let n = n?;
                if n == 0 { break; }
                prompt.output(&incoming[..n]);
                output.write_all(&incoming[..n])?;
                output.flush()?;
            }
        }
    }
    Ok(child.wait().await?.code().unwrap_or(255))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_interactive_destinations_use_the_relay() {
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
}
