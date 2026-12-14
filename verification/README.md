# 融合前验证记录

验证日期为 2026-12-14。环境为 Linux x64、tmux 3.4、Bash、Cargo 1.100.1 和 Node.js 26.13.1。以下结果仅覆盖源项目与隔离测试，没有启动原服务、访问真实数据库或发布 Electron 安装包。

## 源码基线

- `mcpserver` 参考提交为 `7aa6bba60951bb2b5b4f949ecae7360fda7ba5df`。工具数按实际注册函数统计，README 中的 20 已与工作树不同。
- `tmux-mcp` 的 Cargo 版本为 0.6.0，本地仓库尚无提交。工作树包含未跟踪的 `managed_terminals.rs`、`terminal_admin.rs` 等实现，直接下载同名版本或仅复制 Git 索引会遗漏能力。实施前要固定完整工作树和许可文件。

| Rust 源文件 | 本次 SHA-256 |
|---|---|
| `src/managed_terminals.rs` | `21518ddd50a6d581e6b0590f1356ba985acd1cdc8dc4603e7dcd3e7adc0c53ed` |
| `src/commands.rs` | `a2fd05e1084c9241a0a9a155cf14ca181666c53e6db815ee696e789384e76a4e` |
| `src/tmux.rs` | `a889fb1fc552f6705003f5a23ac1a652d02c43b7f3d63b71e74a8238bac0fcb1` |

## 真实 tmux 验证

在同时含有 `mcpserver/`、`tmux-mcp/`、`tmuxserver/` 的工作区执行。需要可用的 Cargo、系统 Bash、tmux 和本地 Unix socket 权限。下列离线方式要求 Cargo 依赖已缓存。

```bash
CARGO_NET_OFFLINE=true tmuxserver/verification/verify.sh
```

[脚本](verify.sh) 只复制 Rust 源码、清单和锁文件到临时目录编译，用最小环境运行[集成测试](managed.rs)。测试使用两个新建的独立 tmux 实例和固定指令，结束时调用管理器 shutdown 并检查注册表。默认临时编译目录随脚本清理。

| 项目 | 观察结果 |
|---|---|
| 隔离与配额 | 不同 terminalId、不同 socket，但两个首 pane 都为 `%0`。测试配额设为 2，第三次创建被拒。 |
| 输出与重连 | 控制模式收到 `%output` 的实际命令输出。退出控制客户端后，原 socket、tmux session 和变量仍可用。第二个终端读不到第一个的变量。 |
| 退出码与回滚区 | CommandTracker 区分 0 和 1，capture-pane 可读取先前输出。 |
| 多行执行 | 直接传换行被原跟踪器拒绝。用临时文件和 `builtin source` 运行包含 heredoc、cd、export、false 的样例，返回 1，下一条命令确认目录和变量保留。 |
| 精确关闭 | 关闭 A 后，原 socket 消失且不可重连，B 仍能成功执行。最终注册表为空。 |

以上同属 1 个集成测试，结果为 1 通过、0 失败。尚需在产品中实现控制协议完整解码、包装行过滤、输出脱密、命令取消、文件生命周期和故障恢复。样例只检查正常情况下的固定输入，不接受外部命令。

## MCP 基线与回归

在原项目已安装开发依赖的情况下，从工作区执行以下 Bash 命令。前一个基线程序仅转译指定函数，后续测试使用隔离的数据库和传输替身，不等于完整 HTTP 联调。

```bash
cd mcpserver
node src/lib/relay/testing/baseline.cjs
for suite in src/lib/relay/pty/{capture-tail,state-exclusivity,core-exec,core-actions,io-lifecycle}.test.cjs \
             src/lib/relay/{redaction,session-manager}.test.cjs \
             src/lib/web-terminal-{auth,guard,session,create,effects}.test.cjs
do
  node "$suite" || exit 1
done
```

| 测试组 | 通过 / 总数 |
|---|---:|
| 注册函数、purpose 和错误封装，实测 114 项导出、25 个工具 | 2 / 2 |
| PTY 的 capture-tail、state-exclusivity、core-exec、core-actions、io-lifecycle | 85 / 85 |
| redaction、session-manager | 14 / 14 |
| Web 终端 auth、guard、session、create | 184 / 184 |
| Web 终端 effects | 293 / 296 |

**已有 3 项失败。** `src/lib/web-terminal-effects.test.cjs` 的共享 FIFO 用例分别在 ready、drain、fallback 条件下期待 Web A、MCP 和 Web B 依序进入队列。当前 `sendSession` 在 Web A 开始输入时已经设置 `operatorInputAt`，MCP 调用进入队列前得到 `SESSION_EXCLUSIVE`。这是融合前复现的行为。

建议在新项目将两个目标分开测试。第一组验证独占期间 Agent 被拒且没有字节送入 tmux。第二组使用可控时间将独占窗口推进至到期，再检查 FIFO、撤权与请求身份。另测 Agent 排队或等待审批期间发生人工接管，确保下发前再次拒绝。保留原始失败记录，禁止通过关闭独占控制让测试过关。
