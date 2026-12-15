# tmux portfolio

> **终端内核致谢 · Terminal core credits**
>
> 感谢 Bruno Meilick 和 [tmux-mcp-rs](https://github.com/bnomei/tmux-mcp) 的贡献者。tmux portfolio 的终端内核基于该项目的 Rust 库，用它托管会话并与 tmux 交互。
>
> Thanks to Bruno Meilick and the [tmux-mcp-rs](https://github.com/bnomei/tmux-mcp) contributors. Their Rust library powers session management and tmux integration in tmux portfolio.

[中文](#中文) · [English](#english) · **[中文图文教程](GUIDE.zh-CN.md)** · **[Illustrated English guide](GUIDE.en.md)** · [MIT License](LICENSE)

## 中文

**在一个图形界面里集中管理 tmux 终端，让 AI 在你的授权下安全使用它们。**

首次使用可跟着[图文教程](GUIDE.zh-CN.md)创建第一个终端，练习[批准一次命令](GUIDE.zh-CN.md#演练)和[验证脱密效果](GUIDE.zh-CN.md#脱密演练)。

### 在一个窗口里管理终端

打开「我的终端」，就能看到个人终端和 Agent 终端各自的工作区、归属和连接人数。你可以从这里新建、连接、只读旁观或结束会话。日常开发可以直接使用 GUI，命令输入和交互仍在熟悉的系统终端里完成。

![我的终端集中显示会话、工作区和连接操作](preview/dark.png)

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

对常用命令，你可以设置白名单和命令模板，也可以在「设置 → AI 审核 API → 配置 API」选择「本机」或「外部 HTTPS」，让模型批准或拒绝所有待批请求，包括严重风险操作。黑名单始终优先拦截。[先测试接口，再按 Agent 设置审核要求](GUIDE.zh-CN.md#ai-模型审核)。

Bash 使用当前系统账号的权限。审批时请检查命令实际访问的路径和外部服务，尤其是会读取文件或向外发送数据的命令。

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

已有发行包时，安装 `.deb` 后运行 `tmux-portfolio`，或解压便携包后运行 `./bin/tmux-portfolio`。

### 配置与升级

服务把语言、主题、端口、审批策略、脱密规则和 AI 审核设置保存在**可执行文件旁的 `tmux-portfolio.json`**。在「设置」底部可以查看实际路径。开发版默认使用 `target/debug/tmux-portfolio.json`。如果安装目录不可写，程序会使用用户数据目录，默认是 `~/.local/share/tmuxserver/`。

从 tmuxserver 升级时，先用旧版的 `tmuxserver stop` 停止服务，再启动新版。第一次创建 JSON 时会导入旧版策略、语言和主题。使用 Agent 时，请在设置中安装新版 `tmux-portfolio` Skill。手动修改 JSON 前先停止服务，修改后重新启动。配置包含脱密关键词，请妥善保管。

### 连接 Claude Code、Codex 或其他 MCP 客户端

1. 打开左下角的[设置](preview/settings.png)，在「Agent 连接」中点击「安装 Skill」，选择 Claude Code、Codex 或自定义目录。
2. 点击「复制 MCP 地址」，在客户端添加有状态的 Streamable HTTP 服务。默认地址为 `http://127.0.0.1:17300/api/mcp`。默认由本机用户审批，无需登录或 API Key。
3. 在加载了 Skill 的 Agent 会话中粘贴「复制提示词」生成的内容。Agent 调用 `shell.open` 时必须提供用途 `purpose` 和项目绝对路径 `workspace`。
4. 在「待审批」里核对用途和申请的工作区路径，再批准。Agent 随后会报告会话编号、别名和工作区。

![默认由人工确认创建会话，审批页展示工作区、用途、请求编号和剩余时间](preview/open-zh.png)

命令获批后直接发送到 tmux。Agent 用 `shell.capture` 查看屏幕，或用 `shell.recv` 读取新增整行，自行判断结果。

Agent 可以在申请终端前调用 `relay.help`。传 `{}` 查看全部 24 个工具，传 `{"tool":"shell.exec"}` 查看命令示例，传 `{"error":"SESSION_EXCLUSIVE"}` 查询人工接管时的处理方法。

### 界面语言、外观与文档

打开左下角的[设置](preview/settings.png)，在「外观」旁的「语言 / Language」选择「简体中文」或「English」。界面和「复制提示词」会立即切换语言。点击下方缩略图即可切换主题。程序会分别记住语言和主题。

[深色](preview/dark.png) · [浅色](preview/light.png) · [复古 XP](preview/xp.png) · [macOS](preview/mac.png)

[完整使用指南](GUIDE.zh-CN.md) · [Agent MCP 指南](MCP.md) · [内置 Skill](skills/tmux-portfolio/SKILL.md) · [命令行与构建](#cli-and-build)

## English

**Manage your tmux terminals in one desktop window and control how AI agents use them.**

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

For recurring tasks, configure allowlists and command templates. To let a model approve or reject all pending requests, including critical actions, open **Settings → AI review API → Configure API** and select **Local** or **External HTTPS**. Blocklists always take priority. [Test the endpoint and set instructions for each agent](GUIDE.en.md#ai-review).

Bash runs with your operating system account’s permissions. When reviewing a command, check which paths and external services it accesses, especially when it reads files or sends data elsewhere.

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

For a packaged build, install the `.deb` and run `tmux-portfolio`, or extract the portable archive and run `./bin/tmux-portfolio`.

### Settings and upgrades

The service saves language, theme, port, approval policies, redaction rules and AI review settings in **`tmux-portfolio.json` beside the executable**. The bottom of Settings shows the active path. Development builds use `target/debug/tmux-portfolio.json` by default. For a read-only installation directory, the service uses the user data directory, normally `~/.local/share/tmuxserver/`.

When upgrading from tmuxserver, run the old `tmuxserver stop` command before opening the new version. The first launch imports existing policy, language and theme settings when creating the JSON file. Install the new `tmux-portfolio` Skill in Settings if you use agents. Stop the service before editing the file and restart it afterwards. Keep the file private because it contains redaction keywords.

### Connect Claude Code, Codex, or another MCP client

1. Open [Settings](preview/settings-en.png) (设置) at the bottom left. Under **Agent connection** (Agent 连接), select **Install Skill** (安装 Skill) and choose Claude Code, Codex, or a custom directory.
2. Select **Copy MCP URL** (复制 MCP 地址) and add a stateful Streamable HTTP server in your client. The default URL is `http://127.0.0.1:17300/api/mcp`. By default, you approve access locally, without a login or API key.
3. Select **Copy prompt** (复制提示词) and paste it into an agent session that has loaded the skill. Each `shell.open` request requires a `purpose` and the absolute project path in `workspace`.
4. Open **Approvals** (待审批), check the purpose and requested workspace, then approve. The agent will report the session ID, alias, and workspace.

![Review the requested workspace, purpose and deadline before creating a Bash session](preview/open-en.png)

Approved commands go directly to tmux. Agents use `shell.capture` for the current screen or `shell.recv` for new lines and interpret the results themselves.

Agents can call `relay.help` before requesting a terminal. Pass `{}` for all 24 tools, `{"tool":"shell.exec"}` for an execution example, or `{"error":"SESSION_EXCLUSIVE"}` for guidance during a human takeover.

### Language, appearance and guides

Select **简体中文** or **English** next to **语言 / Language** under [Settings → Appearance](preview/settings-en.png). The interface and **Copy prompt** text switch immediately. Choose a theme from the thumbnails below. The app remembers both preferences across restarts.

[Dark](preview/dark.png) · [Light](preview/light.png) · [Retro XP](preview/xp.png) · [macOS](preview/mac.png)

[Illustrated English guide](GUIDE.en.md) · [中文图文教程](GUIDE.zh-CN.md) · [MCP guide in Chinese](MCP.md) · [Bundled skill](skills/tmux-portfolio/SKILL.md)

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
cargo build --locked --release
cargo test --locked
cargo test --locked --test service -- --ignored
cargo test --locked --test desktop -- --ignored
```

桌面测试使用 Xvfb、xwininfo、dbus-run-session 和 GNOME Terminal。打包工具使用本机 Cargo 缓存、tar 和 dpkg-deb，在 `release/` 生成便携包、Debian 包和校验和。

Desktop tests use Xvfb, xwininfo, dbus-run-session, and GNOME Terminal. The packaging tool uses the local Cargo cache, tar, and dpkg-deb to produce a portable archive, a Debian package, and checksums in `release/`.

```bash
cargo run --locked --example package
(cd release && sha256sum -c SHA256SUMS)
```

## License

tmux portfolio 采用 [MIT 许可证](LICENSE)。项目使用的 [tmux-mcp-rs 0.6.0](vendor/tmux-mcp/README.md) 保留 [Bruno Meilick 的版权声明和 MIT 许可证](vendor/tmux-mcp/LICENSE)。

tmux portfolio is released under the [MIT License](LICENSE). The bundled [tmux-mcp-rs 0.6.0](vendor/tmux-mcp/README.md) retains [Bruno Meilick’s copyright notice and MIT license](vendor/tmux-mcp/LICENSE).
