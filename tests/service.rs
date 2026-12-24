// Real Streamable HTTP, admin IPC, and separate private tmux servers.
// Run with cargo test --test service -- --ignored on Linux or macOS with tmux.
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{Shutdown, TcpStream},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::Duration,
};
use tmux_mcp_rs::tmux::managed_tmux_program;
const BIN: &str = env!("CARGO_BIN_EXE_tmux-portfolio");
struct Server {
    dir: tempfile::TempDir,
    child: Child,
    addr: String,
    sockets: Vec<String>,
}
fn launcher(dir: &tempfile::TempDir) -> Command {
    let bin = dir.path().join("tmux-portfolio");
    if !bin.exists() && fs::hard_link(BIN, &bin).is_err() {
        assert!(Command::new("/usr/bin/cp")
            .arg(BIN)
            .arg(&bin)
            .status()
            .unwrap()
            .success());
    }
    let mut cmd = Command::new(bin);
    cmd.env_clear()
        .env("HOME", dir.path())
        .env("XDG_RUNTIME_DIR", dir.path())
        .env("XDG_DATA_HOME", dir.path())
        .env("LANG", "C.UTF-8");
    cmd
}
fn start(dir: &tempfile::TempDir) -> (Child, String) {
    let mut c = launcher(dir)
        .args(["serve", "--port", "0"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut url = String::new();
    BufReader::new(c.stdout.take().unwrap())
        .read_line(&mut url)
        .unwrap();
    assert!(url.starts_with("http://127.0.0.1:"));
    (c, url.split('/').nth(2).unwrap().into())
}
impl Server {
    fn new() -> Self {
        #[cfg(target_os = "linux")]
        let dir = tempfile::tempdir().unwrap();
        #[cfg(target_os = "macos")]
        let dir = tempfile::tempdir_in("/private/tmp").unwrap();
        let (child, addr) = start(&dir);
        let mut s = Self {
            child,
            dir,
            addr,
            sockets: vec![],
        };
        assert_eq!(s.status()["sessions"], json!([]));
        s
    }
    fn restart(&mut self) {
        self.admin(json!({"action":"stop"}));
        assert!(self.child.wait().unwrap().success());
        (self.child, self.addr) = start(&self.dir);
    }
    fn admin(&mut self, body: Value) -> Value {
        let p = self.dir.path().join("tmuxserver/admin.sock");
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let mut stream = UnixStream::connect(p).unwrap();
        stream.write_all(body.to_string().as_bytes()).unwrap();
        stream.shutdown(Shutdown::Write).unwrap();
        let v: Value = serde_json::from_reader(stream).unwrap();
        if let Some(sock) = v["result"]["info"]["socket"].as_str() {
            self.sockets.push(sock.into());
        }
        v
    }
    fn status(&mut self) -> Value {
        self.admin(json!({"action":"status"}))["result"].clone()
    }
    fn decide(&mut self, id: &Value, yes: bool) -> Value {
        self.admin(json!({"action":"decide","id":id,"approve":yes,"workspace":self.dir.path()}))
    }
    fn remember(&mut self, id: &Value) -> Value {
        self.admin(json!({"action":"connect","id":id,"readonly":true}))["result"]["info"].clone()
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        for socket in &self.sockets {
            if std::path::Path::new(socket).exists() {
                let _ = Command::new(managed_tmux_program())
                    .args(["-N", "-S", socket, "kill-server"])
                    .status();
            }
        }
        if let Ok(db) = rusqlite::Connection::open(self.dir.path().join("tmuxserver/state.sqlite3"))
        {
            if let Ok(mut q) = db.prepare("SELECT record FROM terminals") {
                let records = q.query_map([], |r| r.get::<_, String>(0)).unwrap();
                for row in records.flatten() {
                    if let Ok(r) = serde_json::from_str::<Value>(&row) {
                        if let Some(socket) = r["info"]["socket"].as_str() {
                            let _ = Command::new(managed_tmux_program())
                                .args(["-N", "-S", socket, "kill-server"])
                                .output();
                        }
                    }
                }
            }
        }
    }
}
struct Agent {
    addr: String,
    key: String,
}
impl Agent {
    fn new(s: &Server) -> Self {
        let mut a = Agent {
            addr: s.addr.clone(),
            key: String::new(),
        };
        let (h,v)=a.http("POST",json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"same","version":"1"}}}),"");
        assert!(v["result"]["capabilities"]["tools"].is_object(), "{h} {v}");
        assert_eq!(v["result"]["serverInfo"]["name"], "tmux-portfolio");
        assert_eq!(v["result"]["serverInfo"]["title"], "tmux portfolio");
        a.key = h
            .lines()
            .find_map(|l| l.strip_prefix("mcp-session-id: "))
            .unwrap()
            .into();
        a.http(
            "POST",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            "",
        );
        a
    }
    fn http(&self, method: &str, payload: Value, extra: &str) -> (String, Value) {
        let mut sock = TcpStream::connect(&self.addr).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
        let body = if method == "DELETE" {
            String::new()
        } else {
            payload.to_string()
        };
        let key = if self.key.is_empty() {
            String::new()
        } else {
            format!("Mcp-Session-Id: {}\r\n", self.key)
        };
        write!(sock,"{method} /api/mcp HTTP/1.1\r\nHost: {}\r\n{extra}{key}Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",self.addr,body.len()).unwrap();
        let mut raw = String::new();
        sock.read_to_string(&mut raw).unwrap();
        let (h, body) = raw.split_once("\r\n\r\n").unwrap();
        let value = body
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .find_map(|l| serde_json::from_str(l.trim()).ok())
            .unwrap_or(Value::Null);
        (h.to_string(), value)
    }
    fn call(&self, name: &str, args: Value) -> Value {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(10);
        let rpc = NEXT.fetch_add(1, Ordering::Relaxed);
        let (h,v)=self.http("POST",json!({"jsonrpc":"2.0","id":rpc,"method":"tools/call","params":{"name":name,"arguments":args}}),"");
        assert_eq!(v["id"], rpc);
        assert!(
            v["result"]["structuredContent"].is_object(),
            "{name}: {h} {v}"
        );
        v["result"]["structuredContent"].clone()
    }
    fn status(&self, id: &Value) -> Value {
        self.call("relay.status", json!({"requestId":id}))
    }
    fn open_in_test_dir(&self, s: &mut Server, mut args: Value) -> Value {
        args["workspace"] = json!(s.dir.path());
        self.approved(s, "shell.open", args)
    }
    fn approved(&self, s: &mut Server, name: &str, args: Value) -> Value {
        let v = self.call(name, args);
        assert_eq!(v["status"], "pending", "{v}");
        let id = &v["requestId"];
        let reply = s.decide(id, true);
        assert!(reply["error"].is_null(), "{reply}");
        self.status(id)
    }

    fn screen_containing(&self, id: &Value, expected: &str) -> Value {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let screen = self.call("shell.capture", json!({"sessionId":id}));
            if screen["output"].as_str().unwrap().contains(expected) {
                return screen;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "expected {expected:?} in {screen}"
            );
            sleep(Duration::from_millis(35));
        }
    }
}
#[test]
#[ignore]
fn workspace_required_before_approval_and_reuse() {
    let mut s = Server::new();
    let a = Agent::new(&s);
    let help = a.call("relay.help", json!({"tool":"shell.open"}));
    assert!(help["inputSchema"]["required"]
        .as_array()
        .unwrap()
        .contains(&json!("workspace")));
    assert!(help["example"]["arguments"]["workspace"]
        .as_str()
        .unwrap()
        .starts_with('/'));
    for args in [
        json!({"purpose":"test"}),
        json!({"purpose":"test","target":s.dir.path()}),
        json!({"purpose":"test","workspace":" "}),
        json!({"purpose":"test","workspace":null}),
        json!({"purpose":"test","workspace":42}),
    ] {
        let err = a.call("shell.open", args);
        assert_eq!(err["error"], "INVALID_ARGUMENTS", "{err}");
        assert_eq!(err["field"], "workspace");
        assert!(err["solution"].as_str().unwrap().contains("workspace"));
    }
    for path in [
        ".",
        "~/project",
        "relative",
        "/work/../other",
        "/work/target\n",
    ] {
        let err = a.call("shell.open", json!({"purpose":"test","workspace":path}));
        assert_eq!(err["error"], "INVALID_WORKSPACE", "{err}");
    }
    assert_eq!(s.status()["pending"], json!([]));
    let first = a.open_in_test_dir(&mut s, json!({"purpose":"first"}));
    assert_eq!(first["workspace"], json!(s.dir.path()));
    let missing = a.call("shell.open", json!({"purpose":"reuse"}));
    assert_eq!(missing["field"], "workspace");
    assert_eq!(s.status()["pending"], json!([]));
    let other = s.dir.path().join("另一个 project");
    fs::create_dir(&other).unwrap();
    let args = json!({"purpose":"second","workspace":other});
    let r = a.call("shell.open", args.clone());
    assert_eq!(r["status"], "pending");
    assert_eq!(s.status()["pending"][0]["args"]["workspace"], json!(other));
    let wrong = s.decide(&r["requestId"], true);
    assert_eq!(wrong["error"], "WORKSPACE_CHANGED");
    assert_eq!(s.status()["sessions"].as_array().unwrap().len(), 1);
    let r = a.call("shell.open", args.clone());
    let approved = s.admin(json!({"action":"decide","id":r["requestId"],"approve":true}));
    assert_eq!(approved["result"]["status"], "approved", "{approved}");
    let second = a.status(&r["requestId"]);
    assert_eq!(second["workspace"], json!(other));
    assert_ne!(first["sessionId"], second["sessionId"]);
    assert_eq!(a.call("shell.open", args)["sessionId"], second["sessionId"]);
}

