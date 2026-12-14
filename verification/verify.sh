#!/usr/bin/env bash
# 在临时目录里编译当前工作树，避免旧二进制和原项目的构建缓存影响结论。
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
stage="$(mktemp -d /tmp/tmuxserver-check-XXXXXXXX)"
trap 'rm -rf -- "$stage"' EXIT

if ! command -v cargo >/dev/null && [[ -x "$HOME/.cargo/bin/cargo" ]]; then
  export PATH="$HOME/.cargo/bin:$PATH"
fi
cp "$root/tmux-mcp/"{Cargo.toml,Cargo.lock} "$stage/"
cp -R "$root/tmux-mcp/src" "$stage/"
mkdir "$stage/tests" "$stage/home"
cp "$here/managed.rs" "$stage/tests/"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$stage/target}"
# 仅向测试程序及其创建的 tmux/Bash 传入最小环境。
cargo test --locked --manifest-path "$stage/Cargo.toml" --test managed \
  --config "target.'cfg(unix)'.runner = ['env', '-i', 'PATH=/usr/bin:/bin', 'LANG=C.UTF-8', 'HOME=$stage/home', 'TMPDIR=$stage']" \
  -- --nocapture
