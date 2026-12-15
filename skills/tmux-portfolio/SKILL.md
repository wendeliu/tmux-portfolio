---
name: tmux-portfolio
description: 使用本机 tmux portfolio MCP 申请或恢复经批准的 tmux 终端、执行命令、读取输出和传输工作区文件。用户指定 tmux-portfolio、要求通过该服务操作终端或处理其审批与错误时使用。
---

# tmux portfolio

通过已配置的 tmux portfolio MCP 工具工作。安装时的本机地址为 `http://127.0.0.1:17300/api/mcp`，以管理窗口当前显示的地址为准。如果没有可用连接，说明需要启动服务并在客户端添加此 Streamable HTTP 地址，无需 API Key。不要用本机管理接口替代 Agent 调用。

- 初次使用或不确定参数时调用 `relay.help`，传入 `{}` 获取目录，`{"tool":"shell.exec"}` 查看当前参数和示例，`{"topic":"files"}` 查看传输流程。工具名可能带客户端添加的服务前缀。
- 先查询 `relay.status`，已有授权时用 `shell.list_sessions` 核对目标。每次调用 `shell.open` 必须提供 `purpose` 和 `workspace`，例如 `{"purpose":"检查项目","workspace":"/work/demo","reuse":false}`。把示例路径替换为服务器上当前项目目录的规范绝对路径。路径不明时先询问用户，避免猜测目录。默认仅复用本连接在同一工作区的终端，独立新建用 `reuse:false`。需要重新授权时用 `shell.attach`，传原 sessionId、recover=true 和 purpose。等待审批结果。启用 AI 审核后，所有待批请求都可由模型审批，黑名单命中会直接拒绝。
- 只有 `pending` 时才用同一 MCP 连接和服务返回的 requestId 查询 `relay.status`。收到 `approved` 后停止轮询审批。被拒绝或授权撤销后停止操作。
- `shell.exec` 传 sessionId、command、purpose。批准后，命令和回车直接送到 tmux。用 `shell.capture` 看当前屏幕和提示符，或用 `shell.recv` 读取新增整行，自行判断进度和结果。不要凭审批通过、命令回显或一段时间没有输出推断成功。确认终端已准备好再提交下一条命令。遇到交互提示时用 `shell.send` 回答。人工接管时暂停写入，保留仍需使用的终端。
- 文件操作限获批工作区。传输时使用 taskId，用原工具查询进度，完成后核对校验和。使用 `relay.redaction` 提供的标签引用敏感值。
- 失败时查看 message 和 solution，或用 `relay.help` 传 `{"error":"SESSION_EXCLUSIVE"}` 查询对应错误码。核对已发生的操作后再决定是否重试。