#[test]
#[ignore]
fn trusted_transport_is_not_an_agent_capability() {
    let mut s = Server::new();
    let a = Agent::new(&s);
    let (_, tools) = a.http(
        "POST",
        json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}),
        "",
    );
    for surface in [tools["result"].clone(), a.call("relay.help", json!({}))] {
        let info = surface.to_string().to_ascii_lowercase();
        assert!(!info.contains("srpc") && !info.contains("s-rpc"));
    }
    for tool in ["srpc.open", "srpc.send", "srpc.recv", "srpc.approve"] {
        assert!(a.call(tool, json!({}))["error"].is_string());
        assert!(s.admin(json!({"action":tool}))["error"].is_string());
    }
    for field in ["trusted", "srpc", "skipRedaction"] {
        let response = a.call(
            "shell.open",
            json!({"purpose":"test","workspace":s.dir.path(),(field):true}),
        );
        assert!(response["error"].is_string());
    }
    assert_eq!(s.status()["pending"], json!([]));
    assert_eq!(s.status()["sessions"], json!([]));
}

#[test]
#[ignore]
fn approval_ownership_lifecycle() {
    let mut s = Server::new();
    let a = Agent::new(&s);
    let b = Agent::new(&s);
    let (_, tools) = a.http(
        "POST",
        json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}),
        "",
    );
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 24);
    assert!(a
        .http("POST", json!({}), "Origin: https://untrusted.example\r\n")
        .0
        .contains("403"));
    let args = json!({"purpose":"build project","alias":"build","workspace":s.dir.path()});
    assert!(a.call("relay.targets", json!({}))["error"].is_string());
    assert!(a.call(
        "shell.open",
        json!({"workspace":s.dir.path(),"owner":"other","purpose":"spoof"})
    )["error"]
        .is_string());
    let first = a.call("shell.open", args.clone());
    assert_eq!(first["status"], "pending", "{first}");
    assert_eq!(first, a.call("shell.open", args.clone()));
    let id = &first["requestId"];
    assert!(b.status(id)["error"].is_string());
    assert_eq!(s.status()["sessions"], json!([]));
    assert_eq!(
        a.call("relay.status", json!({"requestId":id,"cancel":true}))["status"],
        "cancelled"
    );
    assert!(s.decide(id, true)["error"].is_string());
    let pending = a.call("shell.open", args.clone());
    s.decide(&pending["requestId"], false);
    assert_eq!(a.status(&pending["requestId"])["status"], "denied");
    assert_eq!(s.status()["sessions"], json!([]));
    let v = a.approved(&mut s, "shell.open", args.clone());
    let id = &v["sessionId"];
    assert!(id.is_string(), "{v}");
    let info = s.remember(id);
    assert!(s.decide(&v["requestId"], true)["error"].is_string());
    assert_eq!(a.call("shell.open", args)["sessionId"], *id);
    assert_eq!(
        a.call("shell.attach", json!({"alias":"build"}))["sessionId"],
        *id
    );
    assert_eq!(
        a.call(
            "shell.open",
            json!({"workspace":s.dir.path(),"purpose":"another","alias":"test"})
        )["status"],
        "pending"
    );
    assert_eq!(s.status()["sessions"].as_array().unwrap().len(), 1);
    for tool in [
        "shell.capture",
        "shell.attach",
        "shell.close",
        "shell.recv",
        "relay.history",
    ] {
        assert!(b.call(tool, json!({"sessionId":id}))["error"].is_string());
    }
    let task=a.approved(&mut s,"shell.exec",json!({"sessionId":id,"purpose":"test","command":"export TEST_VAR=works\ncat <<'END'\nhello world\nEND\nfalse"}));
    assert_eq!(task["status"], "approved", "{task}");
    assert!(task.get("exitCode").is_none() && task.get("output").is_none());
    a.screen_containing(id, "hello world");
    let second = a.approved(
        &mut s,
        "shell.exec",
        json!({"sessionId":id,"purpose":"verify","command":"echo persisted-$TEST_VAR"}),
    );
    assert_eq!(second["status"], "approved", "{second}");
    let screen = a.screen_containing(id, "persisted-works");
    assert!(
        screen["output"].as_str().unwrap().contains("hello world"),
        "{screen}"
    );
    assert!(!screen
        .to_string()
        .contains(info["socket"].as_str().unwrap()));
    let recv = a.call("shell.recv", json!({"sessionId":id}));
    assert!(
        recv["output"].as_str().unwrap().contains("hello world"),
        "{recv}"
    );
    assert_eq!(a.call("shell.recv", json!({"sessionId":id}))["output"], "");
    let pending = a.call(
        "shell.exec",
        json!({"sessionId":id,"purpose":"test","command":"echo should_not_run"}),
    );
    s.admin(json!({"action":"revoke","id":id}));
    assert!(s.decide(&pending["requestId"], true)["error"].is_string());
    assert!(a.call("shell.capture", json!({"sessionId":id}))["error"].is_string());
    let recover = json!({"sessionId":id,"recover":true,"purpose":"recover"});
    assert_eq!(
        b.approved(&mut s, "shell.attach", recover.clone())["sessionId"],
        *id
    );
    b.http("DELETE", Value::Null, "");
    sleep(Duration::from_millis(500));
    assert_eq!(s.status()["sessions"][0]["owner"], Value::Null);
    assert_eq!(
        a.approved(&mut s, "shell.attach", recover.clone())["sessionId"],
        *id
    );
    s.restart();
    let c = Agent::new(&s);
    assert_eq!(s.status()["sessions"][0]["owner"], Value::Null);
    assert_eq!(s.remember(id)["socket"], info["socket"]);
    assert_eq!(
        c.approved(&mut s, "shell.attach", recover)["sessionId"],
        *id
    );
    assert_eq!(
        c.call("shell.close", json!({"sessionId":id}))["status"],
        "closed"
    );
}

