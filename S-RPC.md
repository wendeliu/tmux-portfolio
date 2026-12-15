# S-RPC 本地接入指南 · Local integration guide

[协议规范](S-RPC-v1.md) · [多路接口契约](S-RPC-v1.md#api) · [S-RPC/1 draft](S-RPC-v1.md#english)

[中文](#中文) · [English](#english) · [Rust send / recv](examples/srpc/mod.rs) · [回环测试程序 / Echo client](examples/srpc_echo.rs)

## 中文

本指南说明 tmux portfolio 在 Linux 上提供的本地终端交接接口。当前实现提供独占字节流，支持一次授权内持续收发。[S-RPC/1 线协议](S-RPC-v1.md)仍为草案，本文的 Rust 模块只封装底层 I/O。

### 授权与断开

1. 在「设置 → S-RPC · 受信任程序」选择已适配的 Linux ELF 文件，点击「打开登录终端」。文件需由当前用户或 root 所有，有执行权限，无 setuid/setgid，组和其他用户不可写，最大 256 MiB。使用真实文件的绝对路径。解释器脚本和符号链接无法直接接入。
2. 在新窗口手动登录目标机，可以经过多层 SSH。登录窗口连接后，程序移除该 tmux 实例的文件系统入口。保持原始窗格，按客户端约定停在空闲提示符或启动配套服务，再按 Ctrl+b、d 分离。登录阶段不会将口令回显交给客户端。
3. 对照发布方独立提供的 SHA-256 或自己构建时记录的指纹。确认程序及其依赖可信，勾选核对项，点击「仅授权这一次」。桌面执行核对过的只读内存快照。授权随本次会话结束，文件名、进程名和协议标记均不能自动获得信任。
4. 传输期间，程序可以在登录用户的权限范围内直接读写终端。**不逐条审批、不脱密、不向 AI 发送、不进入 Portfolio 的数据库或录制。** 客户端退出、点击「断开并结束登录」或关闭管理窗口都会结束专用会话。远端系统、SSH 和应用自身的日志策略独立生效。

只有桌面操作可以发起授权。没有可供 Agent 调用的 MCP 工具、管理命令、网络监听端口或可复用令牌。个人终端和 Agent 终端无法转成交接对象。客户端不得将描述符传给不受信任的子进程，也不得转发给助手、插件或通用自动化接口。若 Agent 能在同一系统账号下任意运行本地程序或控制桌面，请用独立系统账号或沙箱隔离。应用接口隔离无法替代操作系统的权限边界。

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

```sh
cargo test --locked --bin tmux-portfolio srpc -- --include-ignored
cargo test --locked --test service trusted_transport_is_not_an_agent_capability -- --ignored
```

## English

This guide covers the local Linux handoff in tmux portfolio. One authorized native client receives exclusive access to an SSH terminal stream. The [S-RPC/1 wire protocol](S-RPC-v1.md#english) remains a draft. The Rust module implements local byte I/O only.

1. In **Settings → S-RPC · Trusted program**, select a dedicated native ELF client and open the login terminal. Choose an absolute path to a regular executable up to 256 MiB owned by you or root. Symlinks, setuid/setgid programs and files writable by group or others are rejected.
2. Log in through GNOME Terminal. The desktop removes the private tmux socket path once the terminal connects. Stay in the original pane, prepare the remote prompt or service according to your client, then press Ctrl+b followed by d.
3. Compare the displayed SHA-256 with a digest from the publisher or your own build. Check the confirmation and select **Authorize once**. The desktop runs a sealed in-memory copy of the verified bytes. Review the program’s dependencies as well. A name or protocol marker conveys no trust.
4. The program has the full authority of the SSH login. **Portfolio applies no per-message review, redaction, AI processing or recording to this stream.** Client exit, **End login**, or closing the management window ends the dedicated session. Remote systems and client software can still maintain their own logs.

Only the desktop initiates handoff. There is no MCP or admin method, listening port, reusable token or upgrade from an existing agent or personal session. Never expose the stream to agents, plugins, automation APIs or untrusted child processes. Use separate OS accounts or sandboxing for agents capable of running arbitrary local code or driving the desktop under the same user.

**Client contract.** Accept the single argument `--tmux-portfolio-srpc-v1` and retain that literal in the native image. It identifies the local launch interface. Use embedded assets or protected absolute paths because the snapshot has no installation path. Standard input receives new bytes and standard output feeds the pane. Keep logs off stdout.

**Rust API.** Call [`srpc::open(timeout)`](examples/srpc/mod.rs) once with a nonzero I/O timeout. `Sender::send` writes the full slice locally. `Receiver::recv` fills a fixed-size buffer. Use `Read::read` for incremental parsing. Keep one reader and one writer. A failed full write or exact read can leave an unknown partial transfer. End the stream on failure. Remote commit confirmation requires an application response.

**Local verification.** Use the build commands above and select the installed [echo client](examples/srpc_echo.rs). In a disposable local login window run the `stty` line above, detach, verify the digest and authorize. The client checks a handshake and compares 8 MiB in 128 round trips. The GUI shows connection status only. The two Cargo test commands above report explicit pass/fail results.
