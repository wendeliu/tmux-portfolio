//! 2026-12-22
//! 目的 让桌面保留审批和管理界面，已经交接的终端能够跨窗口重建继续运行。
//! 思路 桌面复用本机管理套接字，以固定首行进入 S-RPC 控制分支，随后发送登录窗口所需环境。
//! 后台为连接登记一个桌面 ID。之后窗口逐条发送审批和管理操作，后台逐条返回结果和最新快照。
//! 套接字关闭时，后台移除该桌面 ID。终端和应用申请由后台的 `Manager` 持有，
//! 新窗口用自己的桌面 ID 读取同一批会话，仍以原会话 ID 定位终端。
//! 这里传输的是操作、状态和错误消息。应用的协议数据继续走 tmux 窗格和已交接程序之间的通道。
use super::{Identity, Status};
use crate::core::{uid, Shared};
use anyhow::{ensure, Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader as SyncReader, Read, Write},
    os::unix::{fs::MetadataExt, net::UnixStream as SyncStream},
    path::PathBuf,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::timeout,
};

pub const GREETING: &[u8] = b"SRPC-DESKTOP/1\n";
const MAX_LINE: u64 = 1024 * 1024;
// 2026-12-22 目的 让后台能在发起审批的图形会话里打开登录窗口。
// 思路 DISPLAY、WAYLAND_DISPLAY 和 XAUTHORITY 用于连接显示服务，
// DBUS_SESSION_BUS_ADDRESS 用于联系该桌面会话里的终端服务，SSH_AUTH_SOCK 用于登录期的 SSH 认证。
// 变量名在桌面读取和后台实际启动进程两处都按此清单过滤。
const DISPLAY_VARIABLES: &[&str] = &[
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "DBUS_SESSION_BUS_ADDRESS",
    "SSH_AUTH_SOCK",
];

// 2026-12-22 目的 将桌面管理入口限定给运行同一个 Portfolio 可执行文件的进程。
// 思路 本机管理入口先核对 UID，再把 Unix 套接字提供的对端 PID 传进来。
// 比较 /proc 中两个实际执行映像的设备号和 inode，可以识别同 UID 下执行其他文件的程序，
// 也能区分升级前仍在运行的旧映像与新安装的文件。
pub fn verify_peer(pid: i32) -> Result<()> {
    let expected = std::fs::metadata("/proc/self/exe")?;
    let actual = std::fs::metadata(format!("/proc/{pid}/exe"))?;
    ensure!(
        expected.dev() == actual.dev() && expected.ino() == actual.ino(),
        "S-RPC desktop connection requires the Portfolio executable"
    );
    Ok(())
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Environment(BTreeMap<String, String>);

impl Environment {
    fn current() -> Self {
        Self(
            DISPLAY_VARIABLES
                .iter()
                .filter_map(|&name| std::env::var(name).ok().map(|value| (name.into(), value)))
                .collect(),
        )
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &String)> {
        self.0
            .iter()
            .filter(|(name, _)| DISPLAY_VARIABLES.contains(&name.as_str()))
    }
}

// 2026-12-22 目的 让窗口重建后显示原会话，并知道哪一条仍可审批。
// 思路 identity 提供会话 ID 和程序身份，status 提供阶段、指纹和更新时间。
// pending 是后台对审批通道当前是否可用的判断，能区分尚待审批与刚收到决定、工作线程尚未更新阶段的请求。
#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
    pub identity: Identity,
    pub status: Status,
    pub pending: bool,
}

// 2026-12-22 目的 让桌面一次取得重绘所需数据。
// 思路 每次成功的管理调用返回完整快照。应用申请与手动登录分别列出，
// 同时返回后台保存的可信程序列表和监听错误，便于新连接独立恢复界面。
#[derive(Default, Serialize, Deserialize)]
pub struct State {
    pub requests: Vec<Entry>,
    pub manual: Option<Entry>,
    pub trusted: Vec<PathBuf>,
    pub error: String,
}

// 2026-12-22 目的 保留应用申请的三种审批结果。
// 思路 Deny 结束这次申请，Allow 只批准本次，Trust 先持久保存程序路径和指纹，再批准当前申请。
#[derive(Serialize, Deserialize)]
pub enum Decision {
    Deny,
    Allow,
    Trust,
}

// 2026-12-22 目的 让桌面发出管理意图，由后台核对目标和阶段。
// 思路 新开手动会话和移除信任使用程序路径。审批、结束和清除条目使用已有会话 ID。
// 重连使用旧会话 ID 让后台重新查找程序路径，并给这次新登录分配独立的会话 ID。
#[derive(Serialize, Deserialize)]
pub enum Action {
    Status,
    Open(PathBuf),
    Reconnect(String),
    ApproveManual(String),
    Decide(String, Decision),
    Forget(PathBuf),
    End(String),
    DismissManual(String),
}

type Reply = std::result::Result<State, String>;