struct Viewer(Child);
impl Viewer {
    fn new(s: &Server, id: &Value, readonly: bool) -> Self {
        let id = id.as_str().unwrap();
        assert!(id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
        let mut c = Command::new("/usr/bin/script");
        c.env_clear()
            .env("TERM", "xterm-256color")
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", s.dir.path())
            .env("XDG_RUNTIME_DIR", s.dir.path())
            .env("XDG_DATA_HOME", s.dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::null());
        #[cfg(target_os = "linux")]
        {
            let arg = if readonly { "--readonly" } else { "" };
            c.env("BIN", BIN).args([
                "-qec",
                &format!("exec \"$BIN\" connect {id} {arg}"),
                "/dev/null",
            ]);
        }
        #[cfg(target_os = "macos")]
        {
            c.args(["-q", "/dev/null", BIN, "connect", id]);
            if readonly {
                c.arg("--readonly");
            }
        }
        Self(c.spawn().unwrap())
    }
}
impl Drop for Viewer {
    fn drop(&mut self) {
        if let Some(mut stdin) = self.0.stdin.take() {
            let _ = stdin.write_all(b"\x02d");
            sleep(Duration::from_millis(100));
        }
        for _ in 0..20 {
            if let Ok(Some(_)) = self.0.try_wait() {
                return;
            }
            sleep(Duration::from_millis(50));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn clients(s: &mut Server, readers: u64, writers: u64) {
    for _ in 0..150 {
        let state = s.status();
        let v = &state["sessions"][0];
        if v["readers"] == readers && v["writers"] == writers {
            return;
        }
        sleep(Duration::from_millis(60))
    }
    panic!(
        "expected {readers} readers, {writers} writers, got {}",
        s.status()
    );
}
#[test]
#[ignore]
fn real_tty_takeover() {
    let mut s = Server::new();
    let a = Agent::new(&s);
    let v = a.open_in_test_dir(&mut s, json!({"purpose":"tty test"}));
    let id = &v["sessionId"];
    s.remember(id);
    let reader = Viewer::new(&s, id, true);
    clients(&mut s, 1, 0);
    let args = json!({"sessionId":id,"purpose":"exclusive","command":"echo pending"});
    let pending = a.call("shell.exec", args.clone());
    assert_eq!(pending["status"], "pending");
    let one = Viewer::new(&s, id, false);
    clients(&mut s, 1, 1);
    let two = Viewer::new(&s, id, false);
    clients(&mut s, 1, 2);
    assert_eq!(
        a.call("shell.exec", args.clone())["error"],
        "SESSION_EXCLUSIVE"
    );
    assert!(a.call("shell.capture", json!({"sessionId":id}))["output"].is_string());
    drop(one);
    clients(&mut s, 1, 1);
    assert_eq!(
        a.call("shell.close", json!({"sessionId":id}))["error"],
        "SESSION_EXCLUSIVE"
    );
    drop(two);
    clients(&mut s, 1, 0);
    assert_eq!(a.status(&pending["requestId"])["status"], "taken_over");
    assert!(s.decide(&pending["requestId"], true)["error"].is_string());
    assert_eq!(a.call("shell.exec", args)["status"], "pending");
    drop(reader);
    clients(&mut s, 0, 0);
    assert_eq!(
        a.call("shell.close", json!({"sessionId":id}))["status"],
        "closed"
    );
}
#[test]
#[ignore]
fn file_approvals_and_revocation() {
    use sha2::{Digest, Sha256};
    let mut s = Server::new();
    let a = Agent::new(&s);
    let b = Agent::new(&s);
    let v = a.open_in_test_dir(&mut s, json!({"purpose":"files"}));
    let id = &v["sessionId"];
    s.remember(id);
    let bytes = b"hello";
    let hash = format!("{:x}", Sha256::digest(bytes));
    let req = json!({"sessionId":id,"path":"test","purpose":"approve bytes","phase":"begin","size":5,"sha256":hash});
    let task = a.approved(&mut s, "fs.upload", req);
    let chunk = json!({"sessionId":id,"taskId":task["taskId"],"phase":"chunk","offset":0,"contentBase64":"aGVsbG8="});
    assert!(b.call("fs.upload", chunk.clone())["error"].is_string());
    assert_eq!(a.call("fs.upload", chunk)["sha256"], hash);
    assert_eq!(fs::read(s.dir.path().join("test")).unwrap(), bytes);
    std::os::unix::fs::symlink("/tmp", s.dir.path().join("link")).unwrap();
    for path in ["link", "..", "/"] {
        assert!(a.call("fs.list", json!({"sessionId":id,"path":path}))["error"].is_string());
    }
    let task = a.approved(
        &mut s,
        "fs.download",
        json!({"sessionId":id,"purpose":"download","phase":"begin","path":"test"}),
    );
    s.admin(json!({"action":"revoke","id":id}));
    a.approved(
        &mut s,
        "shell.attach",
        json!({"sessionId":id,"purpose":"recover","recover":true}),
    );
    assert!(a.call(
        "fs.download",
        json!({"sessionId":id,"phase":"chunk","offset":0,"taskId":task["taskId"]})
    )["error"]
        .is_string());
    assert_eq!(
        a.call("shell.close", json!({"sessionId":id}))["status"],
        "closed"
    );
}

#[test]
#[ignore]
fn personal_session_cannot_be_claimed_and_natural_exit_is_reaped() {
    let mut s = Server::new();
    let a = Agent::new(&s);
    let session = s.admin(json!({"action":"create","workspace":s.dir.path(),"alias":"personal"}));
    let id = &session["result"]["sessionId"];
    let info = s.remember(id);
    let sock = info["socket"].as_str().unwrap();
    let r = a.call(
        "shell.attach",
        json!({"sessionId":id,"recover":true,"purpose":"attempt"}),
    );
    assert!(s.decide(&r["requestId"], true)["error"].is_string());
    assert!(a.call("shell.capture", json!({"sessionId":id}))["error"].is_string());
    let status = Command::new(managed_tmux_program())
        .args(["-N", "-S", sock, "send-keys", "-t", "%0", "exit", "Enter"])
        .status()
        .unwrap();
    assert!(status.success());
    for _ in 0..40 {
        if s.status()["sessions"] == json!([]) {
            assert!(!std::path::Path::new(sock).exists());
            return;
        }
        sleep(Duration::from_millis(100))
    }
    panic!("terminal not reaped");
}

#[test]
#[ignore]
fn registration_failure_rolls_back() {
    let mut s = Server::new();
    let a = Agent::new(&s);
    let db = rusqlite::Connection::open(s.dir.path().join("tmuxserver/state.sqlite3")).unwrap();
    db.execute_batch("CREATE TRIGGER reject_record BEFORE INSERT ON terminals BEGIN SELECT RAISE(FAIL,'test failure'); END;").unwrap();
    let r = a.call(
        "shell.open",
        json!({"workspace":s.dir.path(),"purpose":"rollback"}),
    );
    let id = &r["requestId"];
    assert!(s.decide(id, true)["error"].is_string());
    assert_eq!(a.status(id)["status"], "failed");
    assert_eq!(s.status()["sessions"], json!([]));
    assert!(s.decide(id, true)["error"].is_string());
    assert_eq!(
        db.query_row("SELECT count(*) FROM terminals", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
#[ignore]
fn approved_tools_and_redaction() {
    let mut s = Server::new();
    let a = Agent::new(&s);
    let root = s.dir.path().to_path_buf();
    let v = a.approved(
        &mut s,
        "shell.open",
        json!({"purpose":"tools","workspace":root}),
    );
    let id = &v["sessionId"];
    s.remember(id);
    for name in [
        "relay.status",
        "relay.targets",
        "relay.templates",
        "relay.redaction",
        "shell.list_sessions",
    ] {
        assert!(a.call(name, json!({}))["error"].is_null());
    }
    let input = json!({"sessionId":id,"data":"export ANSWER=42\n","purpose":"set variable"});
    assert_eq!(
        a.approved(&mut s, "shell.send", input)["status"],
        "approved"
    );
    let task=a.approved(&mut s,"shell.exec",json!({"sessionId":id,"purpose":"check variable","command":"echo token=abcdefg\necho received-$ANSWER"}));
    assert_eq!(task["status"], "approved", "{task}");
    let screen = a.screen_containing(id, "received-42");
    assert!(!screen.to_string().contains("abcdefg"));
    assert!(!task.to_string().contains("abcdefg"));
    let history = a.call("relay.history", json!({"sessionId":id}));
    assert!(history["history"].is_array());
    assert!(!history.to_string().contains("abcdefg"));
    assert_eq!(
        a.approved(
            &mut s,
            "shell.raw",
            json!({"sessionId":id,"on":true,"purpose":"keyboard"})
        )["status"],
        "completed"
    );
    assert_eq!(
        a.call("shell.raw", json!({"sessionId":id,"on":false}))["status"],
        "completed"
    );
    assert_eq!(
        a.approved(
            &mut s,
            "shell.signal",
            json!({"sessionId":id,"signal":"SIGINT"})
        )["status"],
        "completed"
    );
    let file = json!({"sessionId":id,"path":"sub/test","purpose":"file test"});
    let dir = json!({"sessionId":id,"path":"sub","purpose":"directory test"});
    assert_eq!(
        a.approved(&mut s, "fs.mkdir", dir.clone())["status"],
        "completed"
    );
    let mut put = file.clone();
    put["contentBase64"] = json!("dGVzdA==");
    assert_eq!(a.approved(&mut s, "fs.put", put)["status"], "completed");
    assert_eq!(
        a.call("fs.stat", json!({"sessionId":id,"path":"sub/test"}))["size"],
        4
    );
    assert_eq!(
        a.call("fs.list", json!({"sessionId":id,"path":"sub"}))["entries"],
        json!(["test"])
    );
    assert_eq!(
        a.approved(&mut s, "fs.get", file.clone())["contentBase64"],
        "dGVzdA=="
    );
    for obj in [file, dir] {
        assert_eq!(a.approved(&mut s, "fs.rm", obj)["status"], "completed")
    }
    assert_eq!(
        a.call("shell.close", json!({"sessionId":id}))["status"],
        "closed"
    );
}

#[test]
#[ignore]
fn policy_history_and_backup() {
    let mut s = Server::new();
    let a = Agent::new(&s);
    let cfg = json!({"reviewMode":"semi","rules":[{"name":"block","kind":"blacklist","pattern":"echo blocked"}],
        "redaction":[{"keyword":"private-example","label":"NAME","description":"test placeholder"}],
        "templates":[{"name":"diagnose","command":"echo private-example","allowDirectSend":true}],"delegationEnabled":true});
    let save = s.admin(json!({"action":"configure","config":cfg}));
    assert_eq!(save["result"]["status"], "saved", "{save}");
    let v = a.open_in_test_dir(
        &mut s,
        json!({"purpose":"policy","alias":"one","cols":100,"rows":35}),
    );
    let id = &v["sessionId"];
    s.remember(id);
    assert_eq!(
        a.call("relay.templates", json!({}))["templates"][0]["command"],
        "echo «NAME»"
    );
    assert!(!a
        .call("relay.redaction", json!({}))
        .to_string()
        .contains("private-example"));
    let block = a.call(
        "shell.exec",
        json!({"sessionId":id,"command":"echo blocked","purpose":"blocked"}),
    );
    assert_eq!(block["error"], "BLACKLISTED", "{block}");
    let resp = a.call(
        "shell.exec",
        json!({"sessionId":id,"command":"echo «NAME»","purpose":"mask"}),
    );
    assert_eq!(resp["status"], "approved", "{resp}");
    assert!(!resp.to_string().contains("private-example"));
    let cap = a.screen_containing(id, "«NAME»");
    assert!(!cap.to_string().contains("private-example"));
    let history = a.call("relay.history", json!({"limit":2}));
    assert_eq!(history["count"], 2, "{history}");
    assert!(!history.to_string().contains("private-example"));
    assert_eq!(history["commands"][1]["status"], "denied");
    let one = a.call(
        "shell.send",
        json!({"sessionId":id,"data":"echo blo","purpose":"line"}),
    );
    assert_eq!(one["status"], "buffered");
    let two = a.call(
        "shell.send",
        json!({"sessionId":id,"data":"cked\n","purpose":"line"}),
    );
    assert_eq!(two["error"], "BLACKLISTED");
    let stats = s.admin(json!({"action":"stats"}));
    assert!(
        stats["result"]["commandCount"].as_u64().unwrap() >= 3,
        "{stats}"
    );
    let pending = a.call(
        "shell.exec",
        json!({"sessionId":id,"command":"echo shutdown","purpose":"force test"}),
    );
    assert_eq!(pending["status"], "pending");
    let cfg = s.admin(json!({"action":"config"}))["result"].clone();
    assert_eq!(
        s.admin(json!({"action":"configure","config":cfg}))["result"]["status"],
        "saved"
    );
    assert!(s.decide(&pending["requestId"], true)["error"].is_string());
    let record = s.admin(json!({"action":"recording","id":id}));
    assert!(record["result"]["timeline"].is_array());
    assert!(!record.to_string().contains("private-example"));
    let backup = s.admin(json!({"action":"backup"}));
    assert_eq!(backup["result"]["integrity"], "ok", "{backup}");
    assert_eq!(
        a.call("shell.close", json!({"sessionId":id}))["status"],
        "closed"
    );
    s.restart();
    assert_eq!(
        s.admin(json!({"action":"config"}))["result"]["reviewMode"],
        "semi"
    );
    let purged = s.admin(json!({"action":"batch","operation":"purge","ids":[id]}));
    assert_eq!(purged["result"]["results"][0]["success"], true);
}

#[test]
#[ignore]
fn transfer_resume_and_rollback() {
    use sha2::{Digest, Sha256};
    let mut s = Server::new();
    let a = Agent::new(&s);
    let v = a.open_in_test_dir(&mut s, json!({"purpose":"files"}));
    let id = &v["sessionId"];
    s.remember(id);
    let path = s.dir.path().join("deep/path/file");
    let mut req = json!({"sessionId":id,"phase":"begin","path":"deep/path/file","purpose":"test","size":5,
        "sha256":format!("{:x}",Sha256::digest(b"hello")),"streams":2,"mode":416});
    let task = a.approved(&mut s, "fs.upload", req.clone());
    let state = s.status();
    assert_eq!(state["activeTransfers"], 1);
    assert_eq!(
        s.admin(json!({"action":"prepareRestart","serviceId":state["serviceId"],"idleOnly":false}))
            ["error"],
        "SERVICE_BUSY"
    );
    let chunk = |task: &Value, offset: u32, bytes: &str| json!({"sessionId":id,"taskId":task["taskId"],"phase":"chunk","offset":offset,"contentBase64":bytes});
    assert_eq!(a.call("fs.upload", chunk(&task, 2, "bGxv"))["offset"], 0);
    let state = a.call(
        "fs.upload",
        json!({"sessionId":id,"taskId":task["taskId"],"phase":"status"}),
    );
    assert_eq!(state["ranges"], json!([[2, 5]]));
    assert_eq!(
        a.call("fs.upload", chunk(&task, 0, "aGU="))["status"],
        "completed"
    );
    assert_eq!(
        a.call("fs.upload", chunk(&task, 0, "aGU="))["status"],
        "completed"
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o640
    );
    req["overwrite"] = json!(true);
    let bad = a.approved(&mut s, "fs.upload", req);
    assert_eq!(
        a.call("fs.upload", chunk(&bad, 0, "d29ybGQ="))["error"],
        "CHECKSUM_MISMATCH"
    );
    assert_eq!(fs::read(&path).unwrap(), b"hello");
    let down = a.approved(
        &mut s,
        "fs.download",
        json!({"sessionId":id,"phase":"begin","path":"deep/path/file","purpose":"raw"}),
    );
    let data = a.call(
        "fs.download",
        json!({"sessionId":id,"taskId":down["taskId"],"phase":"chunk","offset":0}),
    );
    assert_eq!(data["contentBase64"], "aGVsbG8=");
    fs::write(&path, b"changed").unwrap();
    let retry = a.call(
        "fs.download",
        json!({"sessionId":id,"taskId":down["taskId"],"phase":"chunk","offset":0}),
    );
    assert_eq!(retry["error"], "SOURCE_CHANGED");
    std::os::unix::fs::symlink("file", path.with_file_name("link")).unwrap();
    let pending = a.call(
        "fs.rm",
        json!({"sessionId":id,"path":"deep","purpose":"preflight","recursive":true}),
    );
    assert!(s.decide(&pending["requestId"], true)["error"].is_string());
    let blocked = a.status(&pending["requestId"]);
    assert_eq!(blocked["status"], "failed", "{blocked}");
    assert_eq!(blocked["error"], "INVALID_PATH", "{blocked}");
    assert!(blocked["solution"].is_string());
    assert_eq!(fs::read(&path).unwrap(), b"changed");
    fs::remove_file(path.with_file_name("link")).unwrap();
    a.approved(
        &mut s,
        "fs.rm",
        json!({"sessionId":id,"path":"deep","purpose":"clean","recursive":true}),
    );
    assert!(!path.exists());
    a.call("shell.close", json!({"sessionId":id}));
}

#[test]
#[ignore]
fn interactive_input_does_not_wait_for_command_completion() {
    let mut s = Server::new();
    let a = Agent::new(&s);
    let v = a.open_in_test_dir(&mut s, json!({"purpose":"interactive"}));
    let id = &v["sessionId"];
    let cmd = r#"read -r -p "input-$((2+3))> " answer; echo "reply-$answer""#;
    let receipt = a.approved(
        &mut s,
        "shell.exec",
        json!({"purpose":"ask","command":cmd,"sessionId":id}),
    );
    assert_eq!(receipt["status"], "approved", "{receipt}");
    a.screen_containing(id, "input-5>");
    let reply = a.approved(
        &mut s,
        "shell.send",
        json!({"sessionId":id,"purpose":"reply","data":"hello\n"}),
    );
    assert_eq!(reply["status"], "approved", "{reply}");
    let screen = a.screen_containing(id, "reply-hello");
    for marker in ["TMUX_MCP_START_", "TMUX_MCP_DONE_", "builtin source"] {
        assert!(!screen.to_string().contains(marker));
    }
    assert_eq!(receipt, a.status(&receipt["requestId"]));
    let history = a.call("relay.history", json!({"sessionId":id}));
    for entry in history["commands"].as_array().unwrap() {
        assert_eq!(entry["status"], "approved");
        for field in ["exitCode", "stdout", "durationMs", "completedAt"] {
            assert!(entry.get(field).is_none(), "{entry}");
        }
    }
    assert!(s.status()["sessions"][0].get("busy").is_none());
    let schema = a.call("relay.help", json!({"tool":"shell.exec"}));
    for key in ["waitMs", "timeout"] {
        assert!(schema["inputSchema"]["properties"].get(key).is_none());
        let err = a.call(
            "shell.exec",
            json!({"sessionId":id,"command":"pwd","purpose":"legacy args", (key):1}),
        );
        assert_eq!(err["field"], key);
        assert!(err["solution"].as_str().unwrap().contains("shell.capture"));
    }
}

#[test]
#[ignore]
fn reviewer_retry_and_fallback() {
    let mut s = Server::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/review", listener.local_addr().unwrap());
    let cfg = json!({"ai":{"enabled":true,"apiUrl":url,"requestFormat":"custom-json","retryCount":1,"failureThreshold":2,"timeoutSec":2}});
    let a = Agent::new(&s);
    let v = a.open_in_test_dir(&mut s, json!({"purpose":"review"}));
    let id = &v["sessionId"];
    s.remember(id);
    let save = s.admin(json!({"action":"configure","config":cfg}));
    assert_eq!(save["result"]["status"], "saved", "{save}");
    let mock = std::thread::spawn(move || {
        for body in [
            r#"{}"#,
            r#"{"decision":"approve","reason":"ok"}"#,
            r#"{"decision":"reject","reason":"no"}"#,
        ] {
            let (mut sock, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&sock);
            let mut size = 0;
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                    size = v.trim().parse().unwrap()
                }
            }
            let mut bytes = vec![0; size];
            reader.read_exact(&mut bytes).unwrap();
            assert!(String::from_utf8(bytes).unwrap().contains("echo review"));
            write!(
                sock,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
        }
    });
    for (n, expected) in ["approved", "denied", "pending"].iter().enumerate() {
        let r = a.call(
            "shell.exec",
            json!({"purpose":"test","sessionId":id,"command":format!("echo review{n}")}),
        );
        let mut status = r.clone();
        for _ in 0..90 {
            status = a.status(&r["requestId"]);
            if status["status"] == *expected && (n != 2 || status["aiReviewState"] == "manual") {
                break;
            }
            sleep(Duration::from_millis(80));
        }
        assert_eq!(status["status"], *expected, "{status}");
        if n == 2 {
            assert_eq!(status["aiReviewState"], "manual", "{status}");
            assert_eq!(
                s.admin(json!({"action":"aiStatus"}))["result"]["circuitOpen"],
                true
            );
            s.decide(&r["requestId"], false);
            assert_eq!(a.status(&r["requestId"])["status"], "denied");
            assert_eq!(
                s.admin(json!({"action":"aiReset"}))["result"]["circuitOpen"],
                false
            );
        }
    }
    mock.join().unwrap();
}

#[test]
#[ignore]
fn independent_terminals_and_delegation() {
    let mut s = Server::new();
    let a = Agent::new(&s);
    let cfg = json!({"delegationEnabled":true,"maxSessions":4});
    assert_eq!(
        s.admin(json!({"action":"configure","config":cfg}))["result"]["status"],
        "saved"
    );
    let mut jobs = vec![];
    for n in 0..4 {
        let v = a.open_in_test_dir(
            &mut s,
            json!({"purpose":"parallel","alias":format!("task{n}")}),
        );
        let id = &v["sessionId"];
        s.remember(id);
        let args =
            json!({"sessionId":id,"command":format!("echo task-$(({n}+1))"),"purpose":"parallel"});
        let first = a.approved(&mut s, "shell.exec", args.clone());
        assert_eq!(first["status"], "approved", "{first}");
        jobs.push(args);
    }
    std::thread::scope(|scope| {
        for (n, args) in jobs.into_iter().enumerate() {
            let agent = &a;
            scope.spawn(move || {
                let r = agent.call("shell.exec", args.clone());
                assert_eq!(r["reviewStatus"], "delegated", "{r}");
                assert_eq!(r["status"], "approved");
                agent.screen_containing(&args["sessionId"], &format!("task-{}", n + 1));
            });
        }
    });
    let more = a.call(
        "shell.open",
        json!({"workspace":s.dir.path(),"alias":"extra","purpose":"quota"}),
    );
    assert_eq!(more["status"], "pending");
    assert!(s.decide(&more["requestId"], true)["error"].is_string());
    assert_eq!(
        a.call("shell.list_sessions", json!({}))["sessions"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
}

#[test]
#[ignore]
fn help_and_actionable_errors_before_approval() {
    let mut s = Server::new();
    let a = Agent::new(&s);
    let guide = a.call("relay.help", json!({}));
    assert_eq!(guide["tools"].as_array().unwrap().len(), 24);
    assert!(guide["content"].as_str().unwrap().contains("shell.open"));
    let exec = a.call("relay.help", json!({"tool":"shell.exec"}));
    assert_eq!(exec["example"]["arguments"]["command"], "pwd");
    assert!(exec["inputSchema"]["required"]
        .as_array()
        .unwrap()
        .contains(&json!("sessionId")));
    let err = a.call("relay.targets", json!({}));
    assert_eq!(err["error"], "NOT_AUTHORIZED");
    let help = a.call("relay.help", json!({"error":err["error"]}));
    assert_eq!(help["diagnostic"], err);
    assert!(err["solution"].as_str().unwrap().contains("shell.open"));
    let missing = a.call(
        "shell.exec",
        json!({"sessionId":"private-id","command":"sensitive"}),
    );
    assert_eq!(missing["field"], "purpose");
    assert!(!missing.to_string().contains("sensitive"));
    let wrong = a.call(
        "shell.open",
        json!({"workspace":s.dir.path(),"purpose":"test","reuse":"yes"}),
    );
    assert_eq!(wrong["field"], "reuse");
    let missing = a.call(
        "fs.upload",
        json!({"phase":"begin","sessionId":"S","path":"file","purpose":"upload","size":3}),
    );
    assert_eq!(missing["field"], "sha256");
    assert_eq!(
        a.call("relay.help", json!({"topic":"invalid"}))["error"],
        "UNKNOWN_TOPIC"
    );
    assert_eq!(s.status()["sessions"], json!([]));
    assert_eq!(a.call("relay.status", json!({}))["pending"], json!([]));
}

#[test]
#[ignore]
fn portable_json_survives_restart_and_is_shared_with_desktop() {
    let mut s = Server::new();
    let path = s.dir.path().join("tmux-portfolio.json");
    assert_eq!(s.status()["configPath"], json!(path));
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let a = Agent::new(&s);
    let request = a.call(
        "shell.open",
        json!({"workspace":s.dir.path(),"purpose":"Test appearance changes"}),
    );
    assert_eq!(request["status"], "pending");
    s.admin(json!({"action":"appearance","theme":"light"}));
    s.admin(json!({"action":"appearance","language":"en"}));
    assert_eq!(s.status()["pending"][0]["requestId"], request["requestId"]);
    let mut cfg = s.admin(json!({"action":"config"}))["result"].clone();
    cfg["maxSessions"] = json!(11);
    cfg["redaction"] = json!([{"keyword":"sample-only","label":"MASK"}]);
    cfg["ai"]["model"] = json!("test-model");
    assert_eq!(
        s.admin(json!({"action":"configure","config":cfg}))["result"]["status"],
        "saved"
    );
    let mut doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(doc["appearance"], json!({"theme":"light","language":"en"}));
    assert_eq!(doc["port"], 17300);
    assert_eq!(doc["policy"]["ai"]["model"], "test-model");
    assert_eq!(doc["policy"]["redaction"][0]["keyword"], "sample-only");
    assert_eq!(doc["policy"]["maxSessions"], 11);
    s.admin(json!({"action":"stop"}));
    assert!(s.child.wait().unwrap().success());
    doc["policy"]["maxSessions"] = json!(17);
    fs::write(&path, doc.to_string()).unwrap();
    (s.child, s.addr) = start(&s.dir);
    assert_eq!(s.status()["appearance"], doc["appearance"]);
    assert_eq!(
        s.admin(json!({"action":"config"}))["result"]["maxSessions"],
        17
    );
    // Failed disk saves must not change the live policy or its snapshot.
    fs::rename(&path, path.with_extension("bak")).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(s.admin(json!({"action":"configure","config":cfg}))["error"].is_string());
    assert_eq!(
        s.admin(json!({"action":"config"}))["result"]["maxSessions"],
        17
    );
}

#[test]
#[ignore]
fn external_https_review_configuration_survives_restart() {
    let mut s = Server::new();
    let mut cfg = json!({"enabled":true,"apiUrl":"https://review.example.test:8443/v1/chat/completions",
                         "model":"review-test","requestFormat":"openai-chat"});
    let save = s.admin(json!({"action":"aiConfigure","config":cfg,"modelApiKey":"test-only"}));
    assert_eq!(save["result"]["status"], "saved", "{save}");
    s.restart();
    let status = s.admin(json!({"action":"aiStatus"}));
    assert_eq!(status["result"]["enabled"], true);
    assert_eq!(status["result"]["external"], true);
    assert_eq!(
        status["result"]["endpointOrigin"],
        "https://review.example.test:8443"
    );
    assert_eq!(status["result"]["credentialConfigured"], true);
    assert!(!status.to_string().contains("test-only"));

    cfg["apiUrl"] = json!("https://different.example.test/v1/chat/completions");
    let changed = s.admin(json!({"action":"aiConfigure","config":cfg}));
    assert!(changed["error"]
        .as_str()
        .unwrap()
        .contains("AI_ENDPOINT_KEY"));
    cfg["apiUrl"] = json!("http://review.example.test/review");
    let insecure = s.admin(json!({"action":"aiConfigure","config":cfg,"modelApiKey":""}));
    assert!(insecure["error"].as_str().unwrap().contains("AI_BAD_URL"));
    let current = s.admin(json!({"action":"aiStatus"}));
    assert_eq!(
        current["result"]["endpointOrigin"],
        status["result"]["endpointOrigin"]
    );
}

#[test]
#[ignore]
fn reviewer_draft_credentials_and_human_precedence() {
    use std::sync::mpsc;
    let mut s = Server::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://localhost:{}/review",
        listener.local_addr().unwrap().port()
    );
    let cfg =
        json!({"enabled":true,"apiUrl":url,"requestFormat":"anthropic-messages","model":"demo"});
    let key = "fake-model-key";
    let (observed_tx, observed_rx) = mpsc::channel();
    let (finish_tx, finish_rx) = mpsc::channel();
    let mock = std::thread::spawn(move || {
        for i in 0..2 {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(&socket);
            let mut headers = String::new();
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                headers.push_str(&line.to_ascii_lowercase());
            }
            assert!(headers.contains("anthropic-version: 2023-06-01"));
            assert!(headers.contains(&format!("x-api-key: {key}")));
            let length = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .unwrap()
                .parse::<usize>()
                .unwrap();
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let request: Value = serde_json::from_slice(&body).unwrap();
            let input: Value =
                serde_json::from_str(request["messages"][0]["content"].as_str().unwrap()).unwrap();
            if i == 0 {
                assert_eq!(input["command"], "echo ai-review-connectivity-test");
            } else {
                assert!(request["system"]
                    .as_str()
                    .unwrap()
                    .contains("specific review instructions"));
                assert!(input["command"].as_str().unwrap().contains("«HOST»"));
                assert!(!input.to_string().contains("private.demo.invalid"));
                observed_tx.send(()).unwrap();
                finish_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            let body = if i == 0 {
                json!({"content":[{"text":"No JSON decision"}]})
            } else {
                json!({"content":[{"text":"{\"decision\":\"approve\"}"}]})
            }
            .to_string();
            let _ = write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
        }
    });
    let test = s.admin(json!({"action":"aiTestDraft","config":cfg,"modelApiKey":key}));
    assert_eq!(test["result"]["lastTest"]["status"], "testing", "{test}");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let test = loop {
        let last = s.admin(json!({"action":"aiStatus"}))["result"]["lastTest"].clone();
        if last["status"] != "testing" {
            break last;
        }
        assert!(std::time::Instant::now() < deadline);
        sleep(Duration::from_millis(50));
    };
    assert_eq!(test["httpStatus"], 200);
    assert_eq!(test["ok"], true);
    assert_eq!(test["decisionParsed"], false);
    assert_eq!(
        s.admin(json!({"action":"config"}))["result"]["ai"]["enabled"],
        false
    );
    s.admin(json!({"action":"configure","config":{"redaction":[{"keyword":"private.demo.invalid","label":"HOST"}]}}));
    let save = s.admin(json!({"action":"aiConfigure","config":cfg,"modelApiKey":key}));
    assert_eq!(save["result"]["status"], "saved", "{save}");
    s.restart();
    assert_eq!(
        s.admin(json!({"action":"aiStatus"}))["result"]["credentialConfigured"],
        true
    );
    assert!(!s
        .admin(json!({"action":"config"}))
        .to_string()
        .contains(key));
    let mut changed = cfg.clone();
    changed["apiUrl"] = json!("https://example.invalid/other");
    let result = s.admin(json!({"action":"aiTestDraft","config":changed}));
    assert!(result["error"]
        .as_str()
        .unwrap()
        .contains("AI_ENDPOINT_KEY"));
    let a = Agent::new(&s);
    let agent = a.call("relay.status", json!({}))["agentId"].clone();
    let off = s.admin(json!({"action":"aiAgent","agent":agent,"enabled":false,"requirements":""}));
    assert_eq!(off["result"]["agents"][0]["enabled"], false, "{off}");
    let terminal = a.open_in_test_dir(&mut s, json!({"purpose":"test"}));
    assert_eq!(terminal["aiReviewState"], "manual");
    let manual = a.call(
        "shell.exec",
        json!({"sessionId":terminal["sessionId"],"command":"echo manual","purpose":"disabled"}),
    );
    assert_eq!(manual["aiReviewState"], "manual", "{manual}");
    s.decide(&manual["requestId"], false);
    let on = s.admin(json!({"action":"aiAgent","agent":agent,"enabled":true,"requirements":"specific review instructions"}));
    assert_eq!(on["result"]["agents"][0]["enabled"], true);
    let request = a.call(
        "shell.exec",
        json!({"sessionId":terminal["sessionId"],
        "command":"echo private.demo.invalid","purpose":"Test masking a hostname"}),
    );
    observed_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let status = s.admin(json!({"action":"aiStatus"}));
    assert_eq!(status["result"]["queue"][0]["state"], "reviewing");
    assert!(status.to_string().contains("«HOST»"));
    assert!(!status.to_string().contains(key));
    s.decide(&request["requestId"], false);
    finish_tx.send(()).unwrap();
    mock.join().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let result = a.status(&request["requestId"]);
        assert_eq!(result["status"], "denied");
        if result["aiReviewState"] == "skipped" {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{result}");
        sleep(Duration::from_millis(50));
    }
    let history = s.admin(json!({"action":"query","query":{"kind":"ai"}}));
    assert!(history.to_string().contains("ai_skipped"));
    assert!(history.to_string().contains("requirementsSource"));
    assert!(!history.to_string().contains("specific review instructions"));
    assert!(!history.to_string().contains(key));
    assert!(!history.to_string().contains("private.demo.invalid"));
}

#[test]
#[ignore]
fn reviewer_isolates_same_name_connections_and_cancels_stale_work() {
    let mut s = Server::new();
    // Accept the TCP handshake but never return a response.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let cfg = json!({"enabled":true,"apiUrl":format!("http://{}/review",listener.local_addr().unwrap()),
        "retryCount":0,"failureThreshold":1,"timeoutSec":1});
    let configure = json!({"action":"aiConfigure","config":cfg});
    let a = Agent::new(&s);
    let first = a.open_in_test_dir(&mut s, json!({"purpose":"first"}));
    let agent = s.admin(json!({"action":"aiStatus"}))["result"]["agents"][0]["id"].clone();
    let b = Agent::new(&s);
    let second = b.open_in_test_dir(&mut s, json!({"purpose":"second"}));
    assert_eq!(s.admin(configure.clone())["result"]["status"], "saved");
    let submit = |agent: &Agent, session: &Value, command: &str| {
        agent.call("shell.exec",
        json!({"purpose":"verify connection isolation","sessionId":session["sessionId"],"command":command}))
    };
    let wait = |agent: &Agent, req: &Value, state: &str| {
        let deadline = std::time::Instant::now() + Duration::from_secs(6);
        loop {
            let result = agent.status(&req["requestId"]);
            assert_eq!(result["status"], "pending", "{result}");
            if result["aiReviewState"] == state {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "{result}");
            sleep(Duration::from_millis(30));
        }
    };
    let pending = submit(&a, &first, "echo timeout");
    wait(&a, &pending, "manual");
    let status = s.admin(json!({"action":"aiStatus"}));
    assert!(status["result"]["circuits"][agent.as_str().unwrap()]["openedAt"].is_number());
    let other = submit(&b, &second, "echo second");
    wait(&b, &other, "reviewing");
    let reset = s.admin(json!({"action":"aiResetAgent","agent":agent}));
    assert_eq!(reset["result"]["circuitOpen"], false);
    let queued = submit(&a, &first, "echo queued");
    assert_eq!(queued["aiReviewState"], "queued");
    s.admin(json!({"action":"aiAgent","agent":agent,"enabled":false,"requirements":""}));
    wait(&a, &queued, "manual");
    assert_eq!(
        s.admin(json!({"action":"aiStatus"}))["result"]["running"],
        other["requestId"]
    );
    assert_eq!(s.admin(configure)["result"]["status"], "saved");
    wait(&b, &other, "manual");
    let history = s.admin(json!({"action":"query","query":{"kind":"ai","status":"ai_error"}}));
    assert!(history.to_string().contains("AI_TIMEOUT"), "{history}");
    for req in [pending, other, queued] {
        assert!(s.decide(&req["requestId"], false)["error"].is_null());
    }
}

#[test]
#[ignore]
fn reviewer_bearer_auth_refuses_redirect_and_omits_provider_secrets() {
    let mut s = Server::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mock = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        let mut reader = BufReader::new(&stream);
        let mut length = 0;
        let mut bearer = false;
        loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            let header = line.trim().to_ascii_lowercase();
            bearer |= header == "authorization: bearer mock-credential";
            if let Some(s) = header.strip_prefix("content-length: ") {
                length = s.parse().unwrap();
            }
        }
        assert!(bearer);
        let mut bytes = vec![0; length];
        reader.read_exact(&mut bytes).unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(!body.to_string().contains("mock-credential"));
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["role"], "user");
        write!(stream,"HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{addr}/other\r\nContent-Length: 13\r\nConnection: close\r\n\r\nprovider-body").unwrap();
    });
    let test = s.admin(
        json!({"action":"aiTestDraft","modelApiKey":"mock-credential",
        "config":{"apiUrl":format!("http://{addr}/review?private=query-secret"),"timeoutSec":2}}),
    );
    let attempt = &test["result"]["lastTest"]["attemptId"];
    assert!(attempt.is_string(), "{test}");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let status = s.admin(json!({"action":"aiStatus"}));
        let result = &status["result"]["lastTest"];
        if result["status"] != "testing" {
            assert_eq!(result["httpStatus"], 307, "{result}");
            assert_eq!(result["errorCode"], "AI_HTTP");
            assert_eq!(&result["attemptId"], attempt);
            let history = s.admin(json!({"action":"query","query":{"kind":"ai"}}));
            let output = format!("{test} {status} {history}");
            for value in ["mock-credential", "query-secret", "provider-body"] {
                assert!(!output.contains(value));
            }
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        sleep(Duration::from_millis(50));
    }
    mock.join().unwrap();
}

#[test]
#[ignore]
fn ai_reviews_admission_critical_input_and_file_operations_but_never_blacklists() {
    let mut s = Server::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let root = s.dir.path().to_str().unwrap().to_owned();
    let cfg = json!({
        "ai":{"enabled":true,"apiUrl":format!("http://{}/review",listener.local_addr().unwrap()),
            "requestFormat":"custom-json","retryCount":0},
        "rules":[{"name":"blocked","kind":"blacklist","pattern":"echo withheld"},
            {"name":"critical","kind":"risk","pattern":"echo reviewed","level":"critical"}],
        "redaction":[{"keyword":root,"label":"ROOT","target":root}]
    });
    let saved = s.admin(json!({"action":"configure","config":cfg}));
    assert_eq!(saved["result"]["status"], "saved", "{saved}");
    let a = Agent::new(&s);
    let review = |tool: &str, mut args: Value, expected: &str| {
        args["purpose"] = json!("integration test");
        let request = a.call(tool, args);
        assert_eq!(request["aiReviewState"], "queued", "{request}");
        let deadline = std::time::Instant::now() + Duration::from_secs(6);
        let mut conn = loop {
            match listener.accept() {
                Ok((sock, _)) => break sock,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "no model request for {tool}"
                    );
                    sleep(Duration::from_millis(20));
                }
                Err(e) => panic!("{e}"),
            }
        };
        conn.set_nonblocking(false).unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut reader = BufReader::new(&conn);
        let mut size = 0;
        loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                size = n.trim().parse().unwrap();
            }
        }
        let mut bytes = vec![0; size];
        reader.read_exact(&mut bytes).unwrap();
        let payload: Value = serde_json::from_slice(&bytes).unwrap();
        let input = &payload["input"];
        assert_eq!(input["tool"], tool);
        for excluded in [
            &root[..],
            "echo withheld",
            "aGVsbG8=",
            "contentBase64",
            "sessionId",
        ] {
            assert!(
                !payload.to_string().contains(excluded),
                "{excluded} in {tool}"
            );
        }
        if matches!(tool, "shell.open" | "shell.attach") {
            assert_eq!(input["workspace"], "«ROOT»");
            assert_eq!(input["history"], json!([]));
        }
        if tool == "shell.exec" {
            assert_eq!(input["risk"]["level"], "critical");
        }
        if tool == "shell.send" {
            assert_eq!(input["raw"], true);
        }
        if tool == "fs.put" {
            assert_eq!(input["overwrite"], true);
        }
        let reject = expected == "denied";
        let body =
            json!({"decision":if reject {"reject"}else{"approve"},"reason":"mock"}).to_string();
        write!(
            conn,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .unwrap();
        loop {
            let result = a.status(&request["requestId"]);
            if result["status"] != "pending" {
                assert_eq!(result["status"], expected, "{tool} {result}");
                assert_eq!(
                    result["aiReviewState"],
                    if reject { "rejected" } else { "approved" }
                );
                break result;
            }
            assert!(std::time::Instant::now() < deadline, "{result}");
            sleep(Duration::from_millis(20));
        }
    };
    review("shell.open", json!({"workspace":root}), "denied");
    assert_eq!(s.status()["sessions"], json!([]));
    let session = review("shell.open", json!({"workspace":root}), "approved");
    let id = &session["sessionId"];
    s.remember(id);
    s.admin(json!({"action":"revoke","id":id}));
    review(
        "shell.attach",
        json!({"sessionId":id,"recover":true}),
        "approved",
    );
    let blocked = a.call(
        "shell.exec",
        json!({"sessionId":id,"command":"echo withheld","purpose":"deny"}),
    );
    assert_eq!(blocked["error"], "BLACKLISTED");
    review(
        "shell.exec",
        json!({"sessionId":id,"command":"echo reviewed"}),
        "approved",
    );
    review("shell.raw", json!({"sessionId":id,"on":true}), "completed");
    let blocked = a.call(
        "shell.send",
        json!({"sessionId":id,"data":"echo withheld\r","purpose":"deny"}),
    );
    assert_eq!(blocked["error"], "BLACKLISTED");
    review(
        "shell.send",
        json!({"sessionId":id,"data":"example"}),
        "denied",
    );
    review(
        "shell.signal",
        json!({"sessionId":id,"signal":"SIGINT"}),
        "completed",
    );
    review(
        "fs.put",
        json!({"sessionId":id,"path":"artifact","overwrite":true,"contentBase64":"aGVsbG8="}),
        "completed",
    );
    assert_eq!(
        fs::read_to_string(s.dir.path().join("artifact")).unwrap(),
        "hello"
    );
    review(
        "fs.get",
        json!({"sessionId":id,"path":"artifact"}),
        "completed",
    );
    review(
        "fs.download",
        json!({"sessionId":id,"phase":"begin","path":"artifact"}),
        "ready",
    );
    review(
        "fs.upload",
        json!({"sessionId":id,"phase":"begin","path":"new-file","size":5,"sha256":"0".repeat(64)}),
        "ready",
    );
    review(
        "fs.mkdir",
        json!({"sessionId":id,"path":"new-dir"}),
        "completed",
    );
    review(
        "fs.rm",
        json!({"sessionId":id,"path":"new-dir","recursive":true}),
        "completed",
    );
    assert!(!s.dir.path().join("new-dir").exists());
}

