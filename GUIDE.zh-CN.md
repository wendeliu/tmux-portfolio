# tmux portfolio 图文使用指南

**[English](GUIDE.en.md)** · [项目介绍](README.md) · [Agent MCP 使用指南](MCP.md)

本教程用一个小任务串起整个流程。先手动创建个人终端，再让 Agent 申请独立的 `build` 会话，只批准它运行一次 `pwd`，最后检查输出和审计记录。截图来自程序的中文浅色界面，路径、客户端、编号和日志均为虚构演示数据。请使用自己的工作区和服务实际返回的编号。

[安装与启动](#快速开始) · [终端 Copilot](#terminal-copilot) · [界面及配置](#设置) · [安装 Skill](#安装-agent-skill) · [审批演练](#演练) · [文件传输](#文件与传输) · [脱密测试](#脱密演练) · [模型审核](#ai-模型审核) · [记录导出](#记录与维护) · [排查问题](#常见问题)

## 快速开始

可以安装 Debian 发行包，也可以从源码构建。测试环境为 Ubuntu 24.04 x86_64，系统提供 /usr/bin/tmux 3.4 和 /bin/bash。预编译产物要求 glibc 2.39 或更新版本。桌面使用 X11 或 Wayland、OpenGL 和中文字体，推荐 fonts-noto-cjk。新窗口需要 GNOME Terminal，选择目录按钮需要 zenity，也可直接输入路径。

### 安装和启动

[v0.5.15 发行页](https://github.com/wendeliu/tmux-portfolio/releases/tag/0.5.15)提供 amd64 Debian 包、对应校验文件及 GitHub 源码压缩包。源码压缩包不是可直接运行的便携二进制包。请将 Debian 包和校验文件下载到同一目录，安装前执行 `sha256sum -c tmux-portfolio_0.5.15_amd64.deb.sha256`。

| 来源 | 如何运行 |
| --- | --- |
| 已取得 Debian 包 | 在包所在目录运行 `sudo apt install ./tmux-portfolio_0.5.15_amd64.deb`，然后从应用菜单打开 **tmux portfolio** |
| 本地构建的便携包 | 使用[打包工具](README.md#cli-and-build)生成，解压到自己的可写目录，运行 `./bin/tmux-portfolio` |
| 源码 | 准备稳定版 Rust 和 Cargo，在 Ubuntu 上执行下列命令 |

```bash
sudo apt install build-essential git tmux gnome-terminal zenity fonts-noto-cjk
git clone https://github.com/wendeliu/tmux-portfolio.git
cd tmux-portfolio
cargo build --locked --release
./target/release/tmux-portfolio
```

下文的个人终端和手动审批演练无需配置 Portfolio 的模型接口。审批演练使用已有的兼容 MCP 客户端；如不需要模型功能，可保持 AI 自动审批和 Terminal Copilot 关闭。

管理窗口会自动启动服务。底部显示「服务在线」、本机 MCP 地址和审批模式就可以开始。后文使用 `tmux-portfolio` 代表可执行文件。源码构建后可在当前终端执行 `export PATH="$PWD/target/release:$PATH"`。

### 第一个个人终端

1. 准备一个空目录，例如用 `mkdir -p "$HOME/portfolio-demo"` 创建练习目录。点击「我的终端 → 选择目录」选中它。
2. 点击「新建并连接」。系统终端打开后，运行 `pwd`，确认输出与所选目录一致，再运行 `export DEMO=ready`。
3. 按 `Ctrl+b`，松开后按 `d` 分离。回到管理窗口，点击同一张卡片的「连接」，执行 `echo "$DEMO"`。输出 `ready` 表示重新接入了同一个 Bash。
4. 要继续保留任务，分离即可。执行 `exit` 或确认「结束会话」会结束这个终端和其中的任务。

![我的终端页显示工作区、Agent 终端和个人终端](preview/light-zh.png)

图中 `dev-server` 归个人使用，`build` 由 Agent 持有。卡片上显示工作区、连接数和终端 ID。点击终端 ID 可以复制。默认 tmux 列表与本程序的私有实例分开，请从管理窗口或 `tmux-portfolio connect` 进入。

### Terminal Copilot

在「设置 → AI 审核 API → 配置 API」配置[模型接口](#ai-模型审核)，勾选「Terminal Copilot」并保存。此功能默认关闭（`ai.copilotEnabled`），与「AI 自动审批」共用接口、模型、密钥和超时设置，两个开关相互独立。

1. 新建并连接一个受管 Bash 终端。已有会话不会自动加载按键绑定。
2. 在空白提示符输入 `//查看当前目录空间占用`，按一次 Enter。生成时可按 `Ctrl+C` 取消。
3. 输入行会替换成模型建议的命令，例如 `du -h -d1`。光标停在末尾，检查或编辑后再按 Enter 执行。取消、超时或返回多行命令时保留原文。

只有整条输入的前两个字符是 `//` 才会触发命令生成。` //查看空间`（开头有空格）、`echo //text`、网址和续行均按普通输入处理。单独输入 `//` 可继续补写需求。

仅在可写的交互式 Bash 提示符使用。普通模式将 `//` 后的单行需求发送给配置的模型，不附带历史、终端输出、文件内容或环境变量。请勿在需求中填写密钥。使用 `custom-json` 时，接口收到 `model`、`system` 和 `prompt`，可返回 `{"command":"du -h -d1"}`。本功能依赖 Bash Readline 的输入缓冲区接口，已在 Linux Bash 5.2 验证。

#### 对话边栏

从 0.5.14 起，开启 **Terminal Copilot** 后新建终端，即可在本地 Bash 和交互式 SSH 登录中使用对话边栏。边栏在本机 tmux 窗口右侧打开，占约 38% 的宽度。回答仅供阅读，不会填入或执行命令。

| 输入位置 | 输入并按回车 | 效果 |
| --- | --- | --- |
| 主终端 | `??解释 du -h -d1 的作用` | 在边栏展示问题和回答，焦点留在主终端 |
| 主终端 | `??再举个例子` | 在同一边栏继续对话 |
| 主终端或边栏 | `??` | 从 0.5.15 起，在主终端与边栏间来回切换。首次使用会打开边栏，不向模型提问 |
| 边栏 | `??继续解释` 或 `继续解释` | 发送追问，焦点留在边栏 |
| 边栏 | `/back` | 返回主终端，边栏保持可见 |
| 边栏或主终端 | 边栏输入 `/close`，主终端输入 `??/close` | 关闭边栏并结束本轮对话 |

主终端仅在整条输入以 `??` 开头时触发。空格开头、`echo ??` 和续行保留 Shell 原有行为。在边栏按 `Ctrl+b`，松开后按 `[` 可进入 tmux 滚动模式，按 `q` 退出。连接同一终端的其他查看者也能看到边栏。

追问会附带当前终端最近 6 轮问答。对话保存在本机内存中，关闭边栏或后台检测到可写连接全部断开时清除。切换模型、接口或高级模式会重置后续请求的对话上下文。普通模式不抓屏。高级模式只附带主窗格脱密后的可见文本，不把屏幕快照存入对话历史。`custom-json` 接口在 `prompt` 字符串中收到 `request`、`history` 和可选的 `terminalContext`，可返回 `{"answer":"回答正文"}`。

#### Advanced Copilot

从 0.5.13 起，在同一配置页面勾选 **Terminal Copilot** 和 **Advanced Copilot** 并保存。高级模式默认关闭（`ai.advancedCopilotEnabled`）。例如，编译报错仍在屏幕上时，输入 `//根据上面的报错给出排查命令` 并回车。建议仍需检查，再按一次回车才执行。

- 仅在提交非空需求时读取当前受管 tmux 窗格的可见文本，包括 SSH 会话中显示的内容。不读取其他窗格、滚动历史或磁盘文件。关闭高级模式后，下一次请求恢复为普通模式。
- 本机先对需求和屏幕文本应用凭据过滤、模型密钥遮盖以及全局和当前终端工作区的[脱密规则](#脱密演练)。屏幕文本合并自动换行后最多保留最近 40 行、8 KiB。看到私钥的起止标记时，整个屏幕文本替换为 `[REDACTED]`。
- 模型接收的用户消息是包含 `request` 和 `terminalContext` 的 JSON 字符串。`custom-json` 接口在 `prompt` 字段收到该字符串。模型被要求只将屏幕内容作为参考。
- **脱密可能遗漏敏感信息。** 屏幕上显示的文件内容、主机名和路径也可能发往所选模型。请先检查规则，处理敏感内容时关闭高级模式。

#### SSH 登录后使用 Copilot

使用 0.5.12 或更新版本的后台，开启 Copilot 后**新建终端**，用 `ssh user@host` 或 `ssh -p 2222 user@host` 正常登录。等远端主提示符出现，在空行开头输入 `//查看当前目录空间占用`。看到本机的 `Copilot>` 后按回车生成命令。检查或编辑建议，再按一次回车把确认后的命令交给 SSH。

- 0.5.9 至 0.5.11 使用远端 Bash 绑定。自 0.5.12 起，程序保留 SSH 的原始参数，由本机 Bash Readline 编辑需求和建议，通过本机伪终端转发确认后的命令。无需在远端加载脚本或安装工具。模型调用由本机后台发起。
- 程序通过终端输出识别常见主提示符（如 `$ `、`# ` 和 `% `）。自定义提示符、全屏程序或已开始编辑的行可能无法触发。**如果没有出现 `Copilot>`，输入会直接发往 SSH**，请按 Ctrl+C 取消，避免将需求作为远端命令执行。
- `ssh host 命令`、`ssh -T`、`ssh -N` 和重定向输入继续使用原生 SSH。可用 `command ssh user@host` 跳过本机转发。

### 只用命令行

无图形环境时在一个终端前台运行服务，另一个终端执行管理操作。下文假设 tmux-portfolio 已在 PATH 中。

```bash
tmux-portfolio serve
tmux-portfolio status
tmux-portfolio create . --alias local
tmux-portfolio connect <terminalId>
tmux-portfolio connect <terminalId> --readonly
tmux-portfolio connect <terminalId> --window
tmux-portfolio review <requestId> --workspace /absolute/project
tmux-portfolio revoke <terminalId>
tmux-portfolio disconnect <agentId>
tmux-portfolio history
tmux-portfolio close <terminalId>
tmux-portfolio stop
```

命令中的 terminalId 对应 status 显示的 sessionId。review 在真实 TTY 中显示本次申请，输入 yes 批准或 no 拒绝。审批时使用 Agent 提交的目录。可用 `--workspace` 核对预期路径，路径不一致时无法批准。close 和 stop 也需要交互确认。stop 保留服务器外的 tmux 进程，逻辑授权全部失效。

## 设置

![设置页展示后台版本和重启按钮、Agent 连接、语言、主题和 AI 审核](preview/settings.png)

点击管理窗口左下角「设置」。窄窗口会将左栏折叠为图标，设置使用齿轮图标。

- **后台服务** 显示桌面版本、后台版本和管理协议版本。点击「重启后台服务」可查看受影响的终端和 Agent 数量，再决定是否继续。
- **Agent 连接** 提供「安装 Skill」「复制提示词」和「复制 MCP 地址」。将提示词粘贴到 Agent 会话，它会使用当前 MCP 地址并申请一个独立终端。Agent 会填写当前项目的绝对路径，无法确定时会先询问你。批准后 Agent 会报告会话信息。复制本身只写入剪贴板。若服务地址变化，请重新复制。
- **语言 / Language** 在「外观」旁选择「简体中文」或「English」。默认使用简体中文，界面与「复制提示词」会立即切换。命令、终端输出、工作区路径和已保存的规则保留原文。
- **外观** 提供深色、浅色、复古 XP 和 macOS 四种风格。点击预览即可切换。外观只影响管理窗口，系统终端仍使用自身配色。
- **AI 审核 API** 可以先用示例命令测试当前配置，再决定是否启用。这里也能为已连接的 Agent 设置专属要求、查看实时队列和审核记录。详见 [AI 模型审核](#ai-模型审核)。

### 后台服务升级与重启

安装新版后打开桌面程序。启动时，程序检查正在运行的服务版本、管理协议和所需能力，包括 MCP、tmux 会话恢复、重启保护及 Linux 上的 S-RPC 发现。运行 `tmux-portfolio status` 也可以查看 `serviceVersion`、`protocolVersion` 和 `capabilities`。每次启动后台都会生成新的 `serviceId`。

- **空闲时**，如果检测到旧版本或缺少所需能力，桌面程序自动用本机新版程序替换后台，完成后显示通知。空闲表示没有受管终端、已登记的 Agent、待审批请求或进行中的文件传输。
- **有活动会话时**，版本提示会留在窗口顶部。可以继续工作，或点击「平滑重启…」查看影响并确认。版本一致时可使用 **设置 → 后台服务 → 重启后台服务**。有待审批请求或传输时，先处理申请或等待传输结束。
- **旧服务未上报版本时**，界面显示「未上报」。对于可识别的旧版（如 0.4.0），程序在停止前再次查询活动状态。自 0.5.0 起，后台在同一次操作中检查并停止接入。后台版本或协议比桌面程序更新时，请升级桌面程序。

重启保留原 MCP 地址和配置文件，重新核对已登记的 tmux 终端。终端中的进程继续运行。Agent 连接和授权会失效，重新连接后使用 `shell.attach`，传入原 `sessionId`、`recover: true` 和 `purpose` 申请恢复。仅通过环境变量配置的 AI 审核凭据取自启动桌面程序的环境。

### 配置文件

在「设置」底部查看配置路径，或运行 `tmux-portfolio status` 查看 `configPath`。服务按自己的可执行文件位置确定路径，从不同工作区启动时使用同一份配置。

| 启动方式 | 默认保存位置 |
| --- | --- |
| `cargo run --locked` | `target/debug/tmux-portfolio.json` |
| 本地发布构建 | `target/release/tmux-portfolio.json` |
| 便携包 | 解压目录下的 `bin/tmux-portfolio.json` |
| 安装目录不可写，例如普通用户运行 Debian 包 | `$XDG_DATA_HOME/tmuxserver/tmux-portfolio.json`，未设置时使用 `~/.local/share/tmuxserver/tmux-portfolio.json` |

JSON 中的 `appearance` 保存语言和主题，`policy` 包含工作区策略、审批、评分、模板、脱密和 AI 审核设置。`port` 默认为 17300。用 `tmux-portfolio serve --port 17301` 成功绑定新端口后会记住它，`--port 0` 仅本次使用随机端口。

从无法识别的早期 tmuxserver 版本迁移时先运行 `tmuxserver stop`。首次创建配置时，程序导入原有 SQLite 策略及 `theme`、`language` 偏好。已有 JSON 时，程序以 JSON 为准。界面切换外观、语言时立即保存，策略和 AI 配置在点击保存并确认后写入。文件权限为 `0600`，包含明文脱密关键词。迁移便携版时请一并复制该文件。

手动编辑前先执行 `tmux-portfolio stop`。保存后重新启动服务。配置无效时，服务会中止启动并保留文件，运行 `tmux-portfolio serve` 可查看具体错误。`config --out` 与 `configure` 只导出和导入 `policy` 部分。

## 安装 Agent Skill

在「设置 → Agent 连接」点击「安装 Skill」，再点击目标按钮。首次安装会自动创建目录，已安装相同内容时不会重复写入。已有不同内容时可取消或确认覆盖。只写入目标下的 `tmux-portfolio/SKILL.md`，保留其他文件。

![Skill 安装窗口，可选 Claude、Codex 或自定义目录](preview/install-zh.png)

| 目标 | 默认安装文件 |
|---|---|
| [Claude Code](https://code.claude.com/docs/en/skills) | `~/.claude/skills/tmux-portfolio/SKILL.md` |
| [Codex](https://developers.openai.com/codex/skills/) | `~/.agents/skills/tmux-portfolio/SKILL.md` |
| Codex 备选目录 | 勾选后使用 `~/.codex/skills/tmux-portfolio/SKILL.md` |
| 自定义目录 | 选择或输入存放各个 Skill 的父目录，例如 `~/projects/demo/.claude/skills` |

Claude 和 Codex 备选目录分别支持绝对路径形式的 CLAUDE_CONFIG_DIR 和 CODEX_HOME。自定义路径支持绝对路径和 `~/`，无需再输入末尾的 tmux-portfolio。没有 zenity 时可手动输入路径。

[Skill](skills/tmux-portfolio/SKILL.md) 已内置在程序中，安装时会填入当前本机 MCP 地址。安装不会修改客户端连接配置或授予终端权限。若尚未连接，在安装窗口复制 MCP 地址并添加到 Agent 的 Streamable HTTP 配置。重新加载 Agent 或打开新会话后，可要求它通过 tmux-portfolio 调用 relay.help 验证连接。

## 演练

### 连接并申请一个新终端

1. 打开「设置」，点击「复制 MCP 地址」。在 Agent 客户端新增一个 MCP 服务，名称填 `tmux-portfolio`，传输选有状态的 Streamable HTTP，URL 粘贴刚复制的地址。默认值是 `http://127.0.0.1:17300/api/mcp`。无需登录和密钥。
2. 重载 Agent，让它先调用 `relay.help`，参数为 `{}`。看到工具目录后，点击「复制提示词」并粘贴到聊天框。也可以按下面的练习手动指定别名。两种方式选一种，避免提交两次申请。
3. 发送下面的示例前，先将 `/work/demo` 换成练习目录的真实绝对路径。可以在练习目录运行 `pwd -P` 查看。

> 请用 tmux-portfolio Skill 调用 shell.open，参数为 {"alias":"build","workspace":"/work/demo","purpose":"运行示例项目测试","reuse":false}。请保留同一个 MCP 连接，用返回的 requestId 查询 relay.status。获批后用 shell.list_sessions 核对终端，告诉我编号、别名和工作区，先不要执行命令。

![待审批页显示 shell.open 申请以及允许接入并创建 Bash 按钮](preview/open-zh.png)

4. 打开「待审批」，核对 `shell.open`、用途、工作区和倒计时。请确认申请卡片上的路径就是练习目录。路径不对时拒绝并说明原因。点击卡片内的**允许接入并创建 Bash**。
5. `critical 100` 表示创建终端属于严重风险操作。默认由你审批，启用 AI 后模型也可审批。默认审批窗口为 120 秒。批准后核对「我的终端」中出现的 Agent 卡片与 Agent 报告的编号是否一致。

### 批准一个命令

> 请在刚获批的 build 终端中只运行 pwd，说明用途为“确认工作目录”。批准后读取终端画面，报告看到的工作目录。

![shell.exec 申请包含具体命令、目标会话和审批按钮](preview/exec-zh.png)

保持默认人工模式。核对 `sessionId`、`command` 与 `purpose`，确认命令只有 `pwd` 后点「仅批准本次」。Agent 应从终端中读到练习目录的绝对路径。若命令与目的不符，填写拒绝原因并点「拒绝」。不要让 Agent 自动重发。

```mermaid
sequenceDiagram
    participant A as Agent
    participant S as tmux portfolio
    participant U as 本机用户
    A->>S: shell.open (purpose, workspace)
    S-->>A: pending + requestId
    U->>S: 核对申请的工作区并批准创建
    A->>S: relay.status 查询创建申请
    S-->>A: approved + sessionId
    A->>S: shell.exec 在这个会话运行 pwd
    U->>S: 核对命令并批准本次
    A->>S: relay.status 查询命令申请
    S-->>A: approved
    A->>S: shell.capture 读取终端
    S-->>A: 终端快照
```

### 接管和撤权

| 你的目的 | 操作 | 结果 |
| --- | --- | --- |
| 看进度 | 我的终端 → 只读旁观 | Agent 可以继续输入 |
| 亲自处理交互 | 我的终端 → 连接 | 暂停 Agent 写入。最后一位可写客户端分离后恢复。已发给 Bash 的命令继续执行 |
| 只收回一个终端 | 对应卡片 → 收回授权 | 保留任务，恢复访问需重新批准 |
| 撤销某个连接的全部授权 | Agent 接入 → 断开接入 | 该连接失去所有终端的授权，任务保留 |
| 结束任务并关闭终端 | 我的终端 → 结束会话 → 确认 | 终止该会话及其中的任务 |

![Agent 接入页列出客户端自报名称、连接编号和断开接入按钮](preview/agents-zh.png)

## Agent 使用

[Agent MCP 使用指南](MCP.md) 也内置在服务中，初始化后随时可调用 `relay.help`。无需先申请终端。以下均为工具的 arguments。

| 参数 | 结果 |
|---|---|
| `{}` | 接入步骤、主题、全部 24 个工具 |
| `{"topic":"approval"}` | 审批、轮询、取消和重新授权 |
| `{"topic":"terminal"}` 或 `{"topic":"files"}` | 终端或文件操作流程 |
| `{"tool":"shell.exec"}` | 工具说明、当前输入 schema 和调用示例 |
| `{"topic":"errors"}` | 错误码目录 |
| `{"error":"SESSION_EXCLUSIVE"}` | 出错原因和处理建议 |

### 24 个工具速查

| 工具 | 用途 |
| --- | --- |
| `relay.help`、`relay.status`、`relay.history` | 查说明、查看接入或请求状态、查询本连接的历史 |
| `relay.targets`、`relay.templates`、`relay.redaction` | 查询允许的工作区、免审模板、可用脱密标签 |
| `shell.open`、`shell.list_sessions`、`shell.attach`、`shell.close` | 请求创建、核对归属、恢复访问、关闭持有的会话 |
| `shell.exec`、`shell.send`、`shell.raw`、`shell.signal` | 提交命令、输入文本、切换直发、发送信号 |
| `shell.capture`、`shell.recv` | 查看快照或消费增量输出 |
| `fs.list`、`fs.stat`、`fs.get`、`fs.put`、`fs.mkdir`、`fs.rm` | 查看目录和元数据、读写小文件、创建目录、删除文件或目录 |
| `fs.upload`、`fs.download` | 批准后分片传输原始文件 |

### 从申请到读取终端

`requestId` 对应一次申请，创建会话和运行命令各有自己的申请编号。`sessionId` 指向获批终端。文件分片另有 `taskId`。这些编号都与 HTTP 中的 MCP 连接标识、每次 JSON-RPC 调用的 `id` 分开使用。


读取返回结果中的 error 错误码。message 说明原因，solution 给出下一步建议。参数错误可能包含 field 和 help。异步请求还要检查 relay.status 的 status。

在支持有状态 Streamable HTTP 的客户端配置 `http://127.0.0.1:17300/api/mcp`。每个 Agent 单独初始化并保留自己的 Mcp-Session-Id，不共享会话。可用 `serve --port 0` 选择随机本地端口，实际地址由服务输出。

1. 调用 `shell.open`，参数例如 `{"alias":"build","purpose":"编译项目","workspace":"/work/demo","reuse":false}`。每次都必须传入用途和项目的规范绝对路径。新建时返回 pending 和 requestId，等待审批结果。省略 `reuse` 时可复用本连接在同一工作区的终端，指定别名时还需匹配别名。
2. 默认由本机用户在「待审批」中检查请求、用途、目录，一次批准接入和本次创建。也可运行上述 review 命令。申请默认 120 秒到期。已批准过的接入新建另一个终端仍需再次确认。
3. 原连接调用 `relay.status`，传入 `{"requestId":"申请编号"}`。批准成功返回 approved、sessionId、alias 和工作区。加 `"cancel":true` 可取消待批请求。无需重复创建。若需要幂等重试，提交时为请求指定唯一 requestId，轮询时使用服务返回的编号。
4. 向 `shell.exec` 传入 `{"sessionId":"终端编号","purpose":"检查目录","command":"pwd"}`。仅在 `pending` 时用 `relay.status` 查询审批。收到 `approved` 后，命令和回车已经送入 tmux。调用 `shell.capture` 并传入 `{"sessionId":"终端编号","lines":20}`，查看命令下方的路径和提示符。也可用 `shell.recv` 读取新增的完整行，`waitMs` 最多等待 60000 毫秒。服务不判断命令是否完成。终端可能还在等待输入，提交下一条命令前请先查看屏幕。
5. `shell.attach` 用 sessionId 或 alias 接回自己的会话。HTTP 短暂断开无需重新申请。逻辑会话结束、撤销或服务重启后，如需恢复，向新接入提供原 sessionId，提交 `{"sessionId":"终端编号","recover":true,"purpose":"继续编译"}`，由用户再次批准。个人终端不能分配给 Agent。
6. 人工可写连接会暂停 Agent 写入并取消旧的待批操作。最后一个可写客户端分离后恢复。只读旁观不触发接管。连接启动失败时最多保留 8 秒预留。可用 shell.capture 查看最近 100 行，shell.recv 消费完整输出行。两者均可能看到人工操作回显。

重复申请可复用同一 Agent 的匹配会话，需要独立终端时指定 `reuse:false`。不同接入即使自报同名也不共享权限。接管、授权撤销、策略变更和超时会取消待批请求。接管不会终止已发送给 Bash 的命令。

`shell.send` 普通模式缓冲至换行再提交。`shell.raw` 进入直发模式需审批，退出传入 `on:false`。直发模式无法可靠识别当前交互程序和命令边界。信号支持 SIGINT、EOF、SIGTERM、SIGHUP，后两种结束会话。调用 `relay.help` 可查看工具清单，归属与审批规则见 [Agent MCP 使用指南](MCP.md#approval)。

## 文件与传输

文件工具按会话工作区解析路径，拒绝越界、符号链接和跨挂载点访问。fs.list 支持 offset，fs.stat 返回元数据。fs.get 和 fs.put 最多 8 MiB，使用 contentBase64。get 对有效文本片段脱密，二进制文件如需字节一致请用 fs.download。fs.mkdir 可创建父目录。覆盖需显式设置 overwrite，删除非空目录需 recursive，两者强制审批。递归删除先检查目录树，再逐项复查并删除，并发修改文件时不能保证整棵目录原子回滚。

fs.upload 和 fs.download 使用同一 MCP 工具完成传输。示例为下载一个文件。

1. 传入 `{"phase":"begin","sessionId":"终端编号","path":"build/out","purpose":"取回结果","streams":2}`。上传另需 size 和十六进制 sha256。由人工或已启用的 AI 审批，策略也可禁止传输。
2. 用 relay.status 查询获批请求，取得 taskId。传入 `{"phase":"chunk","sessionId":"终端编号","taskId":"任务编号","offset":0}`，上传时加 contentBase64。每片最多 128 KiB，streams 支持 1–8。允许窗口内乱序和相同内容重试。
3. phase 为 status 时查询连续 offset 和已接收区间 ranges。完成后返回 SHA-256，上传校验成功再原子提交。下载返回未经脱密的原始字节。phase 为 abort 时中止。空闲 5 分钟、授权撤销、配置更新或服务重启都会清理任务，续传限当前有效任务。

## 脱密演练

1. 进入「策略管理 → 脱密」，点「添加一项」。填写关键词 `db.demo.invalid` 和标签 `DB_HOST`，匹配方式选字面文本，保持启用。标签只填名称，程序会自动加上 « »。工作区留空时这条规则全局生效。
2. 在测试输入框粘贴 `host=db.demo.invalid backup=db.demo.invalid`，点击「测试脱密」。
3. 预期替换 2 处，得到 `host=«DB_HOST» backup=«DB_HOST»`。如果显示零处，检查工作区、大小写、整词匹配和启用状态。
4. 点击「清空测试」移除样本。检查待批和传输任务后，点击「校验并保存策略」并确认。**保存策略会取消待审批的请求和传输中的任务。**

![脱密测试页展示原文、两处替换及输出标签](preview/redaction-zh.png)

## 审批与设置

进入「策略管理 → 脱密」。关键词在本机明文显示。编辑规则后可直接输入多行样本，指定工作区并点击「测试脱密」。结果显示替换次数和脱密后的文本。留空工作区时沿用当前目录选项。测试只应用草稿中的自定义脱密规则，无需保存，不发送给 Agent 或模型。Agent 仅能查询标签与说明。

![策略页的服务选项、已保存策略模拟器及保存按钮](preview/policy-zh.png)

在「服务」页的「模拟已保存策略」输入 `pwd`，点击「仅评估，不执行」。观察 `decision`、`level` 和 `reasons`。默认人工模式下，普通命令需要审批。模拟器使用已保存的策略，脱密测试使用当前草稿。

在管理窗口中配置工作区、命令模板、风险评分、名单、脱密和 AI 审核。命令行也可导出配置，编辑 JSON 后先检查再确认替换。配置文件可能包含未脱密的关键词，需妥善保管。

```bash
tmux-portfolio config --out policy.json
tmux-portfolio configure policy.json --check
tmux-portfolio configure policy.json
tmux-portfolio simulate 'pwd' --workspace .
tmux-portfolio seed risk
tmux-portfolio seed whitelist
tmux-portfolio ai status
tmux-portfolio ai test
tmux-portfolio ai reset
```

- reviewMode 默认 manual。semi 允许符合条件的低风险或白名单命令，auto 放行符合条件的非关键风险操作。内置硬拒绝始终生效。规则支持 exact、prefix、regex 和工作区作用域。正则采用 Rust regex 语法。内置风险规则默认参与评估，seed 可导入编辑。
- directSendMode 默认 require，也可 deny 或 auto。只有显式设置 allowDirectSend 的启用模板才可豁免匹配的直发输入。transferReviewMode 只支持 require 和 deny。delegationEnabled 默认关闭，启用后同一会话可在默认 5 分钟内复用人工批准的相同非关键风险 exec。
- maxSessions 默认 8，approvalTimeoutSec 默认 120。idleTimeoutMin 默认为 0，启用后仅回收无客户端、无活动任务且 Bash 空闲的 Agent 终端。recording 默认开启。工作区可单独设置 reviewMode 和 deniedTools。
- 脱密规则支持字面量、正则、整词、优先级和工作区范围。示例 `{"keyword":"project-internal","label":"PROJECT","matchType":"literal"}`。Agent 可使用 «PROJECT» 引用原值。建议只用字面量做可逆替换，正则无法还原每一次匹配的原文。
- `ai.enabled` 默认关闭。打开后，模型可批准或拒绝全部待批请求。黑名单、工作区禁用项、直发和传输禁令始终优先。

## AI 模型审核

![AI 审核设置中的接口、密钥、草稿测试、分连接规则和队列](preview/api-zh.png)

1. 打开「设置 → AI 审核 API → 配置 API」，选择模型服务。
   - **外部 HTTPS**　填写服务商提供的完整请求地址和模型 ID。例如，兼容 OpenAI Chat Completions 的服务可使用 `https://review.example.com/v1/chat/completions` 这样的地址。请替换示例域名和路径，并核对界面显示的目标主机。程序校验证书和主机名，不跟随重定向。
   - **本机**　可使用 HTTPS，也可在 `127.0.0.1`、`localhost` 和 `[::1]` 上使用 HTTP。
   - 按服务选择 `openai-chat`、`anthropic-messages` 或 `custom-json`。
2. 按需填写**模型 API 密钥**。修改接口地址会清空尚未保存的密钥。若原接口已保存密钥，请为新接口重新填写，或勾选「清除已保存密钥」。OpenAI 和自定义接口使用 Bearer，Anthropic 使用 `x-api-key`。密钥只用于模型请求。模型名留空时使用服务启动时的 `AI_REVIEW_MODEL`。请勿将凭据写进网址、审核要求或模型名。
3. 展开「审核要求、超时与重试」，按需调整。例如可以要求“只批准与当前任务相关的只读检查”。上下文记录数设为 0 可关闭历史。点击「测试当前配置」，无需保存或启用。程序只向接口发送模拟命令，不执行它。测试结果会自动更新，显示 HTTP 状态、耗时和决策。若提示“接口可达，未收到有效审批决策”，请检查格式并让模型返回类似 `{"decision":"reject","reason":"用途不清楚"}` 的 JSON。
4. 勾选「AI 自动审批」，点击「保存 AI 配置」并确认。正在审核或排队等待模型的请求转回人工，新请求使用新配置。若只想为某个连接关闭 AI 或修改要求，在「按 Agent 设置审核」中编辑该连接。专属要求留空时继承全局要求。连接断开后该设置失效，同名 Agent 重新连接时按全局配置处理。
5. 在「实时审核队列」查看工具、操作、用途、风险和尝试次数。人工先处理、请求到期或授权被收回时，模型结果失效。点击「查看 AI 审核历史」，按终端、风险等级或 `approve`、`reject`、`ai_error` 等筛选，展开查看详情。
6. 遇到超时、连接失败或无效决策，程序按设置重试。连续失败达到阈值后，只有该连接暂停 AI 审核。修正配置并测试后，在「熔断状态」中复位单个连接或全部连接。已转人工的请求仍需人工处理。

**审批范围**　AI 默认关闭。启用后，本机模型或外部 HTTPS 服务可批准或拒绝所有待批请求，包括创建终端、恢复授权、严重风险命令、切换原始模式、发送输入或信号、文件读写、覆盖、递归删除和分片传输申请。命中黑名单或被策略禁止的操作直接拒绝。已按策略放行的请求无需再次审批。批准下载会让 Agent 收到原始文件，请在审核要求中明确允许访问的工作区和文件范围。

**数据范围**　模型会收到审核要求、工具名、脱密后的操作、用途、风险和相关参数。终端授权包含工作区、别名，不含历史。文件操作包含工作区、路径及覆盖、递归等选项。其他历史限于本连接和当前终端，排除黑名单拦截记录。自动审批请求不附带文件正文或终端输出。启用远程服务前，请核对脱密规则并确认服务可信。

**密钥与迁移**　保存的密钥使用 AES-256-GCM 加密，密文位于配置的 `modelApiKeyEncrypted` 字段，解密文件位于用户数据目录的 `ai-review.key`。更换接口时请重新输入密钥或勾选「清除已保存密钥」。未保存密钥时，服务可使用启动时的 `AI_REVIEW_API_KEY`，仅匹配启动时的接口。迁移到新设备前请清除已保存密钥，到新设备后重新输入。若缺少解密文件导致启动失败，停止服务，从配置中移除 `modelApiKeyEncrypted` 字段，再启动并重新配置。旧版 `tmux-profolio.json` 在同目录没有新文件时会继续使用。

命令行可用 `tmux-portfolio ai status` 查看队列，`tmux-portfolio ai test` 测试已保存接口，`tmux-portfolio ai reset` 复位所有连接。

## 记录与维护

![运行概览显示待审批数量、风险分布和近期命令](preview/overview-zh.png)

「运行概览」可以刷新指标和验证备份。要定位刚才批准的命令，请打开「历史与导出」，选择命令记录，按终端 ID 和 `pwd` 搜索，展开一行核对审批记录。选择「输出录制」可查阅已录制的终端内容。导出匹配记录时填写一个尚不存在的 `.json` 或 `.csv` 路径。导出时间线时填写终端 ID。分享前检查命令、路径、人工输入回显和原始输出。

![历史与导出页中的搜索、分页和导出操作](preview/history-zh.png)

```bash
tmux-portfolio stats
tmux-portfolio health
tmux-portfolio query commands --search pwd --out commands.csv
tmux-portfolio query audit --out audit.json
tmux-portfolio query sessions --status closed
tmux-portfolio query ai
tmux-portfolio query frames --session-id <terminalId> --out output.json
tmux-portfolio recording <terminalId> --out timeline.json
tmux-portfolio backup
```

query 支持按编号、会话、Agent、风险、状态、关键词及 Unix 秒时间范围筛选。导出文件不会覆盖已有文件。recording 提供命令时间线，frames 提供带时间戳的完整行和截断标记。人工操作的回显可能进入记录。批量操作使用 `tmux-portfolio batch <close|revoke|reject|purge> <编号> ...`。purge 只清除已关闭会话的历史。升级前请停止旧服务。首次打开 v1 数据库会在同目录生成 state-v1-*.sqlite3 备份并迁移到 v2。旧审计仍保存在 audit，旧命令不会自动补齐新字段。

## 本机边界和数据

只应在受信任的单人本机运行。Agent 名称由客户端自报，MCP 会话标识用于关联请求。管理 socket 只允许当前系统 UID。Bash 以本机用户权限运行，工作区仅限制文件工具。能执行任意本机程序的同 UID 进程也能访问本机管理通道。审批时需检查命令及工作区内容。输出过滤仅覆盖部分常见凭据和内部标记，不保证消除所有敏感内容。

SQLite 位于 `$XDG_DATA_HOME/tmuxserver/state.sqlite3`，默认在 ~/.local/share 下。保存工作区、托管实例登记和审计，授权只保存在内存。管理通道位于 `$XDG_RUNTIME_DIR/tmuxserver/admin.sock`，无该变量时使用数据目录下的 run。重启按已登记 socket 身份和 tmux 标记核验，绝不接管默认 tmux。系统重启或 tmux 自身退出后不能恢复运行进程。

## 常见问题

| 现象 | 检查和处理 |
| --- | --- |
| GUI 没有启动 | 在终端运行 `tmux-portfolio serve` 查看错误。检查图形环境、tmux、端口和 JSON。后台版本更新时，请更新桌面程序 |
| 已安装 Skill，Agent 仍找不到工具 | 在 MCP 客户端核对 URL 与传输方式，重载客户端，再用 `relay.help` 验证 |
| 申请过期或重复出现 | 每次申请只提交一次。用同一个 MCP 逻辑连接及原 `requestId` 查询。过期后请用户确认是否仍需执行 |
| `SESSION_EXCLUSIVE` | 有人正在接管，等可写客户端分离。旁观使用只读连接 |
| `NOT_OWNED` 或 `REVOKED` | 核对终端归属。恢复原 Agent 终端需要 `shell.attach` 搭配 `recover:true` 并获批准 |
| 命令获批后没有新输出 | 用 `shell.capture` 查看未换行的提示符。确认需要交互时用 `shell.send` 回答。避免重复提交 |
| `INVALID_WORKSPACE` 或缺少 `workspace` | 在 `shell.open` 中填写项目目录的真实绝对路径。不要传 `target`、`~` 或相对路径。旧版 Skill 请在设置中重新安装并重载 Agent |
| `INVALID_PATH` | 文件工具使用工作区内相对路径，检查链接、挂载点和访问权限 |
| 字体显示方框或无法选择目录 | 安装 `fonts-noto-cjk` 或 `zenity` 后重启窗口，也可以直接输入绝对路径 |

## 验证与打包

```bash
cargo fmt --check
cargo check --locked --all-targets
cargo test --locked
cargo test --locked --test service -- --ignored
cargo test --locked --test desktop -- --ignored
cargo run --locked --example package
(cd release && sha256sum -c SHA256SUMS)
```

真实测试需要回环和 Unix socket 权限，使用临时数据目录、随机端口和私有 tmux。TTY 测试使用 util-linux 的 script。桌面测试需要 Xvfb、xwininfo、dbus-run-session 和 GNOME Terminal。打包工具使用已缓存的 Rust 依赖、tar 及 dpkg-deb，生成本地发行包和校验和。

上游 Rust 库与许可见 [tmux-mcp-rs](vendor/tmux-mcp/README.md)。
