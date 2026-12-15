---
name: tmux-portfolio
description: 使用本机 tmux portfolio MCP 申请或恢复经人工批准的 tmux 终端、执行命令、读取输出和传输工作区文件。用户指定 tmux-portfolio、要求通过该服务操作终端或处理其审批与错误时使用。
---

# tmux portfolio

通过已配置的 tmux portfolio MCP 工具工作。安装时的本机地址为 `http://127.0.0.1:17300/api/mcp`，以管理窗口当前显示的地址为准。如果没有可用连接，说明需要启动服务并在客户端添加此 Streamable HTTP 地址，无需 API Key。不要用本机管理接口替代 Agent 调用。

- 初次使用或不确定参数时调用 `relay.help`，传入 `{}` 获取目录，`{"tool":"shell.exec"}` 查看当前参数和示例，`{"topic":"files"}` 查看传输流程。工具名可能带客户端添加的服务前缀。
- 先查询 `relay.status`，已有授权时用 `shell.list_sessions` 核对目标。需要新终端时提交 `shell.open`，说明 purpose，可指定绝对路径 workspace，或留给用户选择。独立新建用 `reuse:false`。需要重新授权时用 `shell.attach`，传原 sessionId、recover=true 和 purpose。等待本机用户批准。
- 在同一 MCP 逻辑连接上用服务返回的 requestId 查询 `relay.status`。pending、queued、running 时等待并适度轮询，避免重复提交。approved 后使用 sessionId 定位终端。被拒绝或授权撤销后停止操作。
- `shell.exec` 需要 sessionId、command、purpose。检查 exitCode、output 和 truncated。timeout 且 stillRunning=true 时继续查询原请求。人工接管时暂停写入，`shell.capture` 可只读查看快照。保留用户仍在使用的终端。
- 文件操作限获批工作区。传输时使用 taskId，用原工具查询进度，完成后核对校验和。使用 `relay.redaction` 提供的标签引用敏感值。
- 失败时查看 message 和 solution，或用 `relay.help` 传 `{"error":"SESSION_EXCLUSIVE"}` 查询对应错误码。核对已发生的操作后再决定是否重试。