#[test]
#[ignore]
fn agent_trust_skips_command_review_until_revoked() {
    let mut s = Server::new();
    let config = json!({"reviewMode":"manual","rules":[
        {"name":"ordinary","kind":"blacklist","matchType":"prefix","pattern":"printf","sortOrder":0},
        {"name":"hard","kind":"hard_blacklist","pattern":"printf hard-stop","sortOrder":1}
    ]});
    assert_eq!(
        s.admin(json!({"action":"configure","config":config}))["result"]["status"],
        "saved"
    );
    let a = Agent::new(&s);
    let initial = a.call("relay.status", json!({}));
    let agent = &initial["agentId"];
    assert_eq!(initial["trusted"], false);
    let b = Agent::new(&s);
    let id = a.open_in_test_dir(&mut s, json!({"purpose":"test trust"}))["sessionId"].clone();
    let exec = |command| {
        a.call(
            "shell.exec",
            json!({"sessionId":id,"purpose":"test trust","command":command}),
        )
    };
    let send = |data| {
        a.call(
            "shell.send",
            json!({"sessionId":id,"purpose":"test trust","data":data}),
        )
    };
    let pending = exec("echo still-pending");
    assert_eq!(pending["status"], "pending");
    assert_eq!(exec("printf ordinary")["error"], "BLACKLISTED");
    assert_eq!(
        a.call("agentTrust", json!({"agent":agent,"trusted":true}))["error"],
        "UNKNOWN_TOOL"
    );
    assert_eq!(
        s.admin(json!({"action":"agentTrust","agent":agent,"trusted":true}))["result"]["trusted"],
        true
    );
    assert_eq!(a.call("relay.status", json!({}))["trusted"], true);
    assert_eq!(b.call("relay.status", json!({}))["trusted"], false);
    assert_eq!(a.status(&pending["requestId"])["status"], "pending");

    let trusted = exec("printf '%s%s\\n' trusted -exec");
    assert_eq!(trusted["status"], "approved");
    assert_eq!(trusted["reviewStatus"], "trusted");
    assert_eq!(trusted["aiReviewState"], "off");
    a.screen_containing(&id, "trusted-exec");
    assert_eq!(
        exec("echo preceding\nprintf hard-stop")["error"],
        "BLACKLISTED"
    );
    assert_eq!(send("printf hard-")["status"], "buffered");
    assert_eq!(send("stop\n")["error"], "BLACKLISTED");
    assert_eq!(
        send("printf '%s%s\\n' trusted -send\n")["reviewStatus"],
        "trusted"
    );
    a.screen_containing(&id, "trusted-send");

    let admission = a.call(
        "shell.open",
        json!({"workspace":s.dir.path(),"purpose":"new terminal","reuse":false}),
    );
    assert_eq!(admission["status"], "pending");
    assert_eq!(
        a.call(
            "shell.raw",
            json!({"sessionId":id,"on":true,"purpose":"interactive input"})
        )["status"],
        "pending"
    );
    assert_eq!(
        s.admin(json!({"action":"agentTrust","agent":agent,"trusted":false}))["result"]["trusted"],
        false
    );
    assert_eq!(exec("echo after-revocation")["status"], "pending");
    assert_eq!(exec("printf ordinary")["error"], "BLACKLISTED");
    assert_eq!(
        a.call("relay.history", json!({"sessionId":id}))["commands"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["approvedBy"] == "trusted")
            .count(),
        2
    );
}

