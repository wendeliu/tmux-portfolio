//! Desktop/service compatibility and handoff. The desktop owns the replacement
//! process; no tmux client is detached and no terminal receives input here.
use crate::{core::Admin, local, request, settings::Settings};
use anyhow::{bail, ensure, Context, Result};
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::File,
    io::{BufRead, BufReader, ErrorKind, Write},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const PROTOCOL: u64 = 1;
pub const CAPABILITIES: &[&str] = &[
    "mcp.streamable-http",
    "tmux.restore",
    "restart.guarded",
    "mcp.agent-trust",
    #[cfg(target_os = "linux")]
    "srpc.discovery.v1",
];

#[derive(PartialEq, Debug, Clone, Copy)]
pub enum Compatibility {
    Current,
    Upgrade,
    Newer,
    Unknown,
}

pub fn missing(state: &Value) -> Vec<&'static str> {
    CAPABILITIES
        .iter()
        .copied()
        .filter(|name| {
            !state["capabilities"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == *name))
        })
        .collect()
}

fn legacy(state: &Value) -> bool {
    [
        "serviceId",
        "serviceVersion",
        "protocolVersion",
        "capabilities",
    ]
    .iter()
    .all(|key| state.get(key).is_none())
        && state["configPath"].is_string()
        && state["appearance"].is_object()
        && ["sessions", "agents", "pending"]
            .iter()
            .all(|key| state[key].is_array())
}

pub fn compatibility(state: &Value) -> Compatibility {
    if legacy(state) {
        return Compatibility::Upgrade;
    }
    let Some(version) = state["serviceVersion"]
        .as_str()
        .and_then(|s| Version::parse(s).ok())
    else {
        return Compatibility::Unknown;
    };
    let desktop = Version::parse(VERSION).expect("Cargo package version");
    if version > desktop
        || state["protocolVersion"]
            .as_u64()
            .is_some_and(|v| v > PROTOCOL)
    {
        return Compatibility::Newer;
    }
    if state["serviceId"].as_str().is_none_or(str::is_empty) {
        return Compatibility::Unknown;
    }
    if version != desktop || state["protocolVersion"] != PROTOCOL || !missing(state).is_empty() {
        return Compatibility::Upgrade;
    }
    Compatibility::Current
}

// 2026-12-22 目的 避免只运行 S-RPC 的旧后台被桌面启动时误判为空闲。
// 思路 在原有普通会话、Agent、待审批和传输检查之外读取 activeSrpcSessions。
// 该值非零时，桌面保留服务版本提示，等待用户处理或明确选择重启；没有该字段的旧版按零处理。
pub fn idle(state: &Value) -> bool {
    ["sessions", "agents", "pending"]
        .iter()
        .all(|key| state[key].as_array().is_some_and(Vec::is_empty))
        && state["activeTransfers"].as_u64().unwrap_or(0) == 0
        && state["activeSrpcSessions"].as_u64().unwrap_or(0) == 0
}

#[derive(Serialize, Deserialize)]
pub struct Resume {
    pub port: u16,
    pub config: PathBuf,
}

pub enum Notice {
    Upgraded(String),
    Failed(String),
}

pub fn startup() -> Result<(Value, Option<Notice>)> {
    let state = match request(Admin::Status) {
        Ok(state) => state,
        Err(e)
            if e.downcast_ref::<std::io::Error>().is_some_and(|e| {
                matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused)
            }) =>
        {
            // Another desktop may be between stopping and rebinding the socket.
            let lock = upgrade_lock()?;
            lock.lock()?;
            if let Ok(current) = request(Admin::Status) {
                current
            } else {
                return Ok((wait(spawn(false)?, None)?, None));
            }
        }
        Err(e) => return Err(e),
    };
    if compatibility(&state) == Compatibility::Upgrade && idle(&state) {
        return Ok(match restart(&state, true) {
            Ok(new) => (
                new,
                Some(Notice::Upgraded(
                    state["serviceVersion"].as_str().unwrap_or_default().into(),
                )),
            ),
            Err(err) => (
                request(Admin::Status).unwrap_or(state),
                Some(Notice::Failed(format!("{err:#}"))),
            ),
        });
    }
    Ok((state, None))
}

