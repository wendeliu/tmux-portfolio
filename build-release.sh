#!/usr/bin/env bash
set -euo pipefail

# 2026-12-22 目的 让项目边界检查使用真实路径。
# 思路 从脚本所在目录取得物理路径，比较时按相同规则解析 Cargo 缓存和编译目录。
root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
cd -- "$root"

if ! command -v cargo >/dev/null && [[ -x "${HOME:-}/.cargo/bin/cargo" ]]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

# 2026-12-22 目的 给现有发布脚本增加单独的 Debian 打包入口。
# 思路 --deb 使用已纳入项目的 Cargo 缓存离线构建，并将编译目录限制在项目内。
# 通过 realpath 检查路径解析后的归属，避免配在项目内的符号链接指向外部。
# 检查通过后交给已有的 Rust 打包器生成 Debian 包和独立校验文件。
# 普通调用继续将原参数交给 cargo build。
if [[ ${1:-} == --deb ]]; then
    if (( $# != 1 )); then
        printf '%s\n' 'Usage: ./build-release.sh --deb' >&2
        exit 2
    fi
    release_cargo="${CARGO_HOME:-$root/target/release-cargo}"
    if ! CARGO_HOME="$(realpath -e -- "$release_cargo")" || [[ ! -d $CARGO_HOME ]]; then
        printf 'Debian packaging requires a prepared Cargo cache in the project: %s\n' "$release_cargo" >&2
        exit 1
    fi
    CARGO_TARGET_DIR="$(realpath -m -- "${CARGO_TARGET_DIR:-$root/target}")"
    for path in "$CARGO_HOME" "$CARGO_TARGET_DIR"; do
        if [[ "$path/" != "$root/"* ]]; then
            printf 'Debian packaging path is outside the project: %s\n' "$path" >&2
            exit 1
        fi
    done
    export CARGO_HOME CARGO_TARGET_DIR
    exec cargo run --locked --offline --release --target x86_64-unknown-linux-gnu --example package -- --deb
fi

exec cargo build --locked --release --bin tmux-portfolio "$@"