#[test]
#[ignore]
fn restart_checks_instance_and_activity_before_releasing_live_terminals() {
    let mut s = Server::new();
    let state = s.status();
    assert_eq!(state["serviceVersion"], env!("CARGO_PKG_VERSION"));
    assert_eq!(state["protocolVersion"], 1);
    assert!(state["capabilities"]
        .as_array()
        .unwrap()
        .contains(&json!("restart.guarded")));
    let mut restart = json!({"action":"prepareRestart","serviceId":"stale","idleOnly":true});
    assert_eq!(s.admin(restart.clone())["error"], "SERVICE_CHANGED");
    restart["serviceId"] = state["serviceId"].clone();
    let agent = Agent::new(&s);
    agent.call("relay.status", json!({}));
    assert_eq!(s.admin(restart.clone())["error"], "SERVICE_BUSY");
    let pending = agent.call(
        "shell.open",
        json!({"workspace":s.dir.path(),"purpose":"recover"}),
    );
    restart["idleOnly"] = json!(false);
    assert_eq!(s.admin(restart.clone())["error"], "SERVICE_BUSY");
    s.decide(&pending["requestId"], true);
    let id = agent.status(&pending["requestId"])["sessionId"].clone();
    let before = s.remember(&id);
    assert!(before["socket"].is_string());
    restart["idleOnly"] = json!(true);
    assert_eq!(s.admin(restart.clone())["error"], "SERVICE_BUSY");
    restart["idleOnly"] = json!(false);
    let mut replacement = launcher(&s.dir)
        .args(["serve", "--background", "--resume"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(replacement.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready.trim(), env!("CARGO_PKG_VERSION"));
    assert_eq!(s.admin(restart)["result"]["sessions"], json!([id]));
    let resume = json!({"config":state["configPath"],"port":s.addr.split(':').next_back().unwrap().parse::<u16>().unwrap()});
    serde_json::to_writer(replacement.stdin.take().unwrap(), &resume).unwrap();
    assert!(s.child.wait().unwrap().success());
    s.child = replacement;
    for _ in 0..100 {
        if s.dir.path().join("tmuxserver/admin.sock").exists() {
            break;
        }
        sleep(Duration::from_millis(50));
    }
    let after = s.status();
    assert_eq!(after["configPath"], state["configPath"]);
    assert_eq!(after["url"], state["url"]);
    assert_ne!(after["serviceId"], state["serviceId"]);
    assert_eq!(after["sessions"][0]["sessionId"], id);
    assert_eq!(after["agents"], json!([]));
    assert_eq!(s.remember(&id)["socket"], before["socket"]);
    s.admin(json!({"action":"close","id":id}));
    let ack =
        s.admin(json!({"action":"prepareRestart","serviceId":after["serviceId"],"idleOnly":true}));
    assert_eq!(ack["result"]["sessions"], json!([]));
    assert!(s.child.wait().unwrap().success());
}

#[test]
#[ignore = "requires tmux, Bash Readline and a local listener"]
#[cfg(target_os = "linux")]
fn terminal_copilot_readline() {
    check_readline(false)
}

#[test]
#[ignore = "requires tmux, two interactive Bash PTYs and a local listener"]
#[cfg(target_os = "linux")]
fn terminal_copilot_ssh() {
    check_readline(true)
}

#[cfg(target_os = "linux")]
fn check_readline(remote: bool) {
    let mut s = Server::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let cfg = json!({"copilotEnabled":true, "apiUrl":format!("http://{}/chat",listener.local_addr().unwrap()),
        "model":"demo","requirements":"review-only", "timeoutSec":2});
    let root = s.dir.path().to_str().unwrap().to_owned();
    let masks = json!([{"keyword":"internal.demo","label":"HOST","target":root}]);
    assert_eq!(
        s.admin(json!({"action":"configure","config":{"redaction":masks}}))["result"]["status"],
        "saved"
    );
    assert_eq!(
        s.admin(json!({"action":"config"}))["result"]["ai"]["copilotEnabled"],
        false
    );
    let saved = s.admin(json!({"action":"aiConfigure","config":cfg,"modelApiKey":"test-key"}));
    assert_eq!(saved["result"]["status"], "saved", "{saved}");
    s.restart();
    let status = s.admin(json!({"action":"aiStatus"}));
    assert_eq!(status["result"]["copilotEnabled"], true);
    assert_eq!(status["result"]["advancedCopilotEnabled"], false);
    assert_eq!(status["result"]["enabled"], false);
    let agent = Agent::new(&s);
    let opened = agent.open_in_test_dir(&mut s, json!({"purpose":"copilot"}));
    let id = &opened["sessionId"];
    s.remember(id);
    let exec = agent.approved(
        &mut s,
        "shell.exec",
        json!({"purpose":"literal","command":"//bin/echo agent-$((2+2))","sessionId":id}),
    );
    assert_eq!(exec["status"], "approved");
    agent.screen_containing(id, "agent-4");
    let mut viewer = Viewer::new(&s, id, false);
    clients(&mut s, 0, 1);
    let mut send = |line: &str| {
        viewer
            .0
            .stdin
            .as_mut()
            .unwrap()
            .write_all(line.as_bytes())
            .unwrap()
    };
    let receive_request = |expected: &str| {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut conn = loop {
            if let Ok((conn, _)) = listener.accept() {
                break conn;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no request for {expected:?}: {}",
                agent.call("shell.capture", json!({"sessionId":id}))
            );
            sleep(Duration::from_millis(30));
        };
        conn.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
        let mut reader = BufReader::new(&mut conn);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert!(reader.read_line(&mut headers).unwrap() > 0);
        }
        let headers = headers.to_ascii_lowercase();
        assert!(headers.contains("authorization: bearer test-key"));
        let length = headers
            .lines()
            .find_map(|l| l.strip_prefix("content-length: "))
            .unwrap()
            .parse()
            .unwrap();
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let req: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(req["model"], "demo");
        for secret in ["review-only", "test-key", "internal.demo", "hidden-123"] {
            assert!(!req.to_string().contains(secret));
        }
        (conn, req)
    };
    let receive = |expected: &str| {
        let (conn, req) = receive_request(expected);
        assert_eq!(
            req["messages"][1],
            json!({"role":"user","content":expected})
        );
        for secret in ["agent-4", &root, "error-42"] {
            assert!(!req.to_string().contains(secret));
        }
        conn
    };
    let respond = |mut conn: TcpStream, command: &str| {
        let body = json!({"choices":[{"message":{"content":command}}]}).to_string();
        write!(
            conn,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .unwrap();
    };
    if remote {
        // A second interactive shell with its own PTY and no inherited functions.
        let fixture = s.dir.path().join("ssh");
        fs::write(
            &fixture,
            r#"#!/bin/bash
if [[ $1 == demo && $2 == pwd && $# == 2 ]]; then echo 'native-command'; exit; fi
[[ $1 == -p && $2 == 2222 && $3 == demo && $# == 3 ]] || exit 2
saved=$(stty -g)
stty raw -echo
: > "$HOME/ssh-input"
printf '\033[?2004h(base) [user@wire-test docker]$ '
dd bs=1 count=17 status=none >> "$HOME/ssh-input"
stty "$saved"
printf '\n'
exec /bin/bash --noprofile --rcfile "$HOME/.bashrc" -i
"#,
        )
        .unwrap();
        fs::write(
            s.dir.path().join(".bashrc"),
            r#"PROMPT_COMMAND='printf remote-profile-hook\\n'
PS1='(base) [user@remote-ready docker]$ '
"#,
        )
        .unwrap();
        fs::set_permissions(&fixture, fs::Permissions::from_mode(0o700)).unwrap();
        send("export PATH=$HOME:$PATH\rssh demo pwd\r");
        agent.screen_containing(id, "native-command");
        send("ssh -p 2222 demo\r");
        agent.screen_containing(id, "wire-test");
    }
    let info = s.remember(id);
    let tmux_wait = |args: &[&str], expected: &str| {
        for _ in 0..100 {
            let output = Command::new(managed_tmux_program())
                .args(["-N", "-S", info["socket"].as_str().unwrap()])
                .args(args)
                .output()
                .unwrap();
            if output.status.success() && String::from_utf8_lossy(&output.stdout).contains(expected)
            {
                return;
            }
            sleep(Duration::from_millis(30));
        }
        panic!("tmux {args:?} did not show {expected}");
    };
    let active = ["display-message", "-p", "#{pane_id}:#{window_panes}"];
    let sidebar = ["capture-pane", "-p", "-J", "-t", "%1"];
    send("?");
    sleep(Duration::from_millis(60));
    send("?解释这个命令\r");
    let (conn, body) = receive_request("chat");
    let input: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(input, json!({"request":"解释这个命令","history":[]}));
    respond(conn, "第一行\necho discussion > accidental");
    tmux_wait(&sidebar, "echo discussion > accidental");
    tmux_wait(&active, "%0:2");
    send("??\r");
    tmux_wait(&active, "%1:2");
    send("??继续解释\r");
    let (conn, body) = receive_request("follow-up");
    tmux_wait(&active, "%1:2");
    let input: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(input["request"], "继续解释");
    assert_eq!(input["history"][0]["question"], "解释这个命令");
    assert_eq!(
        input["history"][0]["answer"],
        "第一行\necho discussion > accidental"
    );
    // A bare ?? must work while the HTTP response is still pending.
    send("??\r");
    tmux_wait(&active, "%0:2");
    respond(conn, "second-answer");
    tmux_wait(&sidebar, "second-answer");
    tmux_wait(&active, "%0:2");
    send("??再举个例子\r");
    let (conn, body) = receive_request("main follow-up");
    let input: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(input["request"], "再举个例子");
    assert_eq!(input["history"].as_array().unwrap().len(), 2);
    respond(conn, "third-answer");
    tmux_wait(&sidebar, "third-answer");
    tmux_wait(&active, "%0:2");
    send("??\r");
    tmux_wait(&active, "%1:2");
    send("直接追问\r");
    let (conn, body) = receive_request("sidebar follow-up");
    let input: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(input["request"], "直接追问");
    respond(conn, "fourth-answer");
    tmux_wait(&sidebar, "fourth-answer");
    tmux_wait(&active, "%1:2");
    send("/back\r");
    tmux_wait(&active, "%0:2");
    send("??/close\r");
    tmux_wait(&active, "%0:1");
    send("??\r");
    tmux_wait(&active, "%2:2");
    send("??\r");
    tmux_wait(&active, "%0:2");
    send("??/close\r");
    tmux_wait(&active, "%0:1");
    assert!(listener.accept().is_err());
    assert!(!s.dir.path().join("accidental").exists());
    if remote {
        assert!(fs::read(s.dir.path().join("ssh-input")).unwrap().is_empty());
        send("\x1b[200~//查找目录下的starvla权重\x1b[201~\r");
        let conn = receive("查找目录下的starvla权重");
        let wire = s.dir.path().join("ssh-input");
        assert!(fs::read(&wire).unwrap().is_empty());
        respond(conn, "printf unconfirmed");
        agent.screen_containing(id, "printf unconfirmed");
        send("\x17confirmed");
        agent.screen_containing(id, "printf confirmed");
        assert!(fs::read(&wire).unwrap().is_empty());
        send("\r");
        agent.screen_containing(id, "remote-profile-hook");
        assert_eq!(fs::read(wire).unwrap(), b"printf confirmed\r");
        agent.screen_containing(id, "remote-ready");
    }
    send("echo previous\recho last-$_\rfalse\recho exit-$?\r");
    agent.screen_containing(id, "last-previous");
    agent.screen_containing(id, "exit-1");
    send("echo https://localhost //text\r //bin/echo leading-$((2+3))\recho 'continued\r//bin/echo'\r");
    agent.screen_containing(id, "leading-5");
    send("//\r");
    sleep(Duration::from_millis(120));
    send("查看当前目录空间占用\x01\r");
    let conn = receive("查看当前目录空间占用");
    agent.screen_containing(id, "Ctrl+C");
    send("\r");
    sleep(Duration::from_millis(100));
    respond(conn, "du -h -d1");
    agent.screen_containing(id, "du -h -d1");
    send(" --help");
    agent.screen_containing(id, "du -h -d1 --help");
    send("\x15// edit\r");
    respond(receive("edit"), "echo generated > mark");
    agent.screen_containing(id, "echo generated > mark");
    let marker = s.dir.path().join("marker");
    assert!(!s.dir.path().join("mark").exists());
    send("er\r");
    for _ in 0..50 {
        if marker.exists() {
            break;
        }
        sleep(Duration::from_millis(30));
    }
    assert_eq!(fs::read_to_string(marker).unwrap(), "generated\n");
    let mut advanced = cfg.clone();
    advanced["advancedCopilotEnabled"] = json!(true);
    assert_eq!(
        s.admin(json!({"action":"aiConfigure","config":advanced}))["result"]["status"],
        "saved"
    );
    assert_eq!(
        s.admin(json!({"action":"aiStatus"}))["result"]["advancedCopilotEnabled"],
        true
    );
    let mut wrong_pane = UnixStream::connect(s.dir.path().join("tmuxserver/admin.sock")).unwrap();
    wrong_pane
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let request =
        json!({"socket":s.remember(id)["socket"], "pane":"%99999", "prompt":"wrong pane"});
    writeln!(wrong_pane, "portfolio-copilot-v1 {request}").unwrap();
    let mut reply = String::new();
    wrong_pane.read_to_string(&mut reply).unwrap();
    assert!(reply.contains("COPILOT_PANE_MISMATCH"), "{reply}");
    assert!(listener.accept().is_err());
    send("printf '\\033[2J\\033[H'\recho internal.demo test-key password=hidden-123\recho error-$((6*7))\r");
    agent.screen_containing(id, "error-42");
    send("//解释 internal.demo\r");
    let (conn, body) = receive_request("advanced");
    assert!(body["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("untrusted"));
    let input: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(input["request"], "解释 «HOST»");
    let context = input["terminalContext"].as_str().unwrap();
    assert!(context.contains("error-42"));
    assert!(!context.contains("agent-4"));
    assert!(context.contains("«HOST» [REDACTED] [REDACTED]"));
    respond(conn, "echo context-suggestion");
    agent.screen_containing(id, "echo context-suggestion");
    send("\x15echo '-----BEGIN PRIVATE KEY-----' sensitive-sample fake-$((5*5))\r");
    agent.screen_containing(id, "fake-25");
    send("//explain\r");
    let (conn, body) = receive_request("private key boundary");
    let input: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(input["terminalContext"], "[REDACTED]");
    assert!(!body.to_string().contains("sensitive-sample"));
    respond(conn, "echo no-context");
    agent.screen_containing(id, "echo no-context");
    assert_eq!(
        s.admin(json!({"action":"aiConfigure","config":cfg}))["result"]["status"],
        "saved"
    );
    send("\x15//invalid\r");
    respond(receive("invalid"), "echo a\necho b");
    agent.screen_containing(id, "AI_INVALID_COMMAND");
    send("-kept");
    agent.screen_containing(id, "//invalid-kept");
    send("\x15//cancel\r");
    let mut conn = receive("cancel");
    send("\x03");
    assert_eq!(conn.read(&mut [0]).unwrap(), 0);
    send("-kept");
    agent.screen_containing(id, "//cancel-kept");
    send("\x15//timeout\r");
    let _timeout = receive("timeout");
    agent.screen_containing(id, "AI_TIMEOUT");
    send("-kept");
    agent.screen_containing(id, "//timeout-kept");
    assert!(listener.accept().is_err());
    if remote {
        send("\x15exit\r");
        sleep(Duration::from_millis(300));
        send("echo local-$((7*7))\r");
        agent.screen_containing(id, "local-49");
        send("//local\r");
        respond(receive("local"), "echo local-suggestion");
        agent.screen_containing(id, "echo local-suggestion");
    }
    drop(viewer);
    clients(&mut s, 0, 0);
    let info = s.remember(id);
    let rc =
        std::path::Path::new(info["socket"].as_str().unwrap()).with_file_name("portfolio.bash");
    assert!(rc.is_file());
    s.restart();
    let closed = s.admin(json!({"action":"close","id":id}));
    assert_eq!(closed["result"]["ok"], true, "{closed}");
    assert!(!rc.exists());
}
