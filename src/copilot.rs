//! Interactive Bash helper and cancellable local command generation.
pub mod ssh;
use crate::{core::Shared, local, reviewer};
use anyhow::{ensure, Context, Result};
use rustix::termios::{tcflush, QueueSelector};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    io::{self, Read, Write},
    time::Duration,
};
use tmux_mcp_rs::tmux::shell_single_quote;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
};

pub const PREFIX: &[u8] = b"portfolio-copilot-v1 ";
const SYSTEM: &str = "Translate the user's request into a single editable Bash command. Return only the command as plain text on one line, without a prompt, Markdown, explanations or control characters. Prefer simple non-destructive commands. For example, for 查看当前目录空间占用 return du -h -d1.";
const LIMIT: usize = 8192;

pub fn bash_rc() -> Result<String> {
    let exe = std::env::current_exe()?;
    let quoted = shell_single_quote(exe.to_str().context("Invalid executable path")?);
    Ok(include_str!("copilot.bash")
        .replace("@READLINE@", include_str!("copilot/readline.bash"))
        .replace("@PORTFOLIO@", &quoted))
}

#[derive(Serialize, Deserialize)]
struct Request {
    socket: String,
    prompt: String,
}

#[derive(Serialize, Deserialize)]
enum Reply {
    Generating,
    Pass,
    Keep,
    Command(String),
    Failed(String),
}

fn command(value: &Value, key: &str) -> Result<String> {
    let text = value["command"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| reviewer::message_text(value))
        .context("AI_PARSE")?;
    let line = text.trim_matches(' ');
    ensure!(
        !line.is_empty()
            && line.len() <= LIMIT
            && !line.starts_with("//")
            && !line.starts_with("$ ")
            && !line.contains("```")
            && !line.chars().any(|c| c.is_control()
                || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
            && (key.is_empty() || !line.contains(key)),
        "AI_INVALID_COMMAND"
    );
    Ok(line.to_owned())
}

async fn generate(
    stream: &mut BufReader<UnixStream>,
    state: Shared,
    req: Request,
) -> Result<Reply> {
    // Never hold the service lock during tmux probes or model I/O.
    let (record, cfg, key) = state.lock().await.copilot_target(&req.socket)?;
    let writers = record.clients().await?.writers;
    if writers.is_empty() {
        // Unattended MCP exec/send must retain Bash's normal Enter behavior.
        return Ok(if record.personal {
            Reply::Keep
        } else {
            Reply::Pass
        });
    }
    ensure!(cfg.copilot_enabled, "COPILOT_DISABLED");
    let prompt = req.prompt.trim();
    if prompt.is_empty() {
        return Ok(Reply::Keep);
    }
    ensure!(
        req.prompt.len() <= LIMIT && !req.prompt.chars().any(char::is_control),
        "COPILOT_SINGLE_LINE"
    );
    let mut progress = serde_json::to_vec(&Reply::Generating)?;
    progress.push(b'\n');
    stream.get_mut().write_all(&progress).await?;
    // Ctrl+C closes the helper's socket. Dropping the future stops the HTTP request.
    let value = tokio::select! {
        biased;
        _ = stream.read_u8() => return Ok(Reply::Keep),
        result = cfg.generate(SYSTEM, prompt, &key) => result?,
    };
    let line = command(&value, &key)?;
    ensure!(
        record.clients().await?.writers == writers,
        "SESSION_CHANGED"
    );
    Ok(Reply::Command(line))
}

pub async fn serve(mut stream: BufReader<UnixStream>, state: Shared, frame: &[u8]) -> Result<()> {
    ensure!(
        frame.ends_with(b"\n") && frame.len() <= LIMIT * 8,
        "INVALID_ARGUMENTS"
    );
    let req = serde_json::from_slice(frame)?;
    let reply = generate(&mut stream, state, req)
        .await
        .unwrap_or_else(|e| Reply::Failed(e.to_string()));
    match stream
        .get_mut()
        .write_all(&serde_json::to_vec(&reply)?)
        .await
    {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => Ok(result?),
    }
}

fn connect(prompt: String, timeout: Duration) -> Result<std::os::unix::net::UnixStream> {
    let tmux = std::env::var("TMUX")?;
    let socket = tmux
        .rsplitn(3, ',')
        .nth(2)
        .context("Missing tmux socket")?
        .to_owned();
    let mut stream = local::connect_admin()?;
    stream.set_read_timeout(Some(timeout))?;
    stream.write_all(PREFIX)?;
    serde_json::to_writer(&mut stream, &Request { socket, prompt })?;
    stream.write_all(b"\n")?;
    Ok(stream)
}

// A blank request checks live configuration and writable attachment without
// starting a model call. An offline backend should not block an SSH login.
fn active() -> bool {
    connect(String::new(), Duration::from_secs(2))
        .and_then(|stream| Ok(serde_json::from_reader(stream.take(65536))?))
        .is_ok_and(|reply| matches!(reply, Reply::Keep))
}

pub fn client() -> Result<()> {
    let mut prompt = String::new();
    io::stdin()
        .take((LIMIT + 2) as u64)
        .read_to_string(&mut prompt)?;
    ensure!(prompt.pop() == Some('\n'), "Copilot input too long");
    let stream = connect(prompt, Duration::from_secs(70))?;
    let mut replies = serde_json::Deserializer::from_reader(io::BufReader::new(stream.take(65536)))
        .into_iter::<Reply>();
    let mut reply = replies.next().context("Copilot disconnected")??;
    if matches!(reply, Reply::Generating) {
        eprint!("Copilot ...  (Ctrl+C)");
        let next = replies.next();
        eprint!("\r\x1b[K");
        reply = next.context("Copilot disconnected")??;
    }
    match reply {
        Reply::Pass => print!("pass"),
        Reply::Keep | Reply::Generating => (),
        Reply::Failed(code) => eprintln!("Copilot: {code}"),
        Reply::Command(line) => {
            // Discard typeahead from before the suggestion was visible, especially Enter.
            tcflush(std::fs::File::open("/dev/tty")?, QueueSelector::IFlush)?;
            print!("command:{line}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_one_editable_command_across_model_formats() {
        for value in [
            json!({"command":"du -h -d1"}),
            json!({"choices":[{"message":{"content":"du -h -d1"}}]}),
            json!({"content":[{"type":"text","text":"du -h -d1"}]}),
        ] {
            assert_eq!(command(&value, "").unwrap(), "du -h -d1");
        }
        assert_eq!(
            command(&json!({"text":"printf '%s' '中文' | wc -c"}), "").unwrap(),
            "printf '%s' '中文' | wc -c"
        );
    }

    #[test]
    fn rejects_invisible_input_prompt_echo_and_review_decisions() {
        for text in [
            "",
            "   ",
            "//echo",
            "$ echo",
            "echo\n",
            "echo a\recho b",
            "ls\t",
            "ls\0",
            "ls\x1b[2J",
            "ls\u{202e}",
            "echo private-key",
            &"a".repeat(LIMIT + 1),
        ] {
            assert!(
                command(&json!({"text":text}), "private-key").is_err(),
                "{text:?}"
            );
        }
        assert!(command(&json!({"decision":"approve"}), "").is_err());
        assert!(command(
            &json!({"content":[{"text":"echo a"},{"text":"echo b"}]}),
            ""
        )
        .is_err());
    }
}
