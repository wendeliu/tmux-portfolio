# 版本管理

每次项目升级都要递增 `Cargo.toml` 中 `tmux-portfolio` 的版本，并同步更新 `Cargo.lock` 中对应的包条目和双语指南里的安装包文件名示例。使用 `cargo build --locked` 验证版本，保留指南中用于说明历史行为的版本号。
