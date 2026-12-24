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

// 2026-12-22 目的 核对 Debian 包的材料边界。
// 思路 从 Cargo 元数据、包文件清单和构建结果取得源路径，逐项解析软链接。
// 核对通过才使用该路径，确保项目内的入口不会间接引用目录外的文件。
fn project_path(root: &Path, path: &Path, deb_only: bool) -> Result<std::path::PathBuf> {
    if !deb_only {
        return Ok(path.to_owned());
    }
    let resolved = path.canonicalize()?;
    ensure!(
        resolved.starts_with(root),
        "Debian packaging path is outside the project: {}",
        resolved.display()
    );
    Ok(resolved)
}

fn main() -> Result<()> {
    ensure!(
        cfg!(all(target_os = "linux", target_arch = "x86_64")),
        "Linux x86_64 required"
    );
    let version = env!("CARGO_PKG_VERSION");
    let maintainer = env!("CARGO_PKG_AUTHORS");
    // 2026-12-22 目的 为 --deb 选择单包输出，复用原有的包文件清单和 Debian 元数据。
    // 思路 标志只控制此轮的输入边界和产物。先读取锁定依赖的元数据，再编译入包程序；
    // 这样能在复制材料前确认依赖清单、构建目录与项目位于同一目录边界内。
    let deb_only = std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--deb"));
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).canonicalize()?;
    std::env::set_current_dir(&root)?;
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
    if deb_only {
        project_path(&root, target, true)?;
        for pkg in meta["packages"].as_array().unwrap() {
            project_path(
                &root,
                Path::new(pkg["manifest_path"].as_str().unwrap()),
                true,
            )?;
        }
    }
    let mut build = Command::new(env!("CARGO"));
    build.args([
        "build",
        "--locked",
        "--offline",
        "--release",
        "--bin",
        "tmux-portfolio",
    ]);
    // 2026-12-22 目的 确保 amd64 Debian 包使用 GNU/Linux 目标的本次构建结果。
    // 思路 单包入口显式构建 x86_64-unknown-linux-gnu，并从该目标专属目录取文件。
    // 这样环境中的其他默认目标或共用构建目录里旧的二进制不会进入本次包。
    let binary = if deb_only {
        let platform = "x86_64-unknown-linux-gnu";
        build.args(["--target", platform]);
        target.join(platform).join("release/tmux-portfolio")
    } else {
        target.join("release/tmux-portfolio")
    };
    run(&mut build)?;
    // 2026-12-22 目的 在获准目录内暂存并复制 Debian 包材料。
    // 思路 临时包目录由已检查的项目构建目录提供。复制时再对二进制、桌面入口、
    // 图标和文档的真实路径做校验，使文件清单里的相对路径无法绕过目录边界。
    let stage = if deb_only {
        tempfile::tempdir_in(target)?
    } else {
        tempfile::tempdir()?
    };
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
    fs::copy(project_path(&root, &binary, deb_only)?, &bin)?;
    fs::copy(
        project_path(
            &root,
            Path::new("packaging/tmux-portfolio.desktop"),
            deb_only,
        )?,
        usr.join("share/applications/tmux-portfolio.desktop"),
    )?;
    fs::copy(
        project_path(&root, Path::new("packaging/tmux-portfolio.svg"), deb_only)?,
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
        "preview/exec-en.png",
        "preview/exec-zh.png",
        "preview/history-en.png",
        "preview/history-zh.png",
        "preview/install-en.png",
        "preview/install-zh.png",
        "preview/light-zh.png",
        "preview/light.png",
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
    ] {
        let path = doc.join(file);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::copy(project_path(&root, Path::new(file), deb_only)?, path)?;
    }
    // 2026-12-22 目的 让直接读取的授权文本与复制进入包的材料遵守同一边界。
    // 思路 读取文本前检查解析后的源路径，再按原版权模板合并出包所需的许可说明。
    fs::write(doc.join("copyright"),format!(
        "tmux portfolio\n\n{}\ntmux-mcp-rs\n\n{}\nSee THIRD-PARTY.txt and licenses/ for other dependencies.\n",
        fs::read_to_string(project_path(&root, Path::new("LICENSE"), deb_only)?)?,
        fs::read_to_string(project_path(&root, Path::new("vendor/tmux-mcp/LICENSE"), deb_only)?)?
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
                // 2026-12-22 目的 将依赖的许可证纳入包材料的目录检查。
                // 思路 依照 Cargo 元数据找到实际 crate 目录，复制前再次检查单个许可证文件。
                fs::copy(
                    project_path(&root, &e.path(), deb_only)?,
                    licenses.join(format!("{tag}-{file}")),
                )?;
            }
        }
    }
    fs::write(doc.join("THIRD-PARTY.txt"), notices)?;
    normalize(stage.path())?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755))?;
    let out = root.join("release");
    fs::create_dir_all(&out)?;
    let out = project_path(&root, &out, deb_only)?;
    let tar = format!("tmux-portfolio-{version}-linux-x86_64.tar.gz");
    let deb = format!("tmux-portfolio_{version}_amd64.deb");
    // 2026-12-22 目的 让 --deb 只生成 Debian 包及其校验文件。
    // 思路 两种入口复用同一份暂存文件。原入口生成便携归档和通用清单，
    // 单包入口为本次 Debian 包写独立 SHA-256 文件，保留已有发布批次的通用清单。
    let checksums = if deb_only {
        format!("{deb}.sha256")
    } else {
        "SHA256SUMS".into()
    };
    if deb_only {
        for file in [&deb, &checksums] {
            ensure!(
                !out.join(file).is_symlink(),
                "Invalid Debian output path: {file}"
            );
        }
    } else {
        run(Command::new("tar")
            .args(["--owner=0", "--group=0", "-czf"])
            .arg(out.join(&tar))
            .arg("-C")
            .arg(&usr)
            .args(["bin", "share"]))?;
    }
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
    for file in std::iter::once(deb).chain((!deb_only).then_some(tar)) {
        sums.push_str(&format!(
            "{:x}  {file}\n",
            Sha256::digest(fs::read(out.join(&file))?)
        ));
    }
    fs::write(out.join(checksums), sums)?;
    Ok(())
}
