// Local preview packages for the Ubuntu 24.04 x86_64 build host.
use anyhow::{ensure, Result};
use sha2::{Digest, Sha256};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};
fn run(cmd: &mut Command) -> Result<()> {
    ensure!(cmd.status()?.success(), "failed: {cmd:?}");
    Ok(())
}
fn normalize(path: &Path) -> Result<()> {
    let mode = if path.is_dir() {
        for entry in fs::read_dir(path)? {
            normalize(&entry?.path())?;
        }
        0o755
    } else {
        0o644
    };
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}
fn main() -> Result<()> {
    ensure!(
        cfg!(all(target_os = "linux", target_arch = "x86_64")),
        "Linux x86_64 required"
    );
    let version = env!("CARGO_PKG_VERSION");
    let maintainer = env!("CARGO_PKG_AUTHORS");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    std::env::set_current_dir(root)?;
    run(Command::new(env!("CARGO")).args([
        "build",
        "--locked",
        "--offline",
        "--release",
        "--bin",
        "tmux-portfolio",
    ]))?;
    let metadata = Command::new(env!("CARGO"))
        .args([
            "metadata",
            "--locked",
            "--offline",
            "--filter-platform",
            "x86_64-unknown-linux-gnu",
            "--format-version",
            "1",
        ])
        .output()?;
    ensure!(metadata.status.success(), "cargo metadata failed");
    let meta: serde_json::Value = serde_json::from_slice(&metadata.stdout)?;
    let target = Path::new(meta["target_directory"].as_str().unwrap());
    let stage = tempfile::tempdir()?;
    let usr = stage.path().join("usr");
    let doc = usr.join("share/doc/tmux-portfolio");
    let licenses = doc.join("licenses");
    for path in [
        usr.join("bin"),
        usr.join("share/applications"),
        usr.join("share/icons/hicolor/scalable/apps"),
        licenses.clone(),
    ] {
        fs::create_dir_all(path)?;
    }
    let bin = usr.join("bin/tmux-portfolio");
    fs::copy(target.join("release/tmux-portfolio"), &bin)?;
    fs::copy(
        "packaging/tmux-portfolio.desktop",
        usr.join("share/applications/tmux-portfolio.desktop"),
    )?;
    fs::copy(
        "packaging/tmux-portfolio.svg",
        usr.join("share/icons/hicolor/scalable/apps/tmux-portfolio.svg"),
    )?;
    // Keep the README's relative links usable in both distribution formats.
    for file in [
        "README.md",
        "GUIDE.zh-CN.md",
        "GUIDE.en.md",
        "LICENSE",
        "MCP.md",
        "S-RPC.md",
        "S-RPC-v1.md",
        "examples/srpc_echo.rs",
        "examples/srpc_framed_echo.rs",
        "examples/srpc/mod.rs",
        "examples/srpc/framed.rs",
        "skills/tmux-portfolio/SKILL.md",
        "vendor/tmux-mcp/README.md",
        "vendor/tmux-mcp/LICENSE",
        "preview/agents-en.png",
        "preview/agents-zh.png",
        "preview/api-en.png",
        "preview/api-zh.png",
        "preview/dark.png",
        "preview/exec-en.png",
        "preview/exec-zh.png",
        "preview/history-en.png",
        "preview/history-zh.png",
        "preview/install-en.png",
        "preview/install-zh.png",
        "preview/light.png",
        "preview/mac.png",
        "preview/open-en.png",
        "preview/open-zh.png",
        "preview/overview-en.png",
        "preview/overview-zh.png",
        "preview/policy-en.png",
        "preview/policy-zh.png",
        "preview/redaction-en.png",
        "preview/redaction-zh.png",
        "preview/settings-en.png",
        "preview/settings.png",
        "preview/xp.png",
    ] {
        let path = doc.join(file);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::copy(file, path)?;
    }
    fs::write(doc.join("copyright"),format!(
        "tmux portfolio\n\n{}\ntmux-mcp-rs\n\n{}\nSee THIRD-PARTY.txt and licenses/ for other dependencies.\n",
        fs::read_to_string("LICENSE")?,fs::read_to_string("vendor/tmux-mcp/LICENSE")?
    ))?;
    let mut notices = String::new();
    for pkg in meta["packages"].as_array().unwrap() {
        let name = pkg["name"].as_str().unwrap();
        if name == "tmux-portfolio" {
            continue;
        }
        let tag = format!("{}-{}", name, pkg["version"].as_str().unwrap());
        notices.push_str(&format!(
            "{}  {}  {}\n",
            tag,
            pkg["license"].as_str().unwrap_or("see crate"),
            pkg["repository"].as_str().unwrap_or("")
        ));
        let src = Path::new(pkg["manifest_path"].as_str().unwrap())
            .parent()
            .unwrap();
        for e in fs::read_dir(src)? {
            let e = e?;
            let file = e.file_name().to_string_lossy().into_owned();
            let upper = file.to_uppercase();
            if e.file_type()?.is_file()
                && ["COPYING", "NOTICE", "LICENSE", "LICENCE", "COPYRIGHT"]
                    .iter()
                    .any(|p| upper.starts_with(p))
            {
                fs::copy(e.path(), licenses.join(format!("{tag}-{file}")))?;
            }
        }
    }
    fs::write(doc.join("THIRD-PARTY.txt"), notices)?;
    normalize(stage.path())?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755))?;
    let out = root.join("release");
    fs::create_dir_all(&out)?;
    let tar = format!("tmux-portfolio-{version}-linux-x86_64.tar.gz");
    let deb = format!("tmux-portfolio_{version}_amd64.deb");
    run(Command::new("tar")
        .args(["--owner=0", "--group=0", "-czf"])
        .arg(out.join(&tar))
        .arg("-C")
        .arg(&usr)
        .args(["bin", "share"]))?;
    let control = stage.path().join("DEBIAN");
    fs::create_dir(&control)?;
    fs::write(
        control.join("control"),
        format!(
            "Package: tmux-portfolio
Version: {version}
Architecture: amd64
Maintainer: {maintainer} <wendeliu@users.noreply.github.com>
Section: utils
Priority: optional
Depends: libc6 (>= 2.39), libgcc-s1, bash, tmux (>= 3.4)
Recommends: gnome-terminal, zenity, fonts-noto-cjk, libgl1, libegl1, libxkbcommon0, libx11-6
Description: tmux portfolio - Local tmux manager and MCP service with manual approvals
"
        ),
    )?;
    run(Command::new("dpkg-deb")
        .args(["--build", "--root-owner-group"])
        .arg(stage.path())
        .arg(out.join(&deb)))?;
    let mut sums = String::new();
    for file in [deb, tar] {
        sums.push_str(&format!(
            "{:x}  {file}\n",
            Sha256::digest(fs::read(out.join(&file))?)
        ));
    }
    fs::write(out.join("SHA256SUMS"), sums)?;
    Ok(())
}
