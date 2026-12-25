# tmux portfolio

**A terminal workspace for humans and AI agents.**

Manage personal and agent tmux sessions from one native Linux desktop app. Use Terminal Copilot for interactive command suggestions and questions, or connect an MCP-compatible client such as Claude Code or Codex and review its terminal requests.

**[Download the latest release](https://github.com/wendeliu/tmux-portfolio/releases/latest)** · [English guide](GUIDE.en.md) · [中文图文教程](GUIDE.zh-CN.md) · [中文介绍](#中文) · [MCP guide](MCP.md) · [MIT License](LICENSE)

- **One workspace:** create, attach to, watch and manage personal or agent sessions.
- **Terminal Copilot:** use `//` for editable command suggestions and `??` for questions while staying in your terminal. Configure a model first.
- **Human in control:** review session and command requests by default, configure output redaction, take over or revoke access, and inspect audit history.

![tmux portfolio approval screen showing an example request](preview/exec-en.png)

*Existing project screenshot: an example request waiting for human approval.*

**Get started on Linux:** the release targets x86_64 with glibc 2.39+, Bash, tmux 3.4+, and a UTF-8 locale (for example, Ubuntu 24.04). Install the release's Debian package or [build from source](#quick-start). For model-assisted features, configure a model endpoint in Settings.

The MCP service is local by default. This app is **not an operating-system security sandbox**: commands run with your account's permissions, redaction may miss secrets, and review policies depend on how you configure them. See [the detailed controls](#control-what-ai-agents-can-see-and-run) before enabling agent access.

## English

**Manage your tmux terminals in one desktop window and control how AI agents use them.**

### Terminal Copilot

**Skip the flag lookup and the extra agent window.** In local Bash or over SSH, start with `//` to describe a task or `??` to ask a question right where you’re working.

**`//` Turn one sentence into a pipeline**

You log in to a server over SSH and find the disk nearly full. You know what you need, but the exact `find` and `sort` flags escape you. Type this at the prompt.

```text
//Show the 10 largest files under this directory, largest first, with sizes and paths
```

Press Enter once. Copilot replaces your request with an editable command. On Linux, you might see this suggestion.

```bash
find . -type f -printf '%s\t%p\n' | sort -nr | head -n 10 | numfmt --to=iec
```

Want the top 20 instead? Change `10` to `20`. **The command runs only when you press Enter again.**

**`??` Keep working on the left and chat on the right**

| Type in the terminal | Example sidebar reply |
| --- | --- |
| `??I deleted a huge log file. Why does df still show the same free space?` | A process may still have the file open. The space becomes available when the last process closes it. |
| `??How do I find that process?` | Run `lsof +L1` to list deleted files that are still open. Check the `COMMAND` and `PID` columns. |

Keep typing while you wait. Neither questions nor replies move focus. In v0.5.15, enter `??` alone to switch between the terminal and chat, or `??/close` to close the sidebar.

**Leave the error on screen.** Enable **Advanced Copilot** and ask `??What should I check first for the error above?` Each question or command request includes up to 40 lines and 8 KiB of visible text from the main pane, redacted locally before sending. This option is off by default. Redaction can miss sensitive data. Chat follow-ups include up to six recent turns.

**Get started** under **Settings → AI review API → Configure API**. Configure a model, enable **Terminal Copilot**, save and **create a new terminal**. Both prefixes must start at the first character of the input. Over SSH, look for the local `Copilot>` prompt before pressing Enter to avoid sending your question to the remote shell.

[Copilot setup and examples](GUIDE.en.md#terminal-copilot) · [Copilot over SSH](GUIDE.en.md#copilot-over-ssh) · [Redaction walkthrough](GUIDE.en.md#redaction)

Follow the [illustrated guide](GUIDE.en.md) to start your first session, [review a command](GUIDE.en.md#walkthrough) and [test redaction](GUIDE.en.md#redaction).

### Manage terminals from one GUI

The **Terminals** view (我的终端) brings personal and agent sessions together. See each terminal’s workspace, owner, activity, and connected clients at a glance. Create, attach to, watch, or end a session from the GUI. Your usual system terminal handles the interactive work.

![The terminal list shows workspaces, session ownership, and connection controls](preview/light.png)

For example, keep a development server running in one terminal while an agent runs tests in another. Select **Watch** (只读旁观) to follow the test output. If the test runner pauses at a menu, select **Connect** (连接) to take over. Make your selection, then press `Ctrl+b` followed by `d` to detach. The agent can continue in the same session.

### Control what AI agents can see and run

tmux portfolio provides a local Model Context Protocol (MCP) service between agents and tmux. **Output redaction helps keep private data out of agent responses. Reviewing commands before execution helps block malicious or unintended actions.**

| Control | How it works |
| --- | --- |
| Session access | You or your configured AI reviewer can approve each new terminal after reviewing its purpose and workspace. Each terminal runs in a dedicated tmux instance. An agent can access only its assigned sessions through MCP. |
| Privacy | Define keywords or regular expressions under **Policies → Redaction** (策略管理 → 脱密). Preview the result with sample text. For example, replace an internal hostname with `«DB_HOST»` in output sent to the agent. |
| Command review | By default, you review each command before it runs. Inspect the command, its purpose, and the reasons for its risk rating. Set workspace-specific block rules and simulate a decision before running a command. |
| File access | File tools operate within the approved workspace. Raw downloads preserve sensitive content and require separate approval. Large transfers support resumable chunks and SHA-256 verification. |
| Takeover and revocation | A writable connection pauses agent input and cancels pending requests. **Revoke** (收回授权) stops further access while keeping jobs alive. **End session** (结束会话) terminates the session and its jobs. |
| Audit history | Search approvals, commands and recorded terminal output by session. Export records as JSON or CSV. |

For recurring tasks, configure allowlists and command templates. To let a model approve or reject all pending requests, including critical actions, open **Settings → AI review API → Configure API** and select **Local** or **External HTTPS**. Requests that the policy blocks are denied before review. [Test the endpoint and set instructions for each agent](GUIDE.en.md#ai-review).

In **Agents**, click **Trust** to automatically approve new commands sent through that connection to its authorized terminals. Trusted commands bypass manual review, AI review, and ordinary blocklist rules. Hard blocklist rules still apply. Click **Revoke trust** to resume the configured review policy. Trust applies to the current MCP connection.

Bash runs with your operating system account’s permissions. When reviewing a command, check which paths and external services it accesses, especially when it reads files or sends data elsewhere.

### S-RPC and SSH terminal reuse

**S-RPC (SSH Remote Procedure Call)** lets a trusted local program exchange data over an SSH session you establish manually. The Linux desktop can hand a dedicated tmux pane to one program for exclusive use. Rust clients can use `send` and `recv` for raw byte I/O or enable binary framing with a remote peer through `open_framed`. Each frame can carry up to 64 KiB.

In TraceQt, enter the local MCP URL and request an S-RPC terminal. Select Allow once or Allow and trust in Portfolio. After manual SSH login, click Connected in TraceQt to hand over the terminal. Trust is scoped to the program path and digest and can be revoked in Settings.

The manual workflow remains available.

1. In **Settings → S-RPC · Trusted program**, select the client and open the login terminal.
2. Log in to the target host, then press `Ctrl+b` followed by `d` to detach. Verify the client's SHA-256 digest and select **Authorize once**.
3. To end the dedicated session, select **End login**, exit the client or close the management window.

**Access scope.** The program has direct access to the terminal. tmux portfolio applies no per-message review, redaction or recording to this stream. MCP agents cannot request this channel and remain subject to their existing review and redaction policies.

**S-RPC/1 multiplexing is still a draft.** The draft defines how multiple channels can share one login. Closing one channel leaves the others running. Each direction of each channel has its own receive window and cumulative acknowledgements, so a stalled channel leaves room for other traffic and heartbeats. A lost connection requires fresh authorization. Unconfirmed operations are never replayed automatically.

[Local integration and echo test](S-RPC.md#english) · [Protocol abstract](S-RPC-v1.md#english) · [API contract](S-RPC-v1.md#api) · [Wire test vector](S-RPC-v1.md#example)

### Quick start

tmux portfolio is a native Rust desktop app and CLI for a single Linux user. Prebuilt packages target x86_64 with glibc 2.39 or newer. The example below uses Ubuntu 24.04, tmux 3.4, and Bash.

Install stable Rust and Cargo first. If you already have the source, run the last command from the project root.

```bash
sudo apt install build-essential git tmux gnome-terminal zenity fonts-noto-cjk
git clone https://github.com/wendeliu/tmux-portfolio.git
cd tmux-portfolio
cargo run --locked
```

The desktop app starts the local service automatically. To switch from Chinese to English, click the gear (设置) at the bottom left and select **English** next to **语言 / Language**. Choose a workspace and select **New & connect** (新建并连接) to open a personal terminal. Closing the management window leaves tmux jobs running.

For v0.5.15, download the Debian package and its checksum from the [release page](https://github.com/wendeliu/tmux-portfolio/releases/tag/0.5.15). Verify the checksum before installing the package, then run `tmux-portfolio`. The GitHub source archives require a build. A portable binary archive can be generated locally using the packaging tool below; it is not a published v0.5.15 release asset.

### Settings and upgrades

The service saves language, theme, port, approval policies, redaction rules and AI review settings in **`tmux-portfolio.json` beside the executable**. The bottom of Settings shows the active path. Development builds use `target/debug/tmux-portfolio.json` by default. For a read-only installation directory, the service uses the user data directory, normally `~/.local/share/tmuxserver/`.

At launch, the desktop checks the service version and protocol capabilities. It upgrades an idle older service automatically and offers a safe restart for active sessions. **Settings → Background service → Restart background service** also works when versions match. Running tmux tasks and the MCP URL survive the restart. Agents must reconnect. See [Service upgrades and restarts](GUIDE.en.md#service-upgrades-and-restarts).

When migrating from an unrecognized early tmuxserver release, run the old `tmuxserver stop` command before opening the new version. The first launch imports existing policy, language and theme settings when creating the JSON file. Install the new `tmux-portfolio` Skill in Settings if you use agents. Stop the service before editing the file and restart it afterwards. Keep the file private because it contains redaction keywords.

### Connect Claude Code, Codex, or another MCP client

1. Open [Settings](preview/settings-en.png) (设置) at the bottom left. Under **Agent connection** (Agent 连接), select **Install Skill** (安装 Skill) and choose Claude Code, Codex, or a custom directory.
2. Select **Copy MCP URL** (复制 MCP 地址) and add a stateful Streamable HTTP server in your client. The default URL is `http://127.0.0.1:17300/api/mcp`. By default, you approve access locally, without a login or API key.
3. Select **Copy prompt** (复制提示词) and paste it into an agent session that has loaded the skill. Each `shell.open` request requires a `purpose` and the absolute project path in `workspace`.
4. Open **Approvals** (待审批), check the purpose and requested workspace, then approve. The agent will report the session ID, alias, and workspace.

![Review the requested workspace, purpose and deadline before creating a Bash session](preview/open-en.png)

Approved commands go directly to tmux. Agents use `shell.capture` for the current screen or `shell.recv` for new lines and interpret the results themselves.

Agents can call `relay.help` before requesting a terminal. Pass `{}` for all 24 tools, `{"tool":"shell.exec"}` for an execution example, or `{"error":"SESSION_EXCLUSIVE"}` for guidance during a human takeover.

### Language, appearance and guides

Select **简体中文** or **English** under **Settings → Appearance**. The interface and **Copy prompt** text switch immediately. Click a thumbnail to switch to **Dark**, **Light**, **Retro XP** or **macOS**. The app remembers both preferences across restarts. [Settings screenshot](preview/settings-en.png)

[Illustrated English guide](GUIDE.en.md) · [中文图文教程](GUIDE.zh-CN.md) · [MCP guide in Chinese](MCP.md) · [Bundled skill](skills/tmux-portfolio/SKILL.md)

## Terminal Copilot · v0.5.15

**复杂命令不用背，遇到报错也不用另开一个 Agent。** 在本地 Bash 或 SSH 里，`//` 帮你写命令，`??` 让你边操作边提问。[English examples](#terminal-copilot)

**`//` 一句话，串起四个命令**

SSH 连上服务器，磁盘已经用了 98%。想找出哪些文件最占空间，却记不清 `find` 和 `sort` 的参数？直接在终端里输入一句话。

```text
//找出当前目录和子目录里最大的 10 个文件，按从大到小列出大小和路径
```

按一次回车，Copilot 会把建议直接填回输入行。下面是一条 Linux 命令示例。

```bash
find . -type f -printf '%s\t%p\n' | sort -nr | head -n 10 | numfmt --to=iec
```

临时想看前 20 个？把 `10` 改成 `20`，**再按一次回车才执行**。

**`??` 左边继续操作，右边随时追问**

| 在主终端输入 | 右侧对话示例 |
| --- | --- |
| `??我删了一个很大的日志文件，为什么 df 里的可用空间没变？` | 可能还有进程打开着这个文件。等最后一个进程关闭它，空间才会释放。 |
| `??怎么查是哪个进程？` | 可以用 `lsof +L1` 列出仍被打开的已删除文件，查看 `COMMAND` 和 `PID` 两列。 |

提问和收到回答时，光标都留在原处。你可以一边等回复，一边在主终端继续排查。单独输入 `??` 才会在主终端和边栏间切换。用 `??/close` 关闭边栏。

**连报错也不用复制。** 开启 **Advanced Copilot** 后，直接问 `??上面这条报错该怎么排查？`。每次提问或生成命令时，本机会先将主窗格的可见文本脱密，再随请求发送给模型，最多 40 行、8 KiB。此功能默认关闭，脱密规则可能遗漏敏感信息。边栏追问会附带最近 6 轮问答。

**开始使用**　在「设置 → AI 审核 API → 配置 API」配置模型，勾选 **Terminal Copilot** 并保存，然后**新建并连接终端**。`//` 和 `??` 必须从整条输入的第一个字符开始。SSH 登录后，先确认出现本机的 `Copilot>` 再按回车，避免将问题发给远端 Shell。

[Copilot 配置与示例](GUIDE.zh-CN.md#terminal-copilot) · [SSH 使用说明](GUIDE.zh-CN.md#ssh-登录后使用-copilot) · [脱密演练](GUIDE.zh-CN.md#脱密演练)

> **终端内核致谢 · Terminal core credits**
>
> 感谢 Bruno Meilick 和 [tmux-mcp-rs](https://github.com/bnomei/tmux-mcp) 的贡献者。tmux portfolio 的终端内核基于该项目的 Rust 库，用它托管会话并与 tmux 交互。
>
> Thanks to Bruno Meilick and the [tmux-mcp-rs](https://github.com/bnomei/tmux-mcp) contributors. Their Rust library powers session management and tmux integration in tmux portfolio.

[中文](#中文) · [English](#english) · **[中文图文教程](GUIDE.zh-CN.md)** · **[Illustrated English guide](GUIDE.en.md)** · [S-RPC/1](S-RPC-v1.md) · [Related projects](#related-projects) · [Attribution](#attribution) · [MIT License](LICENSE)

## 中文

**在一个图形界面里集中管理 tmux 终端，让 AI 在你的授权下安全使用它们。**

首次使用可跟着[图文教程](GUIDE.zh-CN.md)创建第一个终端，练习[批准一次命令](GUIDE.zh-CN.md#演练)和[验证脱密效果](GUIDE.zh-CN.md#脱密演练)。

### 在一个窗口里管理终端

打开「我的终端」，就能看到个人终端和 Agent 终端各自的工作区、归属和连接人数。你可以从这里新建、连接、只读旁观或结束会话。日常开发可以直接使用 GUI，命令输入和交互仍在熟悉的系统终端里完成。

![我的终端集中显示会话、工作区和连接操作](preview/light-zh.png)

例如，你可以在一个终端运行开发服务器，在另一个终端让 Agent 跑测试。点击「只读旁观」查看测试进度。遇到交互菜单时，点击「连接」接管输入。完成选择后按 `Ctrl+b`，再按 `d` 分离，Agent 就能在原会话中继续工作。

### 控制 AI 能看到什么、能执行什么

tmux portfolio 在 Agent 和 tmux 之间提供本机 MCP 服务。**输出脱密降低隐私泄露风险，执行前审查帮助拦截恶意命令和误操作。**

| 环节 | 你可以怎样控制 |
| --- | --- |
| 终端授权 | 每次新建时，Agent 提交用途和工作区绝对路径，由你或已启用的 AI 审核。每个终端由独立的 tmux 实例托管，Agent 只能通过 MCP 访问授权给它的会话。 |
| 隐私保护 | 在「策略管理 → 脱密」配置关键词或正则表达式，粘贴样本预览效果。例如，把内部主机名替换成 `«数据库主机»`，让 Agent 在输出里看到标签。 |
| 命令审查 | 默认逐条人工审批。你可以查看命令原文、用途和风险原因，按工作区设置拒绝规则，并用策略模拟器检查命令会被放行、送审还是拦截。 |
| 文件访问 | 文件工具限于获批工作区。原始文件下载会保留文件中的敏感内容，须单独批准。大文件传输支持分片续传和 SHA-256 校验。 |
| 接管与撤权 | 可写连接会暂停 Agent 写入并取消待批请求。点击「收回授权」可停止后续访问，保留会话和运行中的任务。需要终止任务时选择「结束会话」。 |
| 事后审计 | 按会话查阅审批记录、命令和录制的终端输出，导出 JSON 或 CSV。 |

对常用命令，你可以设置白名单和命令模板，也可以在「设置 → AI 审核 API → 配置 API」选择「本机」或「外部 HTTPS」，让模型批准或拒绝所有待批请求，包括严重风险操作。命中拒绝规则的请求直接拦截，再进入审批的请求才会交给模型。[先测试接口，再按 Agent 设置审核要求](GUIDE.zh-CN.md#ai-模型审核)。

在「Agent 接入」点击「信任」，该连接在已授权终端提交的新命令会跳过人工审核、AI 审核和普通黑名单。硬黑名单仍会拦截。点击「取消信任」即可恢复按当前策略审批。重新建立 MCP 连接时需要重新信任。

Bash 使用当前系统账号的权限。审批时请检查命令实际访问的路径和外部服务，尤其是会读取文件或向外发送数据的命令。

### S-RPC 协议与 SSH 终端复用

**S-RPC（SSH Remote Procedure Call）** 让受信任的本机程序通过一次人工建立的 SSH 登录持续收发数据。Linux 桌面版支持将独立的 tmux 窗格交给一个程序独占使用。Rust 客户端可通过 `send` 和 `recv` 读写字节流，也可以用 `open_framed` 与远端程序启用二进制帧模式。每帧最多传输 64 KiB。

在 TraceQt 填入本机 MCP 地址，点击「申请 S-RPC 终端」。在 Portfolio 选择「仅本次允许」或「允许并加入信任」。手动 SSH 登录后回到 TraceQt 点击「已连接」，Portfolio 自动分离终端并交接。信任仅对路径和指纹一致的程序生效，可在设置中移除。

也可以沿用手动方式。

1. 在「设置 → S-RPC · 受信任程序」选择客户端，打开登录终端。
2. 手动登录目标主机，按 `Ctrl+b` 再按 `d` 分离。核对客户端的 SHA-256 后，点击「仅授权这一次」。
3. 客户端退出、关闭管理窗口或点击「断开并结束登录」都会结束这次专用会话。

**授权范围**　程序可直接读写该终端。tmux portfolio 不对这条数据流逐条审批、脱密或录制。MCP Agent 无法申请这条通道，原有审批和脱密策略继续生效。

**S-RPC/1 多路协议仍处于草案阶段。** 草案定义了如何在同一次登录上并发使用多个通道。关闭单个通道后，其余通道继续工作。每个方向独立计量接收窗口和累计确认值，慢通道耗尽额度时，其他通道和心跳仍可传输。底层连接断开后需重新授权，未确认的操作不会自动重放。

[本地接入与回环测试](S-RPC.md) · [协议规范](S-RPC-v1.md) · [接口契约](S-RPC-v1.md#api) · [互操作测试向量](S-RPC-v1.md#example)

### 快速开始

tmux portfolio 是面向 Linux 单机用户的 Rust 原生程序。预编译包面向 x86_64，要求 glibc 2.39 或更新版本。以下示例使用 Ubuntu 24.04、tmux 3.4 和 Bash。

先准备当前稳定版 Rust 和 Cargo。已有源码时，可直接在项目根目录执行最后一行。

```bash
sudo apt install build-essential git tmux gnome-terminal zenity fonts-noto-cjk
git clone https://github.com/wendeliu/tmux-portfolio.git
cd tmux-portfolio
cargo run --locked
```

管理窗口会自动启动本机服务。选择工作区，点击「新建并连接」即可打开个人终端。关闭管理窗口后，tmux 中的任务继续运行。

v0.5.15 可从[发行页](https://github.com/wendeliu/tmux-portfolio/releases/tag/0.5.15)下载 Debian 包及其校验文件，校验后安装并运行 `tmux-portfolio`。GitHub 提供的源码压缩包需要编译。便携二进制包可通过下文打包工具在本地生成，但不是 v0.5.15 已发布的附件。

### 配置与升级

服务把语言、主题、端口、审批策略、脱密规则和 AI 审核设置保存在**可执行文件旁的 `tmux-portfolio.json`**。在「设置」底部可以查看实际路径。开发版默认使用 `target/debug/tmux-portfolio.json`。如果安装目录不可写，程序会使用用户数据目录，默认是 `~/.local/share/tmuxserver/`。

桌面程序启动时会核对后台版本和协议能力。空闲时自动升级旧服务，有活动会话时可选择「平滑重启」。同版本也可以在 **设置 → 后台服务 → 重启后台服务** 手动重启。tmux 任务继续运行，MCP 地址保持不变，Agent 需要重新接入。详见[后台服务升级与重启](GUIDE.zh-CN.md#后台服务升级与重启)。

从无法识别的早期 tmuxserver 迁移时，先用旧版的 `tmuxserver stop` 停止服务，再启动新版。第一次创建 JSON 时会导入旧版策略、语言和主题。使用 Agent 时，请在设置中安装新版 `tmux-portfolio` Skill。手动修改 JSON 前先停止服务，修改后重新启动。配置包含脱密关键词，请妥善保管。

### 连接 Claude Code、Codex 或其他 MCP 客户端

1. 打开左下角的[设置](preview/settings.png)，在「Agent 连接」中点击「安装 Skill」，选择 Claude Code、Codex 或自定义目录。
2. 点击「复制 MCP 地址」，在客户端添加有状态的 Streamable HTTP 服务。默认地址为 `http://127.0.0.1:17300/api/mcp`。默认由本机用户审批，无需登录或 API Key。
3. 在加载了 Skill 的 Agent 会话中粘贴「复制提示词」生成的内容。Agent 调用 `shell.open` 时必须提供用途 `purpose` 和项目绝对路径 `workspace`。
4. 在「待审批」里核对用途和申请的工作区路径，再批准。Agent 随后会报告会话编号、别名和工作区。

![默认由人工确认创建会话，审批页展示工作区、用途、请求编号和剩余时间](preview/open-zh.png)

命令获批后直接发送到 tmux。Agent 用 `shell.capture` 查看屏幕，或用 `shell.recv` 读取新增整行，自行判断结果。

Agent 可以在申请终端前调用 `relay.help`。传 `{}` 查看全部 24 个工具，传 `{"tool":"shell.exec"}` 查看命令示例，传 `{"error":"SESSION_EXCLUSIVE"}` 查询人工接管时的处理方法。

### 界面语言、外观与文档

打开左下角的「设置」，在「外观」中选择「简体中文」或「English」。界面和「复制提示词」会立即切换语言。点击主题缩略图可切换深色、浅色、复古 XP 或 macOS。程序会分别记住语言和主题。 [设置截图](preview/settings.png)

[完整使用指南](GUIDE.zh-CN.md) · [Agent MCP 指南](MCP.md) · [内置 Skill](skills/tmux-portfolio/SKILL.md) · [命令行与构建](#cli-and-build)

## CLI and build

在无桌面环境中，先运行 `tmux-portfolio serve`，再打开另一个终端管理会话。以下示例假设 `tmux-portfolio` 已在 PATH 中。

For headless use, start `tmux-portfolio serve` in one terminal and manage sessions from another. These examples assume `tmux-portfolio` is on your PATH.

| 操作 · Action | 命令 · Command |
| --- | --- |
| 新建个人终端 · Create a personal terminal | `tmux-portfolio create . --alias dev` |
| 查看会话和申请编号 · Find session and request IDs | `tmux-portfolio status` |
| 旁观 · Watch | `tmux-portfolio connect <sessionId> --readonly` |
| 接管 · Take over | `tmux-portfolio connect <sessionId>` |
| 审批 · Review a request | `tmux-portfolio review <requestId> --workspace /absolute/project` |
| 收回授权 · Revoke access | `tmux-portfolio revoke <sessionId>` |
| 导出命令记录 · Export command history | `tmux-portfolio query commands --out commands.csv` |

从源码构建并运行测试。Build from source and run the tests.

```bash
./build-release.sh
cargo test --locked
cargo test --locked --test service -- --ignored
cargo test --locked --test desktop -- --ignored
```

默认生成 `target/release/tmux-portfolio`。使用本地依赖缓存离线编译时，运行 `./build-release.sh --offline`。

The default output is `target/release/tmux-portfolio`. Run `./build-release.sh --offline` to build from the local dependency cache.

<!--
2026-12-22 目的 将单独生成 Debian 包的用法加入构建指南。
思路 说明新参数读取已纳入项目的 Cargo 缓存，并给出单包与独立校验文件的输出位置。
-->

在 Linux x86-64 上，先把经授权的锁定依赖准备到项目内的 `target/release-cargo`，或用 `CARGO_HOME` 指定另一处项目内缓存。运行下列命令单独生成 Debian 包。需要带 `x86_64-unknown-linux-gnu` 目标的 Rust 工具链和 `dpkg-deb`。包和对应的 `.deb.sha256` 文件写入 `release/`。运行包内服务需要 glibc 2.39 或更高版本、Bash、tmux 3.4 或更高版本，以及 UTF-8 区域设置。

On Linux x86-64, prepare the approved locked dependencies in the project's `target/release-cargo` or set `CARGO_HOME` to another cache under the project root. Use the command below to build the Debian package. It requires the Rust `x86_64-unknown-linux-gnu` target and `dpkg-deb`. The package and its `.deb.sha256` file are written to `release/`. Running the packaged service requires glibc 2.39 or newer, Bash, tmux 3.4 or newer, and a UTF-8 locale.

```bash
./build-release.sh --deb
```

桌面测试使用 Xvfb、xwininfo、dbus-run-session 和 GNOME Terminal。打包工具使用本机 Cargo 缓存、tar 和 dpkg-deb，在 `release/` 生成便携包、Debian 包和校验和。

Desktop tests use Xvfb, xwininfo, dbus-run-session, and GNOME Terminal. The packaging tool uses the local Cargo cache, tar, and dpkg-deb to produce a portable archive, a Debian package, and checksums in `release/`.

```bash
cargo run --locked --example package
(cd release && sha256sum -c SHA256SUMS)
```

## Related projects

| 项目 · Project | 与 tmux portfolio 的关系 | How it relates to tmux portfolio |
| --- | --- | --- |
| [TraceQt](https://github.com/wendeliu/TraceQT) | 图形化调试器，可通过 tmux portfolio 的 MCP 接口复用手动登录的 SSH 会话，在远端浏览源码、构建和调试程序。 | A graphical debugger that uses tmux portfolio’s MCP interface to browse source files, build and debug programs over a manually established SSH session. |
| [tmux](https://github.com/tmux/tmux) | 托管终端会话，支持分离和重新连接 | Keeps terminal sessions running across detach and reattach. |
| [tmux-mcp-rs](https://github.com/bnomei/tmux-mcp) | 提供管理会话和操作 tmux 的 Rust 库 | Provides the Rust library for managing sessions and interacting with tmux. |
| [MCP Rust SDK (rmcp)](https://github.com/modelcontextprotocol/rust-sdk) | 通过 Streamable HTTP 向 Agent 提供 MCP 工具 | Serves MCP tools to agents over Streamable HTTP. |
| [egui / eframe](https://github.com/emilk/egui) | 构建原生桌面管理界面 | Powers the native desktop interface. |

## Attribution

**项目作者 · Author**　wendeL

### 引用本项目 · Citing tmux portfolio

如果你在研究中使用了 tmux portfolio，请在论文或技术报告中使用以下 BibTeX 条目引用本项目。

If you use tmux portfolio in your research, please cite it in your paper or technical report using the following BibTeX entry.

```bibtex
@misc{tmux-portfolio,
  author = {wendeL},
  title  = {{tmux portfolio}: Local tmux session manager and {MCP} server},
  year   = {2026},
  note   = {https://github.com/wendeliu/tmux-portfolio}
}
```

### 第三方致谢 · Third-party credits

本项目基于 Bruno Meilick 和贡献者开发的 **tmux-mcp-rs 0.6.0** 构建终端内核。仓库收录了[适配后的 Rust 库及改动说明](vendor/tmux-mcp/README.md)，并保留[原始版权声明和 MIT 许可证](vendor/tmux-mcp/LICENSE)。发行包的文档目录中还包含第三方依赖清单 `THIRD-PARTY.txt` 和许可文件目录 `licenses/`。

The terminal core uses an [adapted copy of the tmux-mcp-rs 0.6.0 Rust library](vendor/tmux-mcp/README.md) by Bruno Meilick and contributors. It retains the [original copyright notice and MIT license](vendor/tmux-mcp/LICENSE). Release packages include a dependency list in `THIRD-PARTY.txt` and license files in `licenses/` under the documentation directory.

## License

tmux portfolio 采用 [MIT 许可证](LICENSE)。

tmux portfolio is released under the [MIT License](LICENSE).