fn spawn(resume: bool) -> Result<Child> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args(["serve", "--background"])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if resume {
        cmd.arg("--resume")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    Ok(cmd.spawn()?)
}

fn wait(mut child: Child, previous: Option<&Value>) -> Result<Value> {
    let until = Instant::now() + Duration::from_secs(30);
    let result = loop {
        if let Ok(status) = request(Admin::Status) {
            if previous.is_none_or(|old| status["serviceId"] != old["serviceId"]) {
                break Ok(status);
            }
        }
        if child.try_wait()?.is_some() {
            bail!("Service startup failed. Run tmux-portfolio serve for diagnostics.")
        }
        if Instant::now() >= until {
            break Err(anyhow::anyhow!(
                "Service startup timed out. Check tmux-portfolio status."
            ));
        }
        thread::sleep(Duration::from_millis(100));
    };
    thread::spawn(move || child.wait());
    result
}

fn upgrade_lock() -> Result<File> {
    Ok(File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(local::data()?.join("upgrade.lock"))?)
}

pub fn restart(expected: &Value, idle_only: bool) -> Result<Value> {
    let dir = local::data()?;
    let lock = upgrade_lock()?;
    lock.try_lock().context("Restart already in progress")?;
    // Two desktops can share a runtime socket but use different XDG data
    // directories. Never leave the old terminal registry behind in that case.
    let registry_lock = File::open(dir.join("service.lock"))?;
    ensure!(
        matches!(
            registry_lock.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ),
        "The service uses a different data directory. Check XDG_DATA_HOME."
    );
    let state = request(Admin::Status)?;
    ensure!(
        ["serviceId", "url", "configPath", "serviceVersion"]
            .iter()
            .all(|key| state[key] == expected[key]),
        "SERVICE_CHANGED"
    );
    let mode = compatibility(&state);
    ensure!(
        matches!(mode, Compatibility::Current | Compatibility::Upgrade),
        "Refusing to replace a newer or unidentified service"
    );
    ensure!(
        !idle_only || (mode == Compatibility::Upgrade && idle(&state)),
        "SERVICE_BUSY"
    );
    ensure!(
        state["pending"].as_array().is_some_and(Vec::is_empty),
        "SERVICE_BUSY"
    );
    let port = state["url"]
        .as_str()
        .and_then(|v| v.strip_prefix("http://127.0.0.1:"))
        .and_then(|v| v.strip_suffix("/api/mcp"))
        .and_then(|v| v.parse::<u16>().ok())
        .filter(|v| *v != 0)
        .context("Invalid local service URL")?;
    let config = PathBuf::from(
        state["configPath"]
            .as_str()
            .context("Missing configuration path")?,
    );
    ensure!(config.is_absolute(), "Invalid configuration path");
    let (mut settings, policy) = Settings::existing(config.clone(), &dir)?;
    settings.set_env_key(
        &policy.config.ai.api_url,
        std::env::var("AI_REVIEW_API_KEY")
            .unwrap_or_default()
            .trim()
            .into(),
    )?;
    let payload = serde_json::to_vec(&Resume { port, config })?;

    // Start the new executable first. EOF without a handoff cancels it.
    let mut child = spawn(true)?;
    let handoff = (|| -> Result<Vec<String>> {
        let mut input = child.stdin.take().context("Missing handoff pipe")?;
        // Wait for the child to initialize its runtime, verify prerequisites
        // and confirm its version before committing to a shutdown.
        let mut ready = String::new();
        BufReader::new(child.stdout.take().context("Missing startup pipe")?)
            .read_line(&mut ready)
            .context("Cannot start the replacement. Check tmux and Bash.")?;
        ensure!(
            ready.trim() == VERSION,
            "Replacement version changed. Reopen the desktop."
        );
        let sessions = if legacy(&state) {
            // Older releases do not implement conditional stop. Pin the stop
            // request to this exact socket and recheck activity immediately.
            let stream = local::connect_admin()?;
            let stats = request(Admin::Stats)?;
            let latest = request(Admin::Status)?;
            ensure!(
                legacy(&latest)
                    && latest["url"] == state["url"]
                    && latest["configPath"] == state["configPath"],
                "SERVICE_CHANGED"
            );
            ensure!(
                (!idle_only || idle(&latest))
                    && latest["pending"] == serde_json::json!([])
                    && stats["activeTransfers"] == 0,
                "SERVICE_BUSY"
            );
            let ids = latest["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|s| s["sessionId"].as_str().map(String::from))
                .collect();
            local::exchange(stream, Admin::Stop)?;
            ids
        } else {
            let id = state["serviceId"]
                .as_str()
                .context("Missing service identity")?;
            let ack = request(Admin::PrepareRestart {
                service_id: id.into(),
                idle_only,
            })?;
            serde_json::from_value(ack["sessions"].clone())?
        };
        input.write_all(&payload)?;
        Ok(sessions)
    })();
    let sessions = match handoff {
        Ok(ids) => ids,
        Err(e) => {
            let _ = child.wait();
            return Err(e);
        }
    };
    let new = wait(child, Some(&state))?;
    ensure!(
        compatibility(&new) == Compatibility::Current
            && new["url"] == state["url"]
            && new["configPath"] == state["configPath"],
        "Service identity or capabilities changed"
    );
    let restored = new["sessions"].as_array().context("Missing session list")?;
    ensure!(
        sessions
            .iter()
            .all(|id| restored.iter().any(|s| s["sessionId"] == id.as_str())),
        "Some terminals exited or could not be restored. Check tmux-portfolio health."
    );
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn status() -> Value {
        json!({"serviceId":"instance", "serviceVersion":VERSION,
            "protocolVersion":PROTOCOL, "capabilities":CAPABILITIES,
            "sessions":[], "pending":[], "agents":[], "activeTransfers":0})
    }

    #[test]
    fn compare_version_protocol_and_required_capabilities_independently() {
        let mut state = status();
        state["capabilities"]
            .as_array_mut()
            .unwrap()
            .push(json!("extra"));
        assert_eq!(compatibility(&state), Compatibility::Current);
        state["capabilities"] = json!([]);
        assert_eq!(compatibility(&state), Compatibility::Upgrade);
        assert_eq!(missing(&state), CAPABILITIES);
        for (key, value, expected) in [
            ("serviceVersion", json!("0.4.0"), Compatibility::Upgrade),
            ("serviceVersion", json!("999.0.0"), Compatibility::Newer),
            ("protocolVersion", json!(PROTOCOL + 1), Compatibility::Newer),
            (
                "protocolVersion",
                json!(PROTOCOL - 1),
                Compatibility::Upgrade,
            ),
            ("serviceVersion", json!("invalid"), Compatibility::Unknown),
            ("serviceId", Value::Null, Compatibility::Unknown),
        ] {
            let mut state = status();
            state[key] = value;
            assert_eq!(compatibility(&state), expected);
        }
    }

    #[test]
    fn recognize_legacy_portfolio_and_require_idle_status_for_automatic_restart() {
        let legacy = json!({"configPath":"/test/config.json","appearance":{},
            "sessions":[],"agents":[],"pending":[]});
        assert_eq!(compatibility(&legacy), Compatibility::Upgrade);
        assert!(idle(&legacy));
        assert_eq!(compatibility(&json!({})), Compatibility::Unknown);
        assert!(!idle(&Value::Null));
        for key in ["agents", "pending", "sessions"] {
            let mut state = legacy.clone();
            state[key] = json!([{}]);
            assert!(!idle(&state));
        }
        // 2026-12-22 目的 防止以后修改空闲规则时漏掉 S-RPC 会话。
        // 思路 每次从空闲状态出发，只把一种活跃计数设为一。分别验证文件传输和单个 S-RPC
        // 会话都足以阻止自动重启，同时保留上面的旧版本兼容断言。
        for key in ["activeTransfers", "activeSrpcSessions"] {
            let mut state = status();
            state[key] = json!(1);
            assert!(!idle(&state));
        }
    }
}
