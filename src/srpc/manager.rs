//! 2026-12-22
//! 目的 把 S-RPC 会话的所有权从桌面窗口移到 Portfolio 后台，保留原有的两种接入方式。
//! 思路 Core 持有一个 Manager。应用入口的 Inbox 把经校验的 Request 交给它，
//! 每个 Request 保留审批、取消和状态通道。手动登录由它创建并持有原有的 Connection。
//! 桌面登记只保存 ID 和启动登录窗口所需的环境。界面从快照读状态，按会话 ID 发管理请求。
//! 最后一个桌面断开时，只向未批准的会话发送取消信号。已批准的 Request 或 Connection
//! 仍在同一个 Manager 中运行。后台定期收取新申请，并将终止条目保留为最近记录。
use super::{
    desktop::{Action, Decision, Entry, Environment, State},
    incoming::{Inbox, Request},
    Connection, Identity, Status,
};
use anyhow::{ensure, Context, Result};
use std::{
    os::unix::fs::FileTypeExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

// 2026-12-22 目的 把监听状态、在线审批窗口和终端句柄保存在同一后台对象中。
// 思路 inbox 持有应用监听器和信任配置；desktops 记录每条在线管理连接的环境；
// requests 和 manual 才持有会话的控制句柄。移除窗口登记与移除会话是两个独立操作。
pub struct Manager {
    socket: PathBuf,
    trust_file: PathBuf,
    db: PathBuf,
    inbox: Option<Inbox>,
    listener_error: String,
    retry_listener: Instant,
    desktops: Vec<(String, Environment)>,
    requests: Vec<Request>,
    manual: Option<Connection>,
}

impl Manager {
    // 2026-12-22 目的 在后台启动时沿用已配置的应用入口、程序信任和审计记录。
    // 思路 服务传入原申请套接字和数据目录，构造时调用一次 tick 尝试绑定。
    // 绑定失败由同一维护函数记录错误和重试时间，桌面连接建立后可以读到这个状态。
    pub fn new(socket: PathBuf, data: PathBuf) -> Self {
        let mut manager = Self {
            socket,
            trust_file: data.join("srpc-trust.json"),
            db: data.join("state.sqlite3"),
            inbox: None,
            listener_error: String::new(),
            retry_listener: Instant::now(),
            desktops: Vec::new(),
            requests: Vec::new(),
            manual: None,
        };
        manager.tick();
        manager
    }

    // 2026-12-22 目的 保持 HTTP 发现返回的地址与当前后台监听一致。
    // 思路 同时检查本 Manager 的 Inbox 工作线程仍在运行，以及路径仍指向 Unix 套接字。
    // 监听退出或文件消失时返回空值；工作线程退出后由 tick 清理并重新绑定。
    pub fn listening_socket(&self) -> Option<&Path> {
        let listening = self.inbox.as_ref().is_some_and(Inbox::listening)
            && self
                .socket
                .symlink_metadata()
                .is_ok_and(|meta| meta.file_type().is_socket());
        listening.then_some(&self.socket)
    }

    // 2026-12-22 目的 避免自动升级或重启提示遗漏 S-RPC 登录。
    // 思路 分别统计应用申请和手动会话中尚未进入终止阶段的条目。
    // 活动范围包括待批和登录中的会话。历史条目不计入；窗口关闭导致待批申请取消时，
    // 对应条目在工作线程发布终止状态后从计数中移除。
    pub fn active_count(&self) -> usize {
        self.requests
            .iter()
            .filter(|r| !r.status.borrow().stage.finished())
            .count()
            + usize::from(
                self.manual
                    .as_ref()
                    .is_some_and(|s| !s.status.borrow().stage.finished()),
            )
    }

    // 2026-12-22 目的 让后台知道有哪些窗口可以处理审批及启动图形终端。
    // 思路 通过校验的每条管理连接登记自己的 ID 和环境，登记顺序也决定自动批准时使用哪个窗口的环境。
    pub fn desktop_open(&mut self, id: String, environment: Environment) {
        self.desktops.push((id, environment));
    }

    // 2026-12-22 目的 在最后一个审批窗口退出时收回尚未批准的登录。
    // 思路 先移除指定连接。其他窗口仍在线时，可以继续处理所有待批条目。
    // 最后一个窗口退出后，应用端只取消 pending() 仍为真的请求；
    // 手动端检查批准信号是否已发出。最后调用 tick 处理已经进队、尚未来得及展示的申请。
    // 已发出批准信号的条目仍由 Manager 持有，登录或已交接的传输继续运行。
    pub fn desktop_close(&mut self, id: &str) {
        self.desktops.retain(|(desktop, _)| desktop != id);
        if self.desktops.is_empty() {
            for request in self.requests.iter_mut().filter(|r| r.pending()) {
                request.cancel();
            }
            if let Some(session) = &mut self.manual {
                session.cancel_if_unapproved();
            }
            self.tick();
        }
    }

    // 2026-12-22 目的 让处理新申请、修复监听器和保留最近记录独立于窗口刷新。
    // 思路 清理已退出的监听器，绑定失败后间隔两秒再尝试，同时保留可供界面显示的错误。
    // 收取 Inbox 验证并排队的所有申请。无桌面时立即取消；有桌面时用最近登记的环境尝试
    // 匹配已保存的程序路径和指纹。没有匹配的申请仍为待批，下一次快照会展示。
    // 每个申请都先存入列表，之后只裁掉超出八条的旧终止记录，所有未终止条目继续保留。
    pub fn tick(&mut self) {
        if self.inbox.as_ref().is_some_and(|inbox| !inbox.listening()) {
            self.inbox = None;
        }
        if self.inbox.is_none() && Instant::now() >= self.retry_listener {
            match Inbox::bind(
                self.socket.clone(),
                self.trust_file.clone(),
                self.db.clone(),
            ) {
                Ok(inbox) => {
                    self.inbox = Some(inbox);
                    self.listener_error.clear();
                }
                Err(err) => {
                    self.listener_error = format!("{err:#}");
                    self.retry_listener = Instant::now() + Duration::from_secs(2);
                }
            }
        }
        if let Some(inbox) = &self.inbox {
            while let Some(mut request) = inbox.next_request() {
                if let Some((_, environment)) = self.desktops.last() {
                    inbox.apply_trust(&mut request, environment);
                } else {
                    request.cancel();
                }
                self.requests.push(request);
            }
        }
        let mut finished = self
            .requests
            .iter()
            .filter(|r| r.status.borrow().stage.finished())
            .count();
        self.requests.retain(|request| {
            if finished > 8 && request.status.borrow().stage.finished() {
                finished -= 1;
                false
            } else {
                true
            }
        });
    }

    // 2026-12-22 目的 让新窗口立即取得完整的当前画面。
    // 思路 从 watch 通道复制当前阶段，从 Request 另取 pending 标记。
    // 快照包含同样的会话 ID、可信程序列表和监听错误。审批与取消的发送端仍留在后台，
    // 因此界面重新连接、替换快照或关闭都不会移动终端控制权。
    fn snapshot(&self) -> State {
        State {
            manual: self
                .manual
                .as_ref()
                .map(|s| entry(&s.identity, &s.status.borrow(), false)),
            requests: self
                .requests
                .iter()
                .map(|r| {
                    let pending = r.pending();
                    entry(&r.identity, &r.status.borrow(), pending)
                })
                .collect(),
            trusted: self
                .inbox
                .iter()
                .flat_map(|inbox| inbox.trust.paths().cloned())
                .collect(),
            error: self.listener_error.clone(),
        }
    }

    // 2026-12-22 目的 由后台统一执行原桌面管理操作，并保证点击时目标仍有效。
    // 思路 先更新监听队列、按连接 ID 取得发起窗口的登录环境，再按操作核对会话阶段。
    // 读状态、审批、信任和结束操作均在本管理器上执行。成功后重新取快照，错误由桌面显示。
    pub fn manage(&mut self, id: &str, action: Action) -> Result<State> {
        self.tick();
        let environment = self
            .desktops
            .iter()
            .find(|(desktop, _)| desktop == id)
            .map(|(_, env)| env)
            .context("S-RPC desktop disconnected")?;
        match action {
            Action::Status => {}
            // 2026-12-22 目的 让手动入口延续单条手动登录的管理方式。
            // 思路 初次打开从用户选择的路径启动。重连通过旧 ID 找到既有会话，
            // 确认原会话已结束且允许重连后，传入原程序路径及上一会话 ID，重新登录并校验程序。
            Action::Open(path) => {
                ensure!(
                    self.manual.is_none(),
                    "An S-RPC manual attempt is already listed"
                );
                self.manual = Some(Connection::start(
                    self.db.clone(),
                    path,
                    None,
                    environment.clone(),
                ));
            }
            Action::Reconnect(previous) => {
                ensure!(
                    self.manual
                        .as_ref()
                        .is_none_or(|s| s.status.borrow().stage.finished()),
                    "Another S-RPC manual login is active"
                );
                let path = self
                    .manual
                    .iter()
                    .map(|s| (&s.identity, &s.status))
                    .chain(self.requests.iter().map(|r| (&r.identity, &r.status)))
                    .find(|(identity, status)| {
                        identity.id == previous && status.borrow().stage.can_reconnect()
                    })
                    .map(|(identity, _)| identity.path.clone())
                    .context("S-RPC attempt is unavailable for reconnection")?;
                self.manual = Some(Connection::start(
                    self.db.clone(),
                    path,
                    Some(previous),
                    environment.clone(),
                ));
            }
            // 2026-12-22 目的 使两种审批分别唤醒各自的等待线程。
            // 思路 手动审批只向对应 Connection 发送已核对的授权信号。
            // 应用审批只处理仍处于待批状态的 Request，选择 Trust 时先写信任文件，
            // 然后把发起审批的窗口环境或拒绝决定交给应用工作线程。
            Action::ApproveManual(id) => {
                self.manual
                    .as_mut()
                    .filter(|s| s.identity.id == id)
                    .context("Unknown S-RPC manual login")?
                    .approve();
            }
            Action::Decide(id, decision) => {
                let request = self
                    .requests
                    .iter_mut()
                    .find(|r| r.identity.id == id && r.pending())
                    .context("S-RPC request expired")?;
                if matches!(decision, Decision::Trust) {
                    self.inbox
                        .as_mut()
                        .context("S-RPC listener unavailable")?
                        .remember(request)?;
                }
                let env = (!matches!(decision, Decision::Deny)).then(|| environment.clone());
                request.decide(env);
            }
            // 2026-12-22 目的 让撤销信任、结束传输和清除记录保持各自原有语义。
            // 思路 Forget 更新持久信任，供以后申请判断。End 向指定会话发取消信号，
            // 由其工作线程收尾并写入状态。DismissManual 只在会话已终止时移除界面记录。
            Action::Forget(path) => self
                .inbox
                .as_mut()
                .context("S-RPC listener unavailable")?
                .forget(&path)?,
            Action::End(id) => {
                if let Some(session) = self.manual.as_mut().filter(|s| s.identity.id == id) {
                    session.cancel();
                } else {
                    self.requests
                        .iter_mut()
                        .find(|r| r.identity.id == id)
                        .context("Unknown S-RPC request")?
                        .cancel();
                }
            }
            Action::DismissManual(id) => {
                ensure!(
                    self.manual
                        .as_ref()
                        .is_some_and(|s| s.identity.id == id && s.status.borrow().stage.finished()),
                    "S-RPC manual login is still active or unavailable"
                );
                self.manual = None;
            }
        }
        Ok(self.snapshot())
    }
}

// 2026-12-22 目的 让应用申请和手动登录使用同一种桌面条目。
// 思路 复制渲染所需的身份、状态和待批标记。快照可以安全序列化，原会话和控制通道继续由后台持有。
fn entry(identity: &Identity, status: &Status, pending: bool) -> Entry {
    Entry {
        identity: identity.clone(),
        status: status.clone(),
        pending,
    }
}
