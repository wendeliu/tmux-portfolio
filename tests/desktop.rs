// Run on an isolated X server and a private D-Bus session. No user desktop access.
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::Duration,
};
struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
#[test]
#[ignore]
fn native_window() {
    let dir = tempfile::tempdir().unwrap();
    let mut x = Process(
        Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-screen",
                "0",
                "1280x800x24",
                "-nolisten",
                "tcp",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut display = String::new();
    BufReader::new(x.0.stdout.take().unwrap())
        .read_line(&mut display)
        .unwrap();
    assert!(!display.is_empty());
    let cmd = |bin: &str| {
        let mut c = Command::new(bin);
        c.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C.UTF-8")
            .env("HOME", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env("XDG_DATA_HOME", dir.path())
            .env("DISPLAY", format!(":{}", display.trim()))
            .env("LIBGL_ALWAYS_SOFTWARE", "1");
        c
    };
    let path = dir.path().join("tmux-portfolio");
    std::fs::copy(env!("CARGO_BIN_EXE_tmux-portfolio"), &path).unwrap();
    let bin = path.to_str().unwrap();
    let mut service = Process(
        cmd(bin)
            .args(["serve", "--port", "0"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut url = String::new();
    BufReader::new(service.0.stdout.take().unwrap())
        .read_line(&mut url)
        .unwrap();
    assert!(url.starts_with("http://"));
    let admin = |v: Value| {
        use std::io::Write;
        let mut sock =
            std::os::unix::net::UnixStream::connect(dir.path().join("tmuxserver/admin.sock"))
                .unwrap();
        sock.write_all(v.to_string().as_bytes()).unwrap();
        sock.shutdown(std::net::Shutdown::Write).unwrap();
        serde_json::from_reader::<_, Value>(sock).unwrap()["result"].clone()
    };
    let state = admin(json!({"action":"status"}));
    let mut desktop = cmd(bin);
    // Make winit prefer an unavailable Wayland display over the working X11 display.
    desktop.env("WAYLAND_DISPLAY", "unavailable-wayland");
    let mut gui = Process(desktop.arg("desktop").spawn().unwrap());
    let mut visible = false;
    for _ in 0..60 {
        let windows = cmd("/usr/bin/xwininfo")
            .args(["-root", "-tree"])
            .output()
            .unwrap();
        if String::from_utf8_lossy(&windows.stdout).contains("tmux portfolio") {
            visible = true;
            break;
        }
        sleep(Duration::from_millis(100))
    }
    assert!(visible);
    assert_eq!(
        admin(json!({"action":"status"}))["serviceId"],
        state["serviceId"]
    );
    let session = admin(json!({"action":"create","workspace":dir.path(),"alias":"desktop"}));
    let id = session["sessionId"].as_str().unwrap();
    let status = cmd("/usr/bin/dbus-run-session")
        .args(["--", bin, "connect", id, "--window"])
        .status();
    let closed = admin(json!({"action":"close","id":id}));
    assert_eq!(closed["ok"], true);
    assert!(gui.0.try_wait().unwrap().is_none());
    assert!(status.unwrap().success());
}