// 2026-12-22 目的 让窗口只持有管理连接，关闭窗口时能及时通知后台。
// 思路 SyncReader 在同一条 UnixStream 上发送命令并读取响应行，也保留一次读取中读到的后续字节。
// 这个对象被释放时，后台的读循环收到 EOF，再按当前审批状态处理尚未批准的会话。
pub struct Client(SyncReader<SyncStream>);

impl Client {
    pub fn connect() -> Result<Self> {
        let mut stream = crate::local::connect_admin()?;
        // 2026-12-22 目的 复用现有管理套接字建立桌面连接。
        // 思路 connect_admin 已校验服务 UID 并设置正常管理操作的读超时。
        // 写入首行后紧接一行环境 JSON，后台完成登记后继续用该连接接收管理操作。
        stream.write_all(GREETING)?;
        serde_json::to_writer(&mut stream, &Environment::current())?;
        stream.write_all(b"\n")?;
        Ok(Self(SyncReader::new(stream)))
    }

    // 2026-12-22 目的 让桌面区分操作失败和连接失效。
    // 思路 同一连接按请求顺序处理，每次写一行 Action 并读回一行 Reply。
    // 外层 Result 表示写入、读取或解码是否成功，内层 Reply 表示后台接受或拒绝了本次操作。
    // 读取检查字节上限和换行符，半条响应不会被当作完整结果。
    pub fn call(&mut self, action: Action) -> Result<Reply> {
        serde_json::to_writer(self.0.get_mut(), &action)?;
        self.0.get_mut().write_all(b"\n")?;
        let mut line = Vec::new();
        (&mut self.0)
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut line)?;
        ensure!(
            line.len() as u64 <= MAX_LINE && line.last() == Some(&b'\n'),
            "Invalid S-RPC desktop response"
        );
        Ok(serde_json::from_slice(&line)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-12-22 目的 验证同 UID 不能单独满足桌面身份校验。
    // 思路 当前测试进程与 /proc/self/exe 相同，应通过。用相同用户启动的 sleep 执行另一个映像，
    // 它必须被拒绝。测试先结束子进程再断言，以免失败时留下进程。
    #[test]
    fn desktop_control_checks_peer_executable() -> Result<()> {
        verify_peer(std::process::id().try_into()?)?;
        let mut other = std::process::Command::new("/usr/bin/sleep")
            .arg("5")
            .spawn()?;
        let rejected = verify_peer(other.id().try_into()?).is_err();
        other.kill()?;
        other.wait()?;
        assert!(rejected);
        Ok(())
    }
}

// 2026-12-22 目的 在持久连接上区分完整消息、正常退出和截断消息。
// 思路 一次最多读一个带换行的 JSON 值，额外容许读取一字节以检测越界。
// 一字节也没有读到时返回 None，让上层处理桌面断开。已读到部分内容但缺少行尾属于协议错误。
async fn read<T: DeserializeOwned>(stream: &mut BufReader<UnixStream>) -> Result<Option<T>> {
    let mut line = Vec::new();
    stream
        .take(MAX_LINE + 1)
        .read_until(b'\n', &mut line)
        .await?;
    if line.is_empty() {
        return Ok(None);
    }
    ensure!(
        line.len() as u64 <= MAX_LINE && line.last() == Some(&b'\n'),
        "Invalid S-RPC desktop request"
    );
    Ok(Some(serde_json::from_slice(&line)?))
}

// 2026-12-22 目的 以管理连接的真实存续状态记录审批窗口。
// 思路 在有限时间内接收环境，再在 Core 中登记新 ID，保证后续命令能找到发起窗口的环境。
// 读到 Action 后只在执行操作和取快照时持有 Core 锁，写响应前释放锁，
// 避免桌面暂时停止读取时占用其他后台会话。业务拒绝封装进回复，连接仍可接收下一条消息。
// 把读写循环放入独立的 async 块，EOF 和带 ? 提前结束的 I/O 错误都会回到同一登记清理路径。
// desktop_close 按 ID 移除窗口，再决定是否取消仍待批准的申请。
pub async fn serve(mut stream: BufReader<UnixStream>, core: Shared) -> Result<()> {
    let environment = timeout(Duration::from_secs(3), read::<Environment>(&mut stream))
        .await??
        .context("Missing S-RPC desktop environment")?;
    let id = uid();
    {
        let mut core = core.lock().await;
        ensure!(!core.stopping, "STOPPING");
        core.srpc
            .as_mut()
            .context("S-RPC unavailable")?
            .desktop_open(id.clone(), environment);
    }
    let result = async {
        while let Some(action) = read::<Action>(&mut stream).await? {
            let reply: Reply = {
                let mut core = core.lock().await;
                if core.stopping {
                    break;
                }
                core.srpc
                    .as_mut()
                    .context("S-RPC unavailable")?
                    .manage(&id, action)
                    .map_err(|err| format!("{err:#}"))
            };
            let mut line = serde_json::to_vec(&reply)?;
            line.push(b'\n');
            timeout(Duration::from_secs(3), stream.get_mut().write_all(&line)).await??;
        }
        Ok(())
    }
    .await;
    if let Some(manager) = &mut core.lock().await.srpc {
        manager.desktop_close(&id);
    }
    result
}
