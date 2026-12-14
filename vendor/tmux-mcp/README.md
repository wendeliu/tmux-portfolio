# 本地 Rust 库基线

取自工作区 tmux-mcp 0.6.0 的 Rust 工作树。上游使用 MIT 许可，见 [LICENSE](LICENSE)。
保留托管、命令跟踪、tmux 适配器及其依赖和测试。清单只保留库目标，lib.rs 移除了原管理服务的导出。
不构建上游 CLI、stdio 服务、管理发现或 npm 包。连接参数在本项目 src/main.rs 中按 terminal_cli.rs 和 managed_terminals.rs 改写。

在此目录运行 `sha256sum -c SHA256SUMS` 可校验源码。重新同步前应对照 ../../verification/README.md 的三个核心文件哈希，并重跑本项目的真实服务和桌面测试。
