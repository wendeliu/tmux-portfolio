# S-RPC 本地接入指南 · Local integration guide

[协议规范](S-RPC-v1.md) · [多路接口契约](S-RPC-v1.md#api) · [S-RPC/1 draft](S-RPC-v1.md#english) · [引用协议 / Attribution](S-RPC-v1.md#attribution)

[中文](#中文) · [English](#english) · [Rust send / recv](examples/srpc/mod.rs) · [回环测试程序 / Echo client](examples/srpc_echo.rs)

## 中文

本指南说明 tmux portfolio 在 Linux 上提供的本地终端交接接口。受信任程序可在一次授权内持续读写独占字节流，也可与远端程序约定使用二进制帧。多路复用及通道流控由 [S-RPC/1 草案](S-RPC-v1.md)定义。

### 从 TraceQt 申请终端

1. 启动新版 Portfolio 本机服务和桌面。在 TraceQt 选择「SSH → tmux portfolio · S-RPC」，输入本机 MCP 地址，例如 http://127.0.0.1:17300/api/mcp，点击「申请 S-RPC 终端」。
2. 在 Portfolio 弹出的审批窗口核对程序。可拒绝、仅本次允许或允许并加入信任。信任绑定实际程序路径和 SHA-256，匹配时后续直接创建专用登录终端。程序更新或移动后需重新审批。可在「设置 → S-RPC · 应用申请」移除信任或结束指定登录。
3. 在新终端内用 `srpc-ssh 用户名@主机` 登录目标机，跳板可用 `-J` 指定。按客户端约定准备远端提示符或程序，回到 TraceQt 点击「已连接」。Portfolio 自动分离登录窗口，启动审批时核验的只读快照。

<!--
2026-12-22 目的 说明移动监听器后，应用从哪里发现和请求终端。
思路 记录 HTTP 发现与后台 Unix 套接字的对应关系，保留原申请消息，
并提醒用户打开桌面以便处理新审批。
-->

**本机接口** 使用 GET /api/mcp/srpc 发现后台服务的专用 Unix 套接字，响应包含 version 1 和 socket 路径。发起新申请前需打开桌面。后台监听未就绪时 socket 可为空。HTTP 不提供审批和终端读写。申请进程通过该套接字发送一行 SRPC/1 OPEN。Portfolio 依据内核提供的对端 UID、PID 从 /proc 读取程序并生成密封快照。程序路径与摘要均不由申请方提交。

每次申请使用一个连接，消息按 ASCII 行传输，以 LF 结尾。等待审批时返回 PENDING，允许后返回 OPENING，确认登录窗口已经独占后返回 LOGIN。用户完成登录并确认后客户端发送 CONNECTED，交接完成返回 RUNNING，申请连接可关闭。拒绝或审批超时返回 DENIED，其他错误返回 FAILED 或断开。交接前关闭申请连接会取消申请。该连接始终不包含终端内容。受信任程序仍需每次由用户完成登录和交接。

<!--
2026-12-22 目的 准确说明手动接入的交接者和会话结束条件。
思路 用户仍在窗口核对指纹，后台按此授权启动同一份密封快照。
将明确结束登录和停止后台列为结束条件，窗口关系在生命周期段落另行说明。
-->

### 从 Portfolio 手动选择程序

1. 在「设置 → S-RPC · 受信任程序」选择已适配的 Linux ELF 文件，点击「打开登录终端」。文件需由当前用户或 root 所有，有执行权限，无 setuid/setgid，组和其他用户不可写，最大 256 MiB。使用真实文件的绝对路径。解释器脚本和符号链接无法直接接入。
2. 在新窗口用 `srpc-ssh 用户名@主机` 登录目标机，跳板可用 `-J` 指定。登录窗口连接后，程序移除该 tmux 实例的文件系统入口。保持原始窗格，按客户端约定停在空闲提示符或启动配套服务，再按 Ctrl+b、d 分离。登录阶段不会将口令回显交给客户端。
3. 对照发布方独立提供的 SHA-256 或自己构建时记录的指纹。确认程序及其依赖可信，勾选核对项，点击「仅授权这一次」。后台执行核对过的只读内存快照。授权随本次会话结束，文件名、进程名和协议标记均不能自动获得信任。
4. 传输期间，程序可以在登录用户的权限范围内直接读写终端。**终端字节流不逐条审批、不脱密、不向 AI 发送，也不写入 Portfolio 数据库或录制。** 客户端退出、点击「结束登录」或停止后台服务都会结束专用会话。远端系统、SSH 和应用自身的日志策略独立生效。

审批及信任管理仅在 Portfolio 桌面操作。没有可供 Agent 接管 S-RPC 的 MCP 工具、管理命令或可复用令牌。个人终端和 Agent 终端无法转成交接对象。客户端不得将描述符传给不受信任的子进程，也不得转发给助手、插件或通用自动化接口。若 Agent 能在同一系统账号下任意运行本地程序或控制桌面，请用独立系统账号或沙箱隔离。应用接口隔离无法替代操作系统的权限边界。

### 终端监视、保活和重连

<!--
2026-12-22 目的 说明窗口关闭或图形后端切换时，用户会看到什么。
思路 按审批阶段说明结果。后台继续持有已交接的终端，重开窗口读取原会话，
最后一个审批窗口离线时只取消仍等待批准的申请。
-->

- 后台服务持有 S-RPC 终端。关闭桌面或从 Wayland 回退到 X11 后，已交接的会话继续运行。重开桌面可查看原终端。最后一个审批窗口关闭时，未批准的申请会取消。
- 「终端 → S-RPC 终端」显示应用和手动接入的状态、程序身份及状态更新时间，支持结束登录。复制终端 ID，可到「记录 → 审计」查阅申请、登录、交接、断开等事件。审计保存会话 ID、程序路径、指纹、来源和时间。界面中的「已交接」表示本地程序接管了窗格，远端应用就绪由客户端握手确认。
- 登录窗格中的 `ssh` 和 `srpc-ssh` 都设置 OpenSSH 的 15 秒空闲探测和最多三次未应答探测。探测通过 SSH 控制消息发出，终端字节流不含探测数据。`srpc-ssh` 建立专用 SSH 连接并替换本地登录 Shell，SSH 退出时窗格也关闭，Portfolio 可记录断开。使用逐跳手动登录时，应在各跳发起 SSH 的主机上配置保活。[OpenSSH 客户端配置](https://man.openbsd.org/OpenBSD-current/man5/ssh_config)
- 结束或断开后，在原条目点击「重新登录并连接」。Portfolio 创建新终端和审计 ID，并关联原尝试。重新登录、准备远端程序并核对指纹后再授权。也可在 TraceQt 重新发起应用申请。旧流及在途业务请求不会自动重放，结果未知的操作应在应用中核实。

### 原生客户端接口

客户端接受单个参数 `--tmux-portfolio-srpc-v1`，并在原生映像内保留该完整 ASCII 字符串。此标记仅用于检查本地启动接口兼容性。程序从密封的内存快照执行，资源应内置或通过受保护的绝对路径加载。

标准输入（fd 0）接收交接后新增的窗格输出，标准输出（fd 1）向窗格写入数据。两个方向各由一个读者或写者持有，日志不得混入标准输出。底层不会自动加换行、编码、分帧或重试。

| [Rust 接口](examples/srpc/mod.rs) | 返回与约束 |
| --- | --- |
| `srpc::open(timeout: Duration)` | 返回 `io::Result<(Sender, Receiver)>`。每进程调用一次。非零超时作用于单次阻塞 I/O |
| `Sender::send(&mut self, data: &[u8])` | 返回 `io::Result<()>`。成功表示全部字节已写入本地流。失败时可能已写入前缀 |
| `Receiver::recv(&mut self, dst: &mut [u8])` | 返回 `io::Result<()>`。成功表示读满目标缓冲区。用户须事先知道所需长度 |
| `Read::read(&mut self, dst: &mut [u8])` | 返回 `io::Result<usize>`。适用于增量解析。非空缓冲区读到 0 表示承载已结束 |

读写可由不同线程负责。使用缓冲读取时，后续数据必须从同一个缓冲器取出。若定长读取或完整写入中途失败，调用方无法从返回值确定已传输的字节数，应停止本次传输。底层字节流没有远端提交确认。

需要跨较长静默期等待新数据的原生客户端，可在完成握手后通过 `Receiver::set_read_timeout(None)` 关闭读超时，按业务需要另设响应期限。SSH 保活独立于应用读超时。

### 二进制帧模式（SRPCB1）

交接前将终端设为 raw 且关闭回显，再启动等待握手的远端程序。握手开始后，两端只在此数据流写入协议字节。应用自行选择使用此模式或原字节流接口。

1. 客户端先发送 8 个 ASCII 字节 `SRPCB1-C`，远端验证后回复 `SRPCB1-S`。双方均不追加行尾。客户端核对响应后开始发送帧。
2. 两个方向的帧格式相同。前 4 字节是大端序无符号长度，后面紧跟相同字节数的载荷。长度允许 0 至 65536。载荷可包含任意字节。载荷 `00 0a ff` 的完整帧为 `00 00 00 03 00 0a ff`。
3. 读到完整帧后才交付载荷。帧边界的 EOF 表示传输结束。握手不符、长度超限、帧截断或 I/O 失败时结束本次传输。避免在同一流里重试部分帧。需要确认远端已处理时，由应用定义响应帧。

| Rust 接口 | 用途 |
| --- | --- |
| `srpc::open_framed(timeout)` | 本机客户端发起握手，返回一个发送器和一个接收器 |
| `srpc::framed::accept(reader, writer)` | 远端验证握手，返回同样的收发接口。远端 I/O 超时由传入的流决定 |
| `FrameSender::send_frame(&[u8])` | 写入并刷新一帧。超长载荷在写入前返回错误 |
| `FrameReceiver::recv_frame()` | 返回 `io::Result<Option<&[u8]>>`。空帧返回 `Some(&[])`，帧边界 EOF 返回 `None`。切片借用接收器的缓冲区 |
| `FrameReceiver::recv_frame_waiting(partial_timeout)` | Unix 本机客户端可跨静默期等待新帧。收到帧头字节后，对后续每次读取应用超时 |

收发器可以分别交给不同线程。远端程序也可以只使用独立的 [framed.rs](examples/srpc/framed.rs)。帧模式由两个端点实现，沿用相同的终端授权和交接流程。

### 本地回环验证

在本仓库构建 Rust 示例并记录指纹。将编译结果安装到自己控制的私有目录。

```sh
cargo build --locked --release --example srpc_echo
install -Dm700 target/release/examples/srpc_echo "$HOME/.local/libexec/portfolio-srpc-echo"
sha256sum "$HOME/.local/libexec/portfolio-srpc-echo"
```

在设置中选择该程序。仅在新建的本机测试终端运行以下命令，分离后核对并授权。测试会独占并关闭该终端。

```sh
stty raw -echo && read x && echo SRPC-READY && exec /bin/cat
```

客户端先核对握手，再循环 128 次，每次发送 64 KiB 并比较返回的每个字节。GUI 只展示连接状态。要查看明确的通过或失败结果，可运行下方自动测试。

验证帧模式时，构建 `srpc_framed_echo`，在 Portfolio 选择该程序。在专用登录终端启动它的远端模式，再分离并授权。以下命令用于本机回环，将路径换成对端实际安装路径。

```sh
cargo build --locked --release --example srpc_framed_echo
install -Dm700 target/release/examples/srpc_framed_echo "$HOME/.local/libexec/portfolio-srpc-framed-echo"
sha256sum "$HOME/.local/libexec/portfolio-srpc-framed-echo"
```

```sh
stty raw -echo && exec "$HOME/.local/libexec/portfolio-srpc-framed-echo" --listen
```

测试涵盖连续帧、空帧以及每轮 64 KiB 的二进制数据。

```sh
cargo test --locked --example srpc_framed_echo
cargo test --locked --bin tmux-portfolio srpc -- --include-ignored
cargo test --locked --test service trusted_transport_is_not_an_agent_capability -- --ignored
```

## English

This guide covers the local Linux handoff in tmux portfolio. One authorized native client receives exclusive access to an SSH terminal stream and can use raw I/O or agree on binary framing with its peer. The [S-RPC/1 draft](S-RPC-v1.md#english) describes multiplexing and per-channel flow control.

<!--
2026-12-22 Purpose Explain where applications find the handoff endpoint and who verifies them.
Approach Describe discovery of the background service's Unix socket, the same kernel
peer check for applications, and the need for an open desktop to handle a new request.
-->

**Request from TraceQt.** Enter the local MCP URL in the S-RPC SSH dialog and request a terminal. Portfolio offers Deny, Allow once, or Allow and trust. Trust matches the verified executable path and SHA-256 and can be removed in Settings. Log in with `srpc-ssh user@host` and prepare the remote peer. Click Connected in TraceQt to detach and hand over the dedicated terminal. GET /api/mcp/srpc discovers a private Unix control socket. The background service verifies the requesting process through kernel peer credentials. Open the desktop before making a new request. Neither HTTP nor the control socket carries terminal bytes.

<!--
2026-12-22 Purpose Explain which process runs and ends a manual session.
Approach Keep fingerprint verification in the desktop, describe the background service's
handoff of the sealed snapshot, and list the session end conditions.
-->

**Manual fallback**

1. In **Settings → S-RPC · Trusted program**, select a dedicated native ELF client and open the login terminal. Choose an absolute path to a regular executable up to 256 MiB owned by you or root. Symlinks, setuid/setgid programs and files writable by group or others are rejected.
2. Log in through GNOME Terminal with `srpc-ssh user@host`. The background service removes the private tmux socket path once the terminal connects. Stay in the original pane, prepare the remote prompt or service according to your client, then press Ctrl+b followed by d.
3. Compare the displayed SHA-256 with a digest from the publisher or your own build. Check the confirmation and select **Authorize once**. The background service runs a sealed in-memory copy of the verified bytes. Review the program’s dependencies as well. A name or protocol marker conveys no trust.
4. The program has the full authority of the SSH login. **Portfolio applies no per-message review, redaction, AI processing or recording to this stream.** Client exit, **End login**, or stopping the background service ends the dedicated session. Remote systems and client software can still maintain their own logs.

The desktop owns approval and trust. No MCP tool or admin method can take over the stream. Existing agent and personal sessions cannot be upgraded. Never expose the stream to agents, plugins, automation APIs or untrusted child processes. Use separate OS accounts or sandboxing for agents capable of running arbitrary local code or driving the desktop under the same user.

### Terminal monitoring, keepalive and reconnection

<!--
2026-12-22 Purpose Explain the difference between closing the desktop and ending a session.
Approach Describe the retained session after handoff, how the reopened desktop finds it,
and what happens to pending approvals when the last desktop disconnects.
-->

- The background service owns S-RPC terminals. Handed-off sessions survive closing the desktop and Wayland fallback to X11. Reopening the desktop shows the same terminals. Pending approvals are cancelled when the last desktop closes.
- **Terminals → S-RPC terminals** shows application and manual login states, program identity, and the time of the last state change. You can also end a login there. Copy the terminal ID to find its lifecycle events under **Records → Audit**. Audit entries contain the session ID, executable path, digest, source, and timestamp. The handoff state confirms local ownership of the pane. The client handshake confirms remote application readiness.
- Both `ssh` and `srpc-ssh` in the login pane configure OpenSSH to probe after 15 seconds of silence and allow at most three unanswered probes. SSH sends the probes outside the terminal byte stream. `srpc-ssh` opens a dedicated SSH connection and replaces the login shell so the pane closes when SSH exits. Use `-J` for a jump host, or configure keepalive at each SSH client when logging in through nested shells. [OpenSSH client configuration](https://man.openbsd.org/OpenBSD-current/man5/ssh_config)
- Select **Reconnect with a new login** on a closed terminal. The new attempt gets its own audit ID linked to the previous one. Log in, prepare the remote peer, then verify the digest and authorize the handoff. TraceQt can also request a new terminal. Reconnection starts with a fresh stream and leaves operations with unknown outcomes for the application to resolve.

**Client contract.** Accept the single argument `--tmux-portfolio-srpc-v1` and retain that literal in the native image. It identifies the local launch interface. Use embedded assets or protected absolute paths because the snapshot has no installation path. Standard input receives new bytes and standard output feeds the pane. Keep logs off stdout.

**Rust API.** Call [`srpc::open(timeout)`](examples/srpc/mod.rs) once with a nonzero I/O timeout. `Sender::send` writes the full slice locally. `Receiver::recv` fills a fixed-size buffer. Use `Read::read` for incremental parsing. Keep one reader and one writer. After the handshake, use `Receiver::set_read_timeout(None)` if the application needs to wait for new data across idle periods. Keep application response deadlines separate from SSH keepalive. A failed full write or exact read can leave an unknown partial transfer. End the stream on failure. Remote commit confirmation requires an application response.

### Binary frame mode (SRPCB1)

Put the dedicated terminal in raw mode with echo disabled and start the remote peer before handing the terminal to the client. Call `srpc::open_framed(timeout)` on the client and `srpc::framed::accept(reader, writer)` on the remote peer. The client sends the eight ASCII bytes `SRPCB1-C`, and the peer validates them and replies with `SRPCB1-S`. Both markers have no line ending.

Each direction uses a four-byte unsigned big-endian length followed by 0 to 65536 payload bytes. `FrameSender::send_frame` writes and flushes one frame. `FrameReceiver::recv_frame` borrows the next complete payload from a reusable buffer. `Some(&[])` represents an empty frame and `None` represents EOF at a frame boundary. End the transfer on a handshake mismatch, oversized wire length, a truncated frame, or an I/O failure. Use an application response to confirm remote processing. The encoder and decoder are implemented in [framed.rs](examples/srpc/framed.rs).

Local Unix clients can use `FrameReceiver::recv_frame_waiting(partial_timeout)` to wait at an idle frame boundary and apply a timeout to each remaining read once the frame has started.

**Local verification.** The build and terminal commands above cover both [raw echo](examples/srpc_echo.rs) and [framed echo](examples/srpc_framed_echo.rs). For the framed example, start the installed peer with `--listen` in the disposable raw terminal before detaching and authorizing the client. The framed test compares empty, short, and 64 KiB frames across 128 iterations. The Cargo test commands report pass/fail results.
