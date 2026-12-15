use anyhow::{ensure, Context, Result};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const SKILL: &str = include_str!("../skills/tmux-portfolio/SKILL.md");
pub const DEFAULT_URL: &str = "http://127.0.0.1:17300/api/mcp";

pub fn custom_root(input: &str, home: Option<&Path>) -> Result<PathBuf> {
    let input = Path::new(input);
    let root = if let Ok(suffix) = input.strip_prefix("~") {
        home.context("找不到主目录，请输入绝对路径")?.join(suffix)
    } else {
        input.to_owned()
    };
    ensure!(root.is_absolute(), "请选择 skills 目录，或输入绝对路径");
    Ok(root)
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Installed,
    Current,
    Conflict,
}

pub fn install(root: &Path, url: &str, overwrite: bool) -> Result<Outcome> {
    ensure!(root.is_absolute(), "请选择绝对路径");
    let port = url
        .strip_prefix("http://127.0.0.1:")
        .and_then(|s| s.strip_suffix("/api/mcp"))
        .and_then(|s| s.parse::<u16>().ok());
    ensure!(port.is_some_and(|p| p > 0), "请检查服务显示的本机 MCP 地址");
    let contents = SKILL.replace(DEFAULT_URL, url);
    let dir = root.join("tmux-portfolio");
    fs::create_dir_all(root).context("无法创建 skills 目录，请检查路径和写入权限")?;
    match fs::create_dir(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            ensure!(
                dir.symlink_metadata()?.is_dir(),
                "tmux-portfolio 路径是链接或普通文件，请更换安装目录"
            );
        }
        Err(e) => return Err(e).context("无法创建 tmux-portfolio 目录，请检查写入权限"),
    }
    let dest = dir.join("SKILL.md");
    let exists = match dest.symlink_metadata() {
        Ok(meta) => {
            ensure!(meta.is_file(), "目标 SKILL.md 不是普通文件，已停止安装");
            if meta.len() == contents.len() as u64 && fs::read(&dest)? == contents.as_bytes() {
                return Ok(Outcome::Current);
            }
            if !overwrite {
                return Ok(Outcome::Conflict);
            }
            true
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.into()),
    };
    let mut temp = NamedTempFile::new_in(&dir).context("无法写入 Skill，请检查目录权限")?;
    temp.write_all(contents.as_bytes())?;
    temp.as_file().sync_all()?;
    if exists {
        temp.persist(&dest)?;
    } else {
        temp.persist_noclobber(&dest)?;
    }
    Ok(Outcome::Installed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn install_update_and_keep_neighbors() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let url = "http://127.0.0.1:30001/api/mcp";
        for suffix in [
            ".claude/skills",
            ".agents/skills",
            ".codex/skills",
            "其他 目录",
        ] {
            let root = custom_root(&format!("~/{suffix}"), Some(dir.path()))?;
            let path = root.join("tmux-portfolio/SKILL.md");
            assert_eq!(install(&root, url, false)?, Outcome::Installed);
            let contents = fs::read_to_string(&path)?;
            assert!(contents.contains(url) && !contents.contains(DEFAULT_URL));
            assert_eq!(install(&root, url, false)?, Outcome::Current);
            fs::write(&path, "personal skill")?;
            let other = path.with_file_name("other");
            fs::write(&other, "keep")?;
            assert_eq!(install(&root, url, false)?, Outcome::Conflict);
            assert_eq!(fs::read_to_string(&path)?, "personal skill");
            assert_eq!(install(&root, url, true)?, Outcome::Installed);
            assert_eq!(fs::read_to_string(path)?, contents);
            assert_eq!(fs::read_to_string(other)?, "keep");
        }
        Ok(())
    }
    #[test]
    fn reject_invalid_paths_and_links() -> Result<()> {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        assert!(custom_root("", Some(root)).is_err());
        assert!(custom_root("relative", Some(root)).is_err());
        assert!(install(root, "invalid", false).is_err());
        let target = root.join("tmux-portfolio");
        let other = root.join("other");
        fs::create_dir(&other)?;
        symlink(&other, &target)?;
        assert!(install(root, DEFAULT_URL, true).is_err());
        assert!(!other.join("SKILL.md").exists());
        fs::remove_file(&target)?;
        fs::create_dir(&target)?;
        symlink(other.join("SKILL.md"), target.join("SKILL.md"))?;
        assert!(install(root, DEFAULT_URL, true).is_err());
        assert!(!other.join("SKILL.md").exists());
        Ok(())
    }
}
