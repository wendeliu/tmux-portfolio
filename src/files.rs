use crate::{core::uid, terminal::Record};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags, RenameFlags, Stat};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    io::{Read, Write},
    os::unix::fs::{FileExt, MetadataExt},
    path::{Component, Path},
    time::Instant,
};

const CHUNK: usize = 128 * 1024;
fn value<'a>(a: &'a Value, k: &str) -> Result<&'a str> {
    a[k].as_str().context("MISSING_ARGUMENT")
}
#[cfg(target_os = "linux")]
fn open(dir: &File, path: &Path, flags: OFlags) -> Result<File> {
    use rustix::fs::ResolveFlags;

    // openat2 rejects O_NONBLOCK combined with O_PATH.
    let flags = if flags.contains(OFlags::PATH) {
        flags
    } else {
        flags | OFlags::NONBLOCK
    };
    Ok(fs::openat2(
        dir,
        path,
        flags | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )?
    .into())
}
#[cfg(target_os = "linux")]
fn metadata(dir: &File, path: &Path) -> Result<Stat> {
    Ok(fs::fstat(open(dir, path, OFlags::PATH)?)?)
}
#[cfg(target_os = "macos")]
fn validate_component(path: &Path) -> Result<()> {
    // Each open is relative to the previously verified directory descriptor.
    ensure!(
        path.components().next().is_some_and(|part| {
            matches!(part, Component::Normal(_) | Component::CurDir)
                && part.as_os_str() == path.as_os_str()
        }),
        "INVALID_PATH"
    );
    Ok(())
}
#[cfg(target_os = "macos")]
fn open(dir: &File, path: &Path, flags: OFlags) -> Result<File> {
    validate_component(path)?;
    let file: File = fs::openat(
        dir,
        path,
        flags | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW,
        Mode::empty(),
    )?
    .into();
    ensure!(
        file.metadata()?.dev() == dir.metadata()?.dev(),
        "INVALID_PATH"
    );
    Ok(file)
}
#[cfg(target_os = "macos")]
fn metadata(dir: &File, path: &Path) -> Result<Stat> {
    validate_component(path)?;
    let stat = fs::statat(dir, path, AtFlags::SYMLINK_NOFOLLOW)?;
    ensure!(
        FileType::from_raw_mode(stat.st_mode) != FileType::Symlink
            && stat.st_dev == fs::fstat(dir)?.st_dev,
        "INVALID_PATH"
    );
    Ok(stat)
}
fn target(r: &Record, a: &Value, parents: bool) -> Result<(File, String)> {
    let root = Path::new(&r.info.cwd);
    let dir = File::open(root)?;
    r.check_root(&dir.metadata()?)?;
    let path = Path::new(value(a, "path")?);
    let rel = if path.is_absolute() {
        path.strip_prefix(root)?
    } else {
        path
    };
    ensure!(
        rel.components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir)),
        "INVALID_PATH"
    );
    let Some(name) = rel.file_name() else {
        return Ok((dir, ".".into()));
    };
    let parent = rel
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut dir = dir;
    for component in parent.components() {
        if let Component::Normal(name) = component {
            if parents {
                mkdir(&dir, Path::new(name))?;
            }
            dir = open(&dir, Path::new(name), OFlags::RDONLY | OFlags::DIRECTORY)?;
        }
    }
    Ok((dir, name.to_str().context("INVALID_PATH")?.to_string()))
}
fn read_file(dir: &File, name: &str) -> Result<File> {
    let f = open(dir, Path::new(name), OFlags::RDONLY)?;
    ensure!(f.metadata()?.is_file(), "NOT_REGULAR");
    Ok(f)
}
fn decode(a: &Value, limit: usize) -> Result<Vec<u8>> {
    let data = B64
        .decode(value(a, "contentBase64")?)
        .context("INVALID_BASE64")?;
    ensure!(data.len() <= limit, "CHUNK_TOO_LARGE");
    Ok(data)
}
const SMALL: usize = 8 * 1024 * 1024;
fn mkdir(dir: &File, path: &Path) -> Result<()> {
    match fs::mkdirat(dir, path, Mode::RWXU) {
        Ok(()) => {}
        Err(rustix::io::Errno::EXIST) => {
            open(dir, path, OFlags::RDONLY | OFlags::DIRECTORY)?;
        }
        Err(e) => return Err(e.into()),
    }
    Ok(())
}
fn remove(
    dir: &File,
    name: &str,
    recursive: bool,
    depth: usize,
    dry: bool,
    path: &Path,
    policy: &crate::policy::Policy,
    root: &str,
) -> Result<()> {
    ensure!(name != "." && name != ".." && depth < 96, "INVALID_PATH");
    let arg = json!({"path":path,"recursive":recursive});
    ensure!(
        policy.assess(root, "fs.rm", &arg)?.decision != "deny",
        "BLACKLISTED"
    );
    let kind = FileType::from_raw_mode(metadata(dir, Path::new(name))?.st_mode);
    ensure!(
        matches!(kind, FileType::RegularFile | FileType::Directory),
        "INVALID_PATH"
    );
    if kind == FileType::Directory && recursive {
        let child = open(dir, Path::new(name), OFlags::RDONLY | OFlags::DIRECTORY)?;
        for entry in fs::Dir::read_from(&child)? {
            let entry = entry?;
            let n = entry.file_name().to_str()?;
            if n != "." && n != ".." {
                remove(&child, n, true, depth + 1, dry, &path.join(n), policy, root)?;
            }
        }
    }
    if dry {
        return Ok(());
    }
    fs::unlinkat(
        dir,
        name,
        if kind == FileType::Directory {
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        },
    )?;
    Ok(())
}
struct Staging {
    dir: File,
    tmp: String,
    name: String,
    file: File,
    mode: Mode,
    overwrite: bool,
}
impl Staging {
    fn new(dir: File, name: String, a: &Value) -> Result<Self> {
        let mode = a["mode"].as_u64().unwrap_or(0o600);
        ensure!(mode <= 0o777 && name != ".", "INVALID_MODE");
        let tmp = format!(".tmuxserver-{}", uid());
        let file = fs::openat(
            &dir,
            &tmp,
            OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?
        .into();
        Ok(Self {
            dir,
            tmp,
            name,
            file,
            mode: Mode::from_bits_truncate(mode as _),
            overwrite: a["overwrite"] == true,
        })
    }
    fn commit(&mut self) -> Result<()> {
        let identity = fs::statat(&self.dir, &self.tmp, AtFlags::SYMLINK_NOFOLLOW)?;
        ensure!(
            identity.st_ino == self.file.metadata()?.ino(),
            "STAGING_CHANGED"
        );
        if self.overwrite {
            match fs::statat(&self.dir, &self.name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(m) => ensure!(
                    fs::FileType::from_raw_mode(m.st_mode) == fs::FileType::RegularFile,
                    "INVALID_PATH"
                ),
                Err(rustix::io::Errno::NOENT) => {}
                Err(e) => return Err(e.into()),
            }
        }
        fs::fchmod(&self.file, self.mode)?;
        self.file.sync_all()?;
        fs::renameat_with(
            &self.dir,
            &self.tmp,
            &self.dir,
            &self.name,
            if self.overwrite {
                RenameFlags::empty()
            } else {
                RenameFlags::NOREPLACE
            },
        )?;
        self.tmp.clear();
        Ok(())
    }
}
impl Drop for Staging {
    fn drop(&mut self) {
        if !self.tmp.is_empty() {
            let _ = fs::unlinkat(&self.dir, &self.tmp, AtFlags::empty());
        }
    }
}
fn stamp(f: &File) -> Result<(u64, i64, i64)> {
    let m = f.metadata()?;
    Ok((m.len(), m.ctime(), m.ctime_nsec()))
}
enum Direction {
    Upload(Staging, String),
    Download(File, (u64, i64, i64)),
}
struct Task {
    session: String,
    request: String,
    tool: String,
    io: Direction,
    hash: Sha256,
    size: u64,
    offset: u64,
    last: Instant,
    ranges: BTreeMap<u64, u64>,
    streams: u64,
    completed: Option<String>,
}
impl Task {
    fn file(&self) -> &File {
        match &self.io {
            Direction::Upload(s, _) => &s.file,
            Direction::Download(f, _) => f,
        }
    }
    fn status(&self) -> Value {
        json!({"status":if self.completed.is_some(){"completed"}else{"ready"},"size":self.size,"offset":self.offset,"streams":self.streams,
            "sha256":self.completed,"ranges":self.ranges.iter().map(|(l,r)|[l,r]).collect::<Vec<_>>(),"chunkBytes":CHUNK})
    }
    fn chunk(&mut self, a: &Value) -> Result<Value> {
        let start = a["offset"].as_u64().context("OFFSET_MISMATCH")?;
        ensure!(
            start < self.size || (start == 0 && self.size == 0),
            "OFFSET_MISMATCH"
        );
        let mut result = json!({});
        let bytes = match &self.io {
            Direction::Upload(_, _) => decode(a, CHUNK)?,
            Direction::Download(f, original) => {
                let mut buf = vec![0; (self.size - start).min(CHUNK as u64) as usize];
                f.read_exact_at(&mut buf, start)?;
                ensure!(stamp(f)? == *original, "SOURCE_CHANGED");
                result["contentBase64"] = json!(B64.encode(&buf));
                buf
            }
        };
        let end = start
            .checked_add(bytes.len() as u64)
            .context("SIZE_MISMATCH")?;
        ensure!(
            end <= self.size && (!bytes.is_empty() || self.size == 0),
            "SIZE_MISMATCH"
        );
        let replay = end <= self.offset || self.ranges.get(&start) == Some(&end);
        if replay && matches!(self.io, Direction::Upload(..)) {
            let mut original = vec![0; bytes.len()];
            self.file().read_exact_at(&mut original, start)?;
            ensure!(bytes == original, "CHUNK_CONFLICT");
        }
        if !replay {
            ensure!(
                start >= self.offset
                    && self
                        .ranges
                        .range(..end)
                        .next_back()
                        .is_none_or(|(_, to)| *to <= start),
                "CHUNK_CONFLICT"
            );
            ensure!(
                start == self.offset || self.ranges.len() < self.streams as usize * 128,
                "WINDOW_FULL"
            );
            if matches!(self.io, Direction::Upload(..)) {
                self.file().write_all_at(&bytes, start)?;
            }
            self.ranges.insert(start, end);
            while let Some(to) = self.ranges.remove(&self.offset) {
                let mut block = vec![0; (to - self.offset) as usize];
                self.file().read_exact_at(&mut block, self.offset)?;
                self.hash.update(block);
                self.offset = to;
            }
        }
        self.last = Instant::now();
        if self.offset == self.size && self.completed.is_none() {
            let hash = format!("{:x}", self.hash.clone().finalize());
            if let Direction::Upload(tmp, expected) = &mut self.io {
                ensure!(&hash == expected, "CHECKSUM_MISMATCH");
                tmp.commit()?;
            }
            self.completed = Some(hash);
        }
        let mut status = self.status();
        if result["contentBase64"].is_string() {
            status["contentBase64"] = result["contentBase64"].take();
        }
        Ok(status)
    }
}
#[derive(Default)]
pub struct Transfers(HashMap<String, Task>);
impl Transfers {
    pub fn active_count(&self) -> usize {
        self.0
            .values()
            .filter(|task| task.completed.is_none())
            .count()
    }
    pub fn count(&self, id: &str) -> usize {
        self.0
            .values()
            .filter(|t| t.session == id && t.completed.is_none())
            .count()
    }
    pub fn active(&self, key: &str) -> bool {
        self.0
            .values()
            .any(|t| t.request == key && t.completed.is_none())
    }
    pub fn revoke(&mut self, id: &str) {
        self.0.retain(|_, v| v.session != id)
    }
    pub fn expire(&mut self) -> Vec<String> {
        let mut expired = vec![];
        self.0.retain(|_, v| {
            let old = v.last.elapsed().as_secs() >= 300;
            if old && v.completed.is_none() {
                expired.push(v.request.clone())
            }
            !old
        });
        expired
    }
    pub fn execute(
        &mut self,
        r: &Record,
        tool: &str,
        a: &Value,
        policy: &crate::policy::Policy,
        request: &str,
    ) -> Result<Value> {
        let raw = value(a, "path")?;
        let root = &r.info.cwd;
        let out = policy.redact(root, raw);
        let (dir, name) = target(r, a, matches!(tool, "fs.put" | "fs.mkdir" | "fs.upload"))?;
        let path = Path::new(&name);
        match tool {
            "fs.stat" => {
                let m = metadata(&dir, path)?;
                let directory = FileType::from_raw_mode(m.st_mode) == FileType::Directory;
                return Ok(
                    json!({"path":out,"directory":directory,"isDirectory":directory,"isSymlink":false,"size":m.st_size,"mtime":m.st_mtime,"mode":format!("{:o}",m.st_mode)}),
                );
            }
            "fs.list" => {
                let file = open(&dir, path, OFlags::RDONLY | OFlags::DIRECTORY)?;
                let mut entries = vec![];
                let mut details = vec![];
                let offset = a["offset"].as_u64().unwrap_or(0) as usize;
                let mut skip = offset;
                let mut truncated = false;
                for entry in fs::Dir::read_from(&file)? {
                    let entry = entry?;
                    let n = entry.file_name().to_string_lossy();
                    if n == "." || n == ".." || n.starts_with(".tmuxserver-") {
                        continue;
                    }
                    if skip > 0 {
                        skip -= 1;
                        continue;
                    }
                    if entries.len() == 500 {
                        truncated = true;
                        break;
                    }
                    let Ok(m) = fs::statat(&file, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW)
                    else {
                        continue;
                    };
                    let kind = fs::FileType::from_raw_mode(m.st_mode);
                    let name = policy.redact(root, &n);
                    details.push(json!({"name":name,"size":m.st_size,"mode":m.st_mode,"mtime":m.st_mtime,
                        "isDirectory":kind==fs::FileType::Directory,"isSymlink":kind==fs::FileType::Symlink}));
                    entries.push(name);
                }
                return Ok(
                    json!({"path":out,"entries":entries,"details":details,"truncated":truncated,"offset":offset+entries.len()}),
                );
            }
            "fs.get" => {
                let limit = a["maxBytes"]
                    .as_u64()
                    .unwrap_or(SMALL as u64)
                    .min(SMALL as u64);
                let mut data = vec![];
                read_file(&dir, &name)?
                    .take(limit + 1)
                    .read_to_end(&mut data)?;
                ensure!(data.len() as u64 <= limit, "TOO_LARGE");
                let bytes = policy.file_bytes(root, &data);
                return Ok(
                    json!({"status":"completed","path":out,"size":bytes.len(),"contentBase64":B64.encode(bytes)}),
                );
            }
            "fs.put" => {
                let bytes = decode(a, SMALL)?;
                let mut tmp = Staging::new(dir, name, a)?;
                tmp.file.write_all(&bytes)?;
                tmp.commit()?;
                return Ok(json!({"status":"completed","path":out,"size":bytes.len()}));
            }
            "fs.mkdir" => mkdir(&dir, path)?,
            "fs.rm" => {
                for dry in [true, false] {
                    remove(
                        &dir,
                        &name,
                        a["recursive"] == true,
                        0,
                        dry,
                        Path::new(raw),
                        policy,
                        root,
                    )?
                }
            }
            "fs.upload" | "fs.download" => {
                ensure!(
                    self.0.values().filter(|t| t.completed.is_none()).count() < 16
                        && self.0.len() < 256,
                    "TASK_LIMIT"
                );
                let streams = a["streams"].as_u64().unwrap_or(1);
                ensure!((1..=8).contains(&streams), "INVALID_STREAMS");
                let (io, size) = if tool == "fs.upload" {
                    let hash = value(a, "sha256")?;
                    ensure!(
                        hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
                        "INVALID_HASH"
                    );
                    (
                        Direction::Upload(Staging::new(dir, name, a)?, hash.to_lowercase()),
                        a["size"].as_u64().context("INVALID_SIZE")?,
                    )
                } else {
                    let f = read_file(&dir, &name)?;
                    let original = stamp(&f)?;
                    (Direction::Download(f, original), original.0)
                };
                ensure!(size <= i64::MAX as u64, "INVALID_SIZE");
                let id = uid();
                self.0.insert(
                    id.clone(),
                    Task {
                        session: r.info.terminal_id.clone(),
                        request: request.into(),
                        tool: tool.into(),
                        io,
                        size,
                        hash: Sha256::new(),
                        offset: 0,
                        last: Instant::now(),
                        ranges: BTreeMap::new(),
                        streams,
                        completed: None,
                    },
                );
                return Ok(
                    json!({"status":"ready","taskId":id,"size":size,"chunkBytes":CHUNK,"streams":streams,"path":out}),
                );
            }
            _ => bail!("UNKNOWN_TOOL"),
        }
        Ok(json!({"status":"completed","path":out}))
    }
    pub fn progress(
        &mut self,
        r: &Record,
        tool: &str,
        a: &Value,
        db: &crate::storage::Store,
    ) -> Result<Value> {
        let id = value(a, "taskId")?;
        let t = self
            .0
            .get_mut(id)
            .filter(|v| v.session == r.info.terminal_id && v.tool == tool)
            .context("NOT_FOUND")?;
        match value(a, "phase")? {
            "abort" => {
                if t.completed.is_none() {
                    db.update(&t.request, json!({"status":"cancelled"}))?;
                }
                self.0.remove(id);
                Ok(json!({"status":"aborted"}))
            }
            "status" => Ok(t.status()),
            "chunk" => {
                let result = t.chunk(a);
                if let Ok(ref v) = result {
                    if v["status"] == "completed" {
                        db.update(
                            &t.request,
                            json!({"status":"completed","size":t.size,"sha256":v["sha256"]}),
                        )?;
                    }
                } else if t.offset == t.size && t.completed.is_none() {
                    db.update(&t.request, json!({"status":"failed"}))?;
                    self.0.remove(id);
                }
                result
            }
            _ => bail!("INVALID_PHASE"),
        }
    }
}
