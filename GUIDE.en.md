# tmux portfolio illustrated user guide

**[简体中文](GUIDE.zh-CN.md)** · [Project overview](README.md) · [Bundled Skill](skills/tmux-portfolio/SKILL.md)

Start a personal terminal, let an agent request its own `build` session, approve one `pwd` command and check the result in the audit history. The screenshots show the English interface in the Light theme with demo paths, clients, IDs and records. Substitute your own directory and the IDs returned by your service.

[Installation](#installation) · [First terminal](#first-terminal) · [Terminal Copilot](#terminal-copilot) · [Settings](#settings) · [Connect an agent](#connect-an-agent) · [First approval](#walkthrough) · [MCP tools](#mcp-tools) · [File transfers](#file-transfers) · [Redaction](#redaction) · [Policies](#policies) · [AI review](#ai-review) · [History](#history) · [Troubleshooting](#troubleshooting)

## Installation

tmux portfolio runs on Linux under one local account. The desktop uses X11 or Wayland and OpenGL. The examples use Ubuntu 24.04, Bash and tmux 3.4. The packaged x86-64 binaries require glibc 2.39 or newer.

The [v0.5.15 release](https://github.com/wendeliu/tmux-portfolio/releases/tag/0.5.15) publishes an amd64 Debian package and its checksum, plus GitHub source archives. The source archives do not contain a ready-to-run portable binary. Download the package and checksum into the same directory; verify with `sha256sum -c tmux-portfolio_0.5.15_amd64.deb.sha256` before installing.

| Starting point | How to launch |
| --- | --- |
| A Debian package | Run `sudo apt install ./tmux-portfolio_0.5.15_amd64.deb` in its directory. Open **tmux portfolio** from the applications menu. |
| A locally built portable archive | Generate it with the [packaging tool](README.md#cli-and-build); extract it into a writable directory and run `./bin/tmux-portfolio`. |
| Source code | Install stable Rust and Cargo, then run the commands below. |

```bash
sudo apt install build-essential git tmux gnome-terminal zenity fonts-noto-cjk
git clone https://github.com/wendeliu/tmux-portfolio.git
cd tmux-portfolio
cargo build --locked --release
./target/release/tmux-portfolio
```

The personal-terminal and manual-approval walkthrough below does not require a Portfolio model endpoint. Use an existing compatible MCP client for the approval walkthrough; leave AI auto-review and Terminal Copilot off unless you want to configure a model.

The window starts the background service. The footer shows the connection status, MCP URL and review mode. On first launch, click the gear **设置** in the lower left and select **English** next to **语言 / Language**. The sidebar collapses to icons in narrow windows.

CLI examples assume `tmux-portfolio` is on your PATH. After building from source, run `export PATH="$PWD/target/release:$PATH"` from the project root in the shell you will use for those examples.

## First terminal

1. Create a practice directory with `mkdir -p "$HOME/portfolio-demo"`. Open **Terminals → Browse** and select it.
2. Click **New & connect**. A system terminal opens. Run `pwd` to check the working directory and then `export DEMO=ready`.
3. Press `Ctrl+b`, release both keys and press `d` to detach. On the same terminal card, click **Connect**. Run `echo "$DEMO"`. If it prints `ready`, you have rejoined the same Bash session.
4. Detach to leave jobs running. Running `exit` or confirming **End session** ends that session and its jobs.

![The personal dev-server session and the agent-owned build session have different controls](preview/light.png)

The `dev-server` card belongs to you. The `build` card belongs to an agent and has a **Revoke** button. Each card shows the workspace and how many writers and viewers are attached. Click the terminal ID to copy it. The service uses private tmux instances. Use the GUI or `tmux-portfolio connect` to reach them.

### Terminal Copilot

Open **Settings → AI review API → Configure API**, configure a [model endpoint](#ai-review), select **Terminal Copilot** and save. Copilot defaults to off (`ai.copilotEnabled`). It shares the endpoint, model, key and timeout with AI review. You can leave **AI auto-review** off.

1. Create and connect to a new managed Bash terminal. Existing sessions keep their bindings.
2. At an empty prompt, type `//show disk usage in this directory` and press Enter once. Press `Ctrl+C` to cancel generation.
3. The suggested command, for example `du -h -d1`, replaces the input with the cursor at the end. Review or edit it before pressing Enter again to execute. Cancellation, timeouts and multiline replies leave the original request editable.

Only `//` at the very start of the complete input triggers command generation. A leading space, `echo //text`, URLs and continuation lines keep their normal behavior. A bare `//` stays editable.

Use Copilot at a writable interactive Bash prompt. Standard mode sends the single-line request after `//` to the configured model without attaching history, terminal output, file contents or environment variables. Keep secrets out of requests. With `custom-json`, the endpoint receives `model`, `system` and `prompt` and can return `{"command":"du -h -d1"}`. This feature uses the Bash Readline buffer interface and was tested on Linux with Bash 5.2.

#### Chat sidebar

Starting in 0.5.14, enable **Terminal Copilot** and create a new terminal. Chat works in local Bash and interactive SSH logins. A local tmux pane opens on the right, using about 38% of the window width. Answers stay in the sidebar and never run as commands.

| Where | Type and press Enter | Result |
| --- | --- | --- |
| Main terminal | `??Explain du -h -d1` | Show the question and answer on the right. Keep focus in the main terminal. |
| Main terminal | `??Give another example` | Continue the conversation in the same pane. |
| Either pane | `??` | Starting in 0.5.15, toggle focus between the main terminal and chat. Open the sidebar if needed without sending a question. |
| Sidebar | `??Explain further` or `Explain further` | Ask a follow-up and keep focus in chat. |
| Sidebar | `/back` | Return to the main terminal and leave chat visible. |
| Either pane | `/close` in chat or `??/close` in the main terminal | Close the sidebar and end the conversation. |

In the main terminal, only `??` at the start of the complete input triggers chat. A leading space, `echo ??` and continuation lines keep normal shell behavior. To scroll in chat, press `Ctrl+b`, release, then press `[`. Press `q` to return. Other viewers of the same terminal can also see the sidebar.

Follow-ups include up to six recent question and answer pairs from this terminal. The service keeps them in memory until the sidebar closes or it detects that all writable clients have detached. Changing the model, endpoint or advanced mode resets the context for future requests. Standard chat excludes screen text. Advanced mode adds redacted visible text from the main pane only and keeps screen snapshots out of chat history. With `custom-json`, the `prompt` string contains `request`, `history` and optional `terminalContext`. The endpoint can return `{"answer":"Your answer"}`.

#### Advanced Copilot

Starting in 0.5.13, select **Terminal Copilot** and **Advanced Copilot** in the same settings panel and save. Advanced mode defaults to off (`ai.advancedCopilotEnabled`). With a build error still on screen, try `//suggest a diagnostic command for the error above`. Review the suggestion and press Enter again to run it.

- Submitting a nonempty request captures the visible text of the current managed tmux pane, including SSH output. Other panes, scrollback and files on disk are excluded. Disabling advanced mode takes effect on the next request.
- The local service filters credentials, masks the model key and applies global and workspace [redaction rules](#redaction) to both your request and the screen. It joins wrapped lines and retains up to 40 recent lines and 8 KiB of redacted screen text. A visible private key delimiter replaces the entire screen text with `[REDACTED]`.
- The model receives a JSON string containing `request` and `terminalContext` as the user message. With `custom-json`, the string goes in `prompt`. The model is instructed to use terminal text only as reference material.
- **Redaction can miss sensitive data.** Displayed file contents, hostnames and paths may reach the selected model. Check your rules first and disable advanced mode when working with sensitive material.

#### Copilot over SSH

With service version 0.5.12 or later, enable Copilot and **create a new terminal**. Connect with `ssh user@host` or `ssh -p 2222 user@host`. At a fresh remote prompt, type `//show disk usage in this directory`. When the local `Copilot>` prompt appears, press Enter to generate a command. Review or edit it and press Enter again to send the confirmed command to SSH.

- Versions 0.5.9 through 0.5.11 used a remote Bash binding. Starting with 0.5.12, the SSH client receives its original arguments. Local Bash Readline handles the request and suggestion, and a local PTY forwards the confirmed command. The local service calls the model. No remote scripts or additional remote tools are required.
- The relay recognizes common primary prompts such as `$ `, `# ` and `% ` from terminal output. Custom prompts, full-screen programs and lines already being edited may prevent detection. **If you do not see `Copilot>`, input goes directly to SSH.** Press Ctrl+C to cancel before submitting the request as a remote command.
- `ssh host command`, `ssh -T`, `ssh -N` and redirected input keep native SSH behavior. Use `command ssh user@host` to bypass the local relay.

### Headless operation

On a machine without a desktop, start `tmux-portfolio serve` in one terminal. In a second terminal, run `tmux-portfolio status` and `tmux-portfolio create . --alias local`. Copy the returned `sessionId`. In these examples, replace angle-bracket placeholders before running each command.

| Task | Command |
| --- | --- |
| Attach in the current terminal | `tmux-portfolio connect <sessionId>` |
| Watch without taking over | `tmux-portfolio connect <sessionId> --readonly` |
| Open GNOME Terminal on a desktop | `tmux-portfolio connect <sessionId> --window` |
| Review a request | `tmux-portfolio review <requestId> --workspace /absolute/project` |
| Revoke one session or disconnect one client | `tmux-portfolio revoke <sessionId>` or `tmux-portfolio disconnect <agentId>` |
| End one session | `tmux-portfolio close <sessionId>` |
| Stop the background service | `tmux-portfolio stop` |

Review, close and stop require an interactive terminal. Read the prompt and enter `yes` or `no`. Review uses the workspace requested by the agent. The optional `--workspace` flag checks that path and prevents approval on a mismatch. Closing the GUI leaves the service running. Stopping the service invalidates grants while managed tmux processes continue to run.

## Settings

![Settings shows service versions and restart, the MCP endpoint, agent controls, language, themes and AI review](preview/settings-en.png)

- **Background service** shows the desktop, service and admin protocol versions. Click **Restart background service** to review the terminal and agent counts before confirming.
- **Agent connection** contains **Install Skill**, **Copy prompt** and **Copy MCP URL**. The copied prompt uses the current language and endpoint. Copy it again after changing the port.
- **Appearance** offers **Dark**, **Light**, **Retro XP** and **macOS**. The language and theme change immediately. Terminal colors, command text, file paths and saved rule values stay as they are.
- **AI review API** lets you test a model, customize review by connection and monitor pending work. See [AI review](#ai-review).
- **Settings file** shows the actual file used by the running service. The CLI reports the same path in `status` under `configPath`.

### Service upgrades and restarts

Open the desktop app after installing an update. At startup it checks the service version, admin protocol and required capabilities, including MCP, tmux session recovery, guarded restart and S-RPC discovery on Linux. Run `tmux-portfolio status` to inspect `serviceVersion`, `protocolVersion` and `capabilities`. Each service instance has a new `serviceId`.

- **Idle service**. The desktop automatically replaces an older service or one missing required capabilities with the installed executable and reports the result. Idle means no managed terminals, registered agents, pending approvals or active transfers.
- **Active sessions**. A mismatch warning stays visible. Keep working or select **Restart safely…** to review the impact and confirm. **Settings → Background service → Restart background service** also works when versions match. Resolve pending requests and wait for file transfers to finish first.
- **Unreported version**. For recognized older releases such as 0.4.0, the desktop rechecks activity just before stopping the service. Starting with 0.5.0 the service checks activity and stops accepting work in one operation. If the service or protocol is newer, update the desktop app.

A restart keeps the MCP URL and configuration file and verifies registered tmux terminals. Terminal processes continue running. Agent connections and grants expire. To request access again, reconnect and call `shell.attach` with the original `sessionId`, `recover: true` and a `purpose`. AI review credentials supplied only through environment variables come from the desktop launch environment.

### Configuration and upgrades

The service writes `tmux-portfolio.json` beside its executable. A different shell working directory does not change this location.

| Launch method | Default location |
| --- | --- |
| `cargo run --locked` | `target/debug/tmux-portfolio.json` |
| Local release build | `target/release/tmux-portfolio.json` |
| Portable archive | `bin/tmux-portfolio.json` inside the extracted directory |
| Read-only installation directory, such as a Debian install | `$XDG_DATA_HOME/tmuxserver/tmux-portfolio.json` or `~/.local/share/tmuxserver/tmux-portfolio.json` |

The `appearance` object holds `language` (`zh` or `en`) and `theme` (`dark`, `light`, `xp` or `macos`). The `policy` object holds workspace policies, review modes, risk scoring, templates, redaction and AI settings. The default `port` is 17300. A successful `tmux-portfolio serve --port 17301` remembers that port. Use `--port 0` for a temporary free port.

When migrating from an unrecognized early tmuxserver version, run the original `tmuxserver stop` command first. On first creation, the service imports the previous SQLite policy and the old `language` and `theme` files. Existing JSON takes precedence. Install the renamed `tmux-portfolio` Skill for your agent.

Stop the service before editing the JSON, then restart it. An invalid file stops startup and remains intact. Run `tmux-portfolio serve` in a terminal to locate the error. The file is private to the owner (mode `0600`) and contains literal redaction keywords. Keep it out of version control. Copy it with the executable if you move a portable installation.

## Connect an agent

### Install the Skill

Open **Settings → Install Skill**. Select a target. The installer creates the subdirectory, skips identical content and asks before overwriting a different file. It writes the current local URL into the bundled instructions.

![Install Skill lets you select Claude, Codex, the alternate Codex location or a custom directory](preview/install-en.png)

| Target | Default destination |
| --- | --- |
| Claude Code | `~/.claude/skills/tmux-portfolio/SKILL.md` |
| Codex | `~/.agents/skills/tmux-portfolio/SKILL.md` |
| Alternate Codex directory | Check the alternate option for `~/.codex/skills/tmux-portfolio/SKILL.md` |
| Custom directory | Choose a parent like `~/projects/demo/.claude/skills`. The installer appends `tmux-portfolio/SKILL.md`. |

Absolute `CLAUDE_CONFIG_DIR` and `CODEX_HOME` values override the Claude and alternate Codex roots respectively. You can type the directory if Zenity is unavailable.

### Register the local MCP endpoint

1. Click **Copy MCP URL**. In the client's MCP settings, add a server named `tmux-portfolio`. Choose stateful Streamable HTTP and paste the full URL. The default is `http://127.0.0.1:17300/api/mcp`. Access uses local approval without a login or key.
2. Reload the client or start a session that has loaded the Skill. Ask it to call `relay.help` with `{}`. The tool list confirms that the connection works. Installing the Skill alone does not register a server or grant terminal access.
3. Use **Copy prompt** to request a dedicated terminal, or follow the named example below. Choose one method to avoid duplicate requests.

## Walkthrough

### Review creation

Replace `/work/demo` with the absolute path of your practice directory before sending this message. Run `pwd -P` in that directory to find it.

> Use the tmux-portfolio Skill. Call shell.open once with {"alias":"build","workspace":"/work/demo","purpose":"Run the demo tests","reuse":false}. Keep the same logical MCP session and poll relay.status with the returned requestId. After approval, verify ownership with shell.list_sessions, report the ID, alias and workspace, and wait before running commands.

![Approvals shows the purpose, selected workspace, creation parameters and time left](preview/open-en.png)

Open **Approvals**. Check the tool, purpose, client, workspace and countdown. Client names are self-reported. Verify the path on the card matches your practice directory. Reject an unexpected path and explain why.

Click **Approve and create Bash** inside the request card. The `critical 100` rating on a creation request indicates critical risk. You approve requests by default. An enabled AI reviewer can also decide them. The default deadline is 120 seconds. Check the new agent card in **Terminals** against the agent's report.

### Review one command

> Run only pwd in the approved build session to check the working directory. Read the terminal and report the directory you see.

![The shell.exec request shows the exact command, purpose and destination session](preview/exec-en.png)

In the default manual mode, check `sessionId`, `purpose` and the full `command`. If it contains just `pwd`, click **Approve once**. Check that the agent reads the absolute path of your practice directory from the terminal. If the proposed command differs, enter a reason and click **Reject**. The agent should stop there.

```mermaid
sequenceDiagram
    participant A as Agent
    participant S as tmux portfolio
    participant U as Local operator
    A->>S: shell.open (purpose, workspace)
    S-->>A: pending + requestId
    U->>S: Verify the requested workspace and approve creation
    A->>S: relay.status for the creation request
    S-->>A: approved + sessionId
    A->>S: shell.exec pwd in that session
    U->>S: Review and approve the command
    A->>S: relay.status for the command request
    S-->>A: approved
    A->>S: shell.capture
    S-->>A: terminal snapshot
```

### Take over or revoke access

| Goal | Control | What happens |
| --- | --- | --- |
| Follow progress | **Watch** | The agent keeps control. |
| Answer an interactive prompt | **Connect** | Agent writes pause and pending actions are cancelled. Input resumes after the last writer detaches. A command already sent to Bash can continue. |
| Revoke one grant | **Revoke** on that terminal | Jobs survive. Reassignment needs approval. |
| Revoke every grant for a connection | **Agents → Disconnect** | That connection loses access to all its sessions. Jobs survive. |
| Stop the job and end the terminal | **End session**, then confirm | The terminal and its jobs end. |

![Agents lists each client and its connection ID next to the Disconnect button](preview/agents-en.png)

## MCP tools

The client initializes the connection and sends `notifications/initialized`. Keep the assigned `Mcp-Session-Id` private and use a new JSON-RPC ID per call. Each agent needs its own logical connection. A temporary TCP disconnect can leave that logical session intact.

The following table covers the 24 tools. For live schemas and examples call `relay.help` with `{"tool":"shell.exec"}`. The server also accepts `{"topic":"approval"}`, `{"topic":"terminal"}`, `{"topic":"files"}`, `{"topic":"errors"}` or `{"error":"SESSION_EXCLUSIVE"}`. Pass one selector at a time. The built-in guide and some diagnostic text are in Chinese.

| Tools | Use |
| --- | --- |
| `relay.help`, `relay.status`, `relay.history` | Read instructions, inspect admission or a request, and retrieve this connection's history. |
| `relay.targets`, `relay.templates`, `relay.redaction` | Discover approved workspaces, active exemptions and available redaction labels. |
| `shell.open`, `shell.list_sessions`, `shell.attach`, `shell.close` | Request a terminal, verify ownership, reconnect or end an owned session. |
| `shell.exec`, `shell.send`, `shell.raw`, `shell.signal` | Submit a command, send input, switch raw mode or request a signal. |
| `shell.capture`, `shell.recv` | Read a snapshot of up to 100 lines without moving the cursor, or consume complete lines. |
| `fs.list`, `fs.stat`, `fs.get`, `fs.put`, `fs.mkdir`, `fs.rm` | Inspect and modify workspace files. |
| `fs.upload`, `fs.download` | Transfer binary data in chunks after explicit approval. |

### Follow a request

Every `shell.open` requires a purpose and a canonical absolute workspace path. By default, reuse only matches terminals on the same connection and in the requested workspace. A supplied alias must also match. Use `reuse:false` to request a new terminal. Replace the example path and IDs with your own values.

| Tool | Arguments | Expected next step |
| --- | --- | --- |
| `shell.open` | `{"alias":"build","workspace":"/work/demo","purpose":"Run the demo tests","reuse":false}` | Record the creation request ID. |
| `relay.status` | `{"requestId":"R-OPEN"}` | Wait for `approved`, then record the `sessionId`. |
| `shell.exec` | `{"sessionId":"S-BUILD","purpose":"Check the working directory","command":"pwd"}` | Record the request ID if pending. |
| `relay.status` | `{"requestId":"R-EXEC"}` | Poll only while pending. Stop on approval. |
| `shell.capture` | `{"sessionId":"S-BUILD","lines":20}` | Read the directory and prompt on the screen. |

- Poll the original request every second or two while `pending`. Use `cancel:true` to cancel a pending request. The `approved` receipt confirms that tmux received the input.
- Read the screen with `shell.capture` or consume new complete lines with `shell.recv`. The latter accepts `waitMs` up to 60,000 milliseconds. Use the output and prompt to judge progress. Check which program is accepting input before sending another command.
- For a denial, expiry, revocation, cancellation, takeover, policy change or failure, stop and check what happened before proposing another action.
- To resume an owned session, pass the ID or alias to `shell.attach`. After loss of the logical connection, revocation or service restart, request reassignment with `{"sessionId":"S-BUILD","recover":true,"purpose":"Continue the tests"}`. You or the configured AI reviewer can approve it. Personal sessions stay personal.
- Normal `shell.send` buffers input until a newline. Raw mode uses `shell.raw` with `on:true` and a purpose. Use `on:false` to leave it. Raw input can interact with a program whose command boundaries are unclear. `SIGINT` interrupts, `EOF` ends input, and `SIGTERM` or `SIGHUP` end the session.

## File transfers

Use paths relative to the approved workspace. File tools reject traversal, symlinks and crossings between mounts. Inspect the target with `fs.list` and `fs.stat`. Small reads and writes use `fs.get` and `fs.put` with standard Base64 and a limit of 8 MiB. Reads can redact text. Overwrite and recursive deletion require explicit approval. Recursive deletion can leave partial changes if files change during the operation.

For a byte-exact download, first confirm that the recipient may see the **unredacted file**. Use `fs.download` for all phases.

1. Submit `{"phase":"begin","sessionId":"S-BUILD","path":"build/out","purpose":"Collect the build artifact","streams":2}`. Poll `relay.status` with the request ID. Approval returns a `taskId`.
2. Request `{"phase":"chunk","sessionId":"S-BUILD","taskId":"T","offset":0}`. Use raw byte offsets. Chunks are at most 128 KiB. Use 1–8 streams. Identical retries are allowed within the window.
3. Query `{"phase":"status","sessionId":"S-BUILD","taskId":"T"}`. Resume from the contiguous `offset` and check received `ranges`. Verify SHA-256 at completion. Use `phase:"abort"` to cancel.

For uploads use `fs.upload` throughout. Include `size` and the original file's hexadecimal `sha256` at the start, then `contentBase64` for each chunk. The server verifies the upload before committing it. After five idle minutes, revocation, a policy change or service restart, the task can no longer be resumed.

## Redaction

1. Go to **Policies → Redaction → Add item**. Enter `db.demo.invalid` as the keyword, `DB_HOST` as the label, select **Literal** and leave the rule enabled. A blank rule workspace makes the rule global.
2. Paste `host=db.demo.invalid backup=db.demo.invalid` into the preview field and click **Preview redaction**. A blank preview workspace uses the workspace at the top.
3. Check for two replacements and the output `host=«DB_HOST» backup=«DB_HOST»`. For zero matches check the scope, case sensitivity, whole-word setting and enabled state.
4. Click **Clear preview**. Check for active requests and transfers before choosing **Validate and save policy** and confirming. **Saving policy cancels pending requests and transfers.**

![The local preview replaces both occurrences of the sample hostname with the DB_HOST label](preview/redaction-en.png)

Preview runs enabled draft rules in the window without executing a command, contacting a model or saving the sample. The GUI displays keywords in plain text. Agents can discover labels and refer to a literal value using `«DB_HOST»`. A regular expression can match many originals, so use literal rules for reversible substitutions.

## Policies

![The Service tab shows saved-policy simulation, review settings and controls for saving drafts](preview/policy-en.png)

Type `pwd` into **Simulate saved policy** and click **Evaluate only**. Inspect `decision`, `level` and `reasons`. The simulator checks the last saved policy. Redaction preview uses the draft.

- **Service** starts in manual mode. Assisted mode (`semi`) allows eligible low-risk or allowlisted actions. Automatic mode (`auto`) permits eligible non-critical actions. Built-in hard blocks still apply. New sessions always require approval, which an enabled AI reviewer can provide.
- **Scoring**, **Risk & lists** and **Templates** control thresholds, matching rules and reusable actions. Built-in risk rules are active by default. Import them to edit. The low-risk allowlist is a separate import. Match types include exact text, prefixes and Rust regular expressions.
- **Workspace** can override review mode and set `deniedTools`. Defaults allow eight sessions, 120 seconds for a decision and no idle reaping. An enabled idle timeout applies to idle agent terminals without clients or active jobs. Output recording starts enabled.
- `directSendMode` defaults to `require`. Only explicitly enabled direct-input templates can exempt matching raw input. Transfer review accepts `require` or `deny`. Optional reuse of recent approvals starts disabled. When enabled, its default window is five minutes for the same eligible command in the same session.

Export a private copy of the policy before experimenting. `configure` imports only the policy object, while the full settings file also contains appearance and port.

```bash
tmux-portfolio config --out policy.json
tmux-portfolio configure policy.json --check
tmux-portfolio configure policy.json
tmux-portfolio simulate 'pwd' --workspace .
```

## AI review

![AI review settings with model endpoint, API key, test action, per-agent settings and live queue](preview/api-en.png)

1. Open **Settings → AI review API → Configure API** and select a model service.
   - For **External HTTPS**, enter the provider’s full request URL and model ID. An OpenAI Chat Completions endpoint might look like `https://review.example.com/v1/chat/completions`. Replace the example host and path, then check the destination displayed in the form. The client verifies the certificate and hostname and does not follow redirects.
   - For **Local**, use HTTPS or connect over HTTP to `127.0.0.1`, `localhost` or `[::1]`.
   - Choose the format your service accepts from `openai-chat`, `anthropic-messages` and `custom-json`.
2. Enter a **Model API key** if needed. Editing the URL clears any unsaved key. If the previous endpoint has a saved key, enter the new key or select **Clear saved key**. OpenAI and custom requests use Bearer authentication. Anthropic uses `x-api-key`. A blank model field uses `AI_REVIEW_MODEL` from the service environment. Keep credentials out of URLs, model names and instructions.
3. Expand **Review instructions, timeout and retries**. For example, ask the model to approve only read-only checks relevant to the task. Set history to 0 to omit previous commands. Choose **Test current settings** before saving or enabling. The test sends a sample command without executing it. The result updates automatically with HTTP status, elapsed time and decision. If the endpoint responds without a usable decision, check the format and ask for JSON such as `{"decision":"reject","reason":"Purpose is unclear"}`.
4. Select **AI auto-review**, then **Save AI settings** and confirm. Current AI reviews return to manual review. New requests use the saved settings. Under **Per-agent review**, disable AI for a connection or replace the global instructions. Leave instructions blank to inherit them. Overrides expire on disconnect. A new connection with the same name inherits the global settings.
5. Expand **Live review queue** to see the tool, action, purpose, risk and attempts. Manual decisions take priority. Late results cannot authorize expired requests or revoked sessions. Open **AI review history** and filter by terminal, risk level or a value such as `approve`, `reject` or `ai_error`. Expand an event for details.
6. Timeouts, connection failures and invalid decisions trigger retries. Repeated failures pause AI review for the affected connection. Check the error, test the endpoint and use **Circuit status** to reset one or all connections. Requests already returned to manual review still require your decision.

**Review scope**. AI review starts disabled. When enabled, a local model or external HTTPS service can approve or reject any pending request. This includes terminal creation and recovery, critical commands, raw mode, input, signals, file reads and writes, overwrites, recursive deletion and chunked transfers. Blocklists and policy denials take priority. Actions already allowed by policy skip review. An approved download gives the agent the original bytes. Specify permitted workspaces and files in your review instructions.

**Data sent to the model**. The endpoint receives your instructions, tool name, filtered action, purpose, risk and relevant options. Terminal access requests include the workspace and alias without history. File requests include the workspace, path and options such as overwrite and recursive deletion. History is limited to this connection and terminal and excludes blocked requests. Auto-review excludes file contents and terminal output. Verify redaction rules before selecting a trusted remote provider.

**Keys and migration**. Saved credentials use AES-256-GCM. The JSON file holds `modelApiKeyEncrypted` and the private data directory holds `ai-review.key`. Enter a new key or select **Clear saved key** when changing endpoints. When no key is saved, the service can use `AI_REVIEW_API_KEY` for the endpoint configured at startup. Clear the saved key before moving your settings to another device and re-enter it there. If a missing decryption file prevents startup, remove the `modelApiKeyEncrypted` field with the service stopped, then restart and enter the key again. Existing `tmux-profolio.json` files remain active when the new filename is absent in the same directory.

Use `tmux-portfolio ai status` to inspect the queue, `tmux-portfolio ai test` to test the saved endpoint and `tmux-portfolio ai reset` to reset all circuits.

## History

![Overview displays active sessions, decisions, risk distribution and recent commands](preview/overview-en.png)

Use **Overview** to refresh metrics and verify a database backup. Open **History & export**, select **Command**, filter by terminal ID and `pwd`, then expand the matching entry. Enter an unused `.json` or `.csv` path to export matches. Enter a terminal ID to export its timeline.

![Search and export controls above the demo command history](preview/history-en.png)

```bash
tmux-portfolio stats
tmux-portfolio health
tmux-portfolio query commands --search pwd --out commands.csv
tmux-portfolio query audit --out audit.json
tmux-portfolio query sessions --status closed
tmux-portfolio query ai
tmux-portfolio backup
```

`tmux-portfolio recording <sessionId> --out timeline.json` exports a timeline. `query frames --session-id <sessionId>` retrieves recorded lines. Exports require new paths. Inspect paths, command arguments, terminal echoes and raw output before sharing any file. Purging a closed session deletes its history.

### Local data and permissions

Bash runs with your operating system account's permissions. The workspace boundary applies to file tools. A shell command can read elsewhere or contact external services, so check the full script and its inputs before approving it. A process running as the same user can access the local management socket. Redaction rules can miss sensitive data.

Session registration, policy snapshots and history live in `$XDG_DATA_HOME/tmuxserver/state.sqlite3`, normally under `~/.local/share`. The admin socket uses `$XDG_RUNTIME_DIR/tmuxserver/admin.sock` or the private data directory's `run` subdirectory. On restart the service checks registered tmux identities. Grants live only in memory. A reboot or a terminated tmux server ends its running processes.

## Troubleshooting

| Symptom | Next step |
| --- | --- |
| Window fails to start | Run `tmux-portfolio serve` in a terminal for diagnostics. Check the display, tmux, port and JSON. Update the desktop app if the service is newer. |
| Skill installed but tools missing | Check the client's full MCP URL and transport, reload it and try `relay.help`. For HTTP 403 check the local Host and Origin. |
| Request expires or appears twice | Poll the original request ID on the same logical connection. Confirm the task is still needed before requesting it again. |
| `SESSION_EXCLUSIVE` | Wait for the last writable client to detach. Use **Watch** for observation. |
| `NOT_OWNED` or `REVOKED` | Check the session owner. Request recovery of an agent session with `shell.attach` and `recover:true`. |
| No output after approval | Use `shell.capture` to check for prompts without a newline. If input is needed, respond with `shell.send`. Avoid resubmitting the command. |
| `INVALID_WORKSPACE` or missing `workspace` | Supply the actual absolute project directory in `shell.open`. Avoid `target`, `~` and relative paths. Reinstall older Skills from Settings and reload the agent. |
| `INVALID_PATH` | Use a relative path within the approved workspace and check permissions, symlinks and mounts. |
| Missing Chinese glyphs or directory picker | Install `fonts-noto-cjk` or `zenity` and reopen the window. You can also enter an absolute path manually. |

## Build and verify

```bash
cargo fmt --check
cargo check --locked --all-targets
cargo test --locked
cargo test --locked --test service -- --ignored
cargo test --locked --test desktop -- --ignored
cargo run --locked --example package
(cd release && sha256sum -c SHA256SUMS)
```

Integration tests use temporary directories, private tmux instances, local sockets and ephemeral ports. The TTY test uses `script` from util-linux. Desktop tests need Xvfb, xwininfo, dbus-run-session and GNOME Terminal. Packaging uses cached Rust dependencies, tar and dpkg-deb. The [tmux-mcp-rs source notes](vendor/tmux-mcp/README.md) and [MIT license](vendor/tmux-mcp/LICENSE) accompany both package formats.
