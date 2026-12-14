//! Process stubs for unit tests that must not call a real tmux or ssh binary.
//!
//! Installs temporary `tmux` and `ssh` scripts on `PATH` and restores env on drop.
//! Responses are driven by `TMUX_STUB_*` environment variables.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use tempfile::TempDir;

static ENV_LOCK: Mutex<()> = Mutex::new(());

const TMUX_STUB_SCRIPT: &str = r#"#!/bin/sh
socket=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    -N) shift ;;
    -S) socket="$2"; shift 2 ;;
    -f)
      # Only managed calls disable user configuration; preserve legacy parsing.
      if [ -n "${TMUX_STUB_MANAGED_DIR:-}" ]; then shift 2; else break; fi
      ;;
    *) break ;;
  esac
done

cmd="$1"
shift

if [ -n "${TMUX_STUB_MANAGED_LOG:-}" ]; then
  printf '%s\t%s' "$socket" "$cmd" >> "$TMUX_STUB_MANAGED_LOG"
  for arg in "$@"; do
    printf '\t%s' "$arg" >> "$TMUX_STUB_MANAGED_LOG"
  done
  printf '\n' >> "$TMUX_STUB_MANAGED_LOG"
fi

if [ "${TMUX_STUB_FORCE_ERROR:-}" = "1" ] || [ "${TMUX_STUB_ERROR_CMD:-}" = "$cmd" ]; then
  echo "${TMUX_STUB_ERROR_MSG:-stub error}" 1>&2
  exit 1
fi

# Explicitly opt in to a tiny independent server model for each socket. The
# ordinary fixture's canned outputs below remain unchanged, including for
# sockets which have never been bootstrapped by a managed-terminal test.
if [ -n "${TMUX_STUB_MANAGED_DIR:-}" ] && [ -n "$socket" ]; then
  state="${TMUX_STUB_MANAGED_DIR}${socket}"
  if [ "$cmd" = "new-session" ]; then
    name=""
    cwd="/tmp"
    while [ "$#" -gt 0 ]; do
      case "$1" in
        -s) name="$2"; shift 2 ;;
        -c) cwd="$2"; shift 2 ;;
        *) shift ;;
      esac
    done
    mkdir -p "$state"
    printf '%s' "$name" > "$state/session"
    printf '%s' "$cwd" > "$state/cwd"
    printf '%s' '0' > "$state/next-pane"
    printf '%s' '0' > "$state/client-count"
    : > "$state/clients"
    printf '%s\n' '%0' > "$state/panes"
    : > "$state/active"
    rm -f "$state/attached"
    printf '$0\t%s\t0\t1' "$name"
    exit 0
  fi
  if [ -d "$state" ]; then
    if [ ! -f "$state/active" ]; then
      printf 'no server running on %s\n' "$socket" 1>&2
      exit 1
    fi
    name=$(cat "$state/session")
    cwd=$(cat "$state/cwd")
    attached=0
    if [ -f "$state/attached" ]; then attached=1; fi
    case "$cmd" in
      list-sessions)
        printf '$0\t%s\t%s\t1' "$name" "$attached"
        exit 0
        ;;
      list-windows)
        printf '@0\tmanaged-window\t1'
        exit 0
        ;;
      list-panes)
        while IFS= read -r pane; do
          printf '%s\tmanaged-pane\t1\n' "$pane"
        done < "$state/panes"
        exit 0
        ;;
      list-clients)
        if [ "$attached" = "1" ]; then
          cat "$state/clients"
        fi
        exit 0
        ;;
      display-message)
        target='%0'
        format=""
        while [ "$#" -gt 0 ]; do
          case "$1" in
            -t) target="$2"; shift 2 ;;
            *) format="$1"; shift ;;
          esac
        done
        case "$format" in
          *#{window_layout}*)
            printf '@0\tmanaged-window\t$0\t1\tlayout\t1\t80\t24\t0\t%%0'
            ;;
          *#{pane_current_path}*)
            if [ "${TMUX_STUB_PANE_INFO_OUTPUT+x}" = "x" ]; then
              printf '%b' "$TMUX_STUB_PANE_INFO_OUTPUT"
            else
              printf '%s\t@0\t$0\t1\tmanaged-pane\t%s\tbash\t80\t24\t1234\t0' "$target" "$cwd"
            fi
            ;;
          *) printf '$0\t%s\t%s\t1' "$name" "$attached" ;;
        esac
        exit 0
        ;;
      split-window)
        next=$(cat "$state/next-pane")
        next=$((next+1))
        printf '%s' "$next" > "$state/next-pane"
        printf '%%%s\n' "$next" >> "$state/panes"
        printf '%%%s\tmanaged-pane\t1\t@0' "$next"
        exit 0
        ;;
      attach-session)
        next=$(cat "$state/client-count")
        next=$((next+1))
        printf '%s' "$next" > "$state/client-count"
        printf '/dev/pts/managed-%s\tmanaged-client-%s\t%s\t%s\t1\n' "$next" "$next" "$name" "$((123+next))" >> "$state/clients"
        : > "$state/attached"
        exit 0
        ;;
      kill-server)
        if [ -n "${TMUX_STUB_MANAGED_KILL_STARTED:-}" ]; then
          : > "$TMUX_STUB_MANAGED_KILL_STARTED"
        fi
        if [ -n "${TMUX_STUB_MANAGED_KILL_RELEASE:-}" ]; then
          while [ ! -e "$TMUX_STUB_MANAGED_KILL_RELEASE" ]; do sleep 0.01; done
        fi
        rm -f "$state/active" "$state/attached" "$state/clients"
        exit 0
        ;;
    esac
  fi
fi

case "$cmd" in
  socket-test)
    if [ -z "$socket" ]; then
      echo "missing socket" 1>&2
      exit 1
    fi
    printf "%s" "$socket"
    ;;
  ssh-test)
    if [ "${TMUX_STUB_SSH_SEEN:-}" = "1" ]; then
      printf "%s" "via-ssh"
    else
      echo "missing ssh" 1>&2
      exit 1
    fi
    ;;
  list-sessions)
    printf '%b' "${TMUX_STUB_LIST_SESSIONS:-%1\talpha\t1\t2\n%2\tbeta\t0\t1}"
    ;;
  list-windows)
    printf '%b' "${TMUX_STUB_LIST_WINDOWS:-@1\tfirst\t1\n@2\tsecond\t0}"
    ;;
  list-panes)
    printf '%b' "${TMUX_STUB_LIST_PANES:-%1\tpane-one\t1\n%2\tpane-two\t0}"
    ;;
  list-clients)
    printf '%b' "${TMUX_STUB_LIST_CLIENTS:-/dev/ttys000\tclient0\talpha\t123\t1}"
    ;;
  list-buffers)
    printf '%b' "${TMUX_STUB_LIST_BUFFERS:-buffer0\t10\t1700000000}"
    ;;
  show-buffer)
    # Side-channel exit buffers use -b tmux-mcp-ec-<secret>
    for arg in "$@"; do
      case "$arg" in
        tmux-mcp-ec-*)
          printf '%s' "${TMUX_STUB_EXIT_CODE:-0}"
          exit 0
          ;;
      esac
    done
    printf '%b' "${TMUX_STUB_SHOW_BUFFER:-stub-buffer}"
    ;;
  wait-for)
    if [ -n "${TMUX_STUB_WAIT_FOR_SLEEP_SECS:-}" ]; then
      sleep "${TMUX_STUB_WAIT_FOR_SLEEP_SECS}"
    fi
    if [ "${TMUX_STUB_WAIT_FOR_FAIL:-}" = "1" ]; then
      echo "${TMUX_STUB_ERROR_MSG:-wait-for failed}" 1>&2
      exit 1
    fi
    ;;
  capture-pane)
    if [ -n "${TMUX_STUB_CAPTURE_LOG:-}" ]; then
      printf '%s\n' "capture-pane $*" >> "$TMUX_STUB_CAPTURE_LOG"
    fi
    if [ -n "${TMUX_STUB_CAPTURE_SLEEP_SECS:-}" ]; then
      sleep "${TMUX_STUB_CAPTURE_SLEEP_SECS}"
    fi
    if [ "${TMUX_STUB_CAPTURE_OUTPUT+x}" = "x" ]; then
      printf '%b' "$TMUX_STUB_CAPTURE_OUTPUT"
    else
      if [ -n "${TMUX_STUB_CAPTURE_COUNT_FILE:-}" ]; then
        count=0
        if [ -f "$TMUX_STUB_CAPTURE_COUNT_FILE" ]; then
          count=$(cat "$TMUX_STUB_CAPTURE_COUNT_FILE" 2>/dev/null || echo 0)
        fi
        if [ -z "$count" ]; then
          count=0
        fi
        count=$((count+1))
        printf '%s' "$count" > "$TMUX_STUB_CAPTURE_COUNT_FILE"
      fi

      if [ -n "${TMUX_STUB_CAPTURE_AFTER:-}" ] && [ -n "${TMUX_STUB_CAPTURE_COUNT_FILE:-}" ]; then
        if [ "$count" -lt "$TMUX_STUB_CAPTURE_AFTER" ]; then
          printf '%b' "${TMUX_STUB_CAPTURE_BEFORE:-}"
        else
          printf '%b' "${TMUX_STUB_CAPTURE_AFTER_OUTPUT:-}"
        fi
      else
        if [ -n "${TMUX_MCP_TEST_COMMAND_ID:-}" ]; then
          printf '%b' "prompt\nTMUX_MCP_START_${TMUX_MCP_TEST_COMMAND_ID}\nstub-output\nTMUX_MCP_DONE_${TMUX_MCP_TEST_COMMAND_ID}_0\n"
        else
          printf '%b' "prompt\nTMUX_MCP_START_default\nstub-output\nTMUX_MCP_DONE_default_0\n"
        fi
      fi
    fi
    ;;
  display-message)
    format=""
    for arg in "$@"; do
      format="$arg"
    done
    case "$format" in
      *#{window_layout}*)
        printf '%b' "${TMUX_STUB_WINDOW_INFO_OUTPUT:-@1\tfirst\t%1\t1\tlayout\t2\t80\t24\t0\t%1}"
        ;;
      *#{pane_current_path}*)
        # Optional deterministic barrier for legacy command-launch/purge races.
        target=""
        previous=""
        for arg in "$@"; do
          if [ "$previous" = "-t" ]; then target="$arg"; fi
          previous="$arg"
        done
        if [ -z "${TMUX_STUB_PANE_INFO_TARGET:-}" ] || [ "$target" = "$TMUX_STUB_PANE_INFO_TARGET" ]; then
          if [ -n "${TMUX_STUB_PANE_INFO_STARTED_FILE:-}" ]; then
            : > "$TMUX_STUB_PANE_INFO_STARTED_FILE"
          fi
          if [ -n "${TMUX_STUB_PANE_INFO_RELEASE_FILE:-}" ]; then
            while [ ! -e "$TMUX_STUB_PANE_INFO_RELEASE_FILE" ]; do
              sleep 0.01
            done
          fi
        fi
        printf '%b' "${TMUX_STUB_PANE_INFO_OUTPUT:-%1\t@1\t%1\t1\tpane-one\t/tmp\tbash\t80\t24\t1234\t0}"
        ;;
      *)
        printf '%b' "${TMUX_STUB_CURRENT_SESSION_OUTPUT:-%1\talpha\t1\t2}"
        ;;
    esac
    ;;
  new-session)
    printf '%b' "${TMUX_STUB_NEW_SESSION_OUTPUT:-%9\tnew-session\t0\t1}"
    ;;
  new-window)
    printf '%b' "${TMUX_STUB_NEW_WINDOW_OUTPUT:-@9\tnew-window\t1}"
    ;;
  split-window)
    printf '%b' "${TMUX_STUB_SPLIT_WINDOW_OUTPUT:-%3\tnew-pane\t1\t@1}"
    ;;
  break-pane)
    printf '%b' "${TMUX_STUB_BREAK_PANE_OUTPUT:-@9\tbroken\t1\t%1}"
    ;;
  send-keys)
    if [ -n "${TMUX_STUB_SEND_KEYS_LOG:-}" ]; then
      printf '%s\n' "send-keys $*" >> "$TMUX_STUB_SEND_KEYS_LOG"
    fi
    ;;
  paste-buffer)
    if [ -n "${TMUX_STUB_PASTE_BUFFER_LOG:-}" ]; then
      printf '%s\n' "paste-buffer $*" >> "$TMUX_STUB_PASTE_BUFFER_LOG"
    fi
    ;;
  delete-buffer)
    if [ -n "${TMUX_STUB_DELETE_BUFFER_LOG:-}" ]; then
      printf '%s\n' "delete-buffer $*" >> "$TMUX_STUB_DELETE_BUFFER_LOG"
    fi
    ;;
  kill-session|kill-window|kill-pane|rename-window|rename-pane|rename-session|move-window|select-pane|select-window|select-layout|join-pane|swap-pane|resize-pane|set-option|detach-client|save-buffer|set-buffer|load-buffer|delete-buffer)
    ;;
  *)
    echo "unknown command: $cmd" 1>&2
    exit 1
    ;;
esac
"#;

const SSH_STUB_SCRIPT: &str = r#"#!/bin/sh
if [ "$#" -lt 2 ]; then
  echo "missing ssh args" 1>&2
  exit 1
fi
remote_command=""
for arg in "$@"; do
  remote_command="$arg"
done
export TMUX_STUB_SSH_SEEN=1
if [ -n "${TMUX_STUB_SSH_LOG:-}" ]; then
  printf '%s\n' "$remote_command" >> "$TMUX_STUB_SSH_LOG"
fi
exec sh -c "$remote_command"
"#;

const TERMINAL_STUB_SCRIPT: &str = r#"#!/bin/sh
if [ -n "${TMUX_STUB_TERMINAL_LOG:-}" ]; then
  printf 'TMUX=%s\nTMUX_PANE=%s\n' "${TMUX-<unset>}" "${TMUX_PANE-<unset>}" >> "$TMUX_STUB_TERMINAL_LOG"
  for arg in "$@"; do
    printf 'arg=%s\n' "$arg" >> "$TMUX_STUB_TERMINAL_LOG"
  done
fi
if [ "${TMUX_STUB_TERMINAL_FAIL:-}" = "1" ]; then
  exit 1
fi
if [ "${TMUX_STUB_TERMINAL_NO_ATTACH:-}" = "1" ]; then
  exit 0
fi
while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do
  shift
done
if [ "$#" -eq 0 ]; then
  exit 1
fi
shift
# The command after -- is the injected fake tmux, never a real GUI process.
exec "$@"
"#;

/// RAII fixture that serializes env mutation and injects stub process binaries.
pub struct TmuxStub {
    _lock: MutexGuard<'static, ()>,
    _dir: TempDir,
    original_vars: Vec<(String, Option<OsString>)>,
}

impl TmuxStub {
    /// Acquire the global env lock, write stubs into a temp dir, and prepend them to `PATH`.
    pub fn new() -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = TempDir::new().expect("create temp dir");
        let script_path = dir.path().join("tmux");
        let ssh_path = dir.path().join("ssh");
        let terminal_path = dir.path().join("gnome-terminal");
        write_executable(&script_path, TMUX_STUB_SCRIPT);
        write_executable(&ssh_path, SSH_STUB_SCRIPT);
        write_executable(&terminal_path, TERMINAL_STUB_SCRIPT);

        let mut stub = Self {
            _lock: lock,
            _dir: dir,
            original_vars: Vec::new(),
        };

        let mut path = OsString::new();
        path.push(stub._dir.path());
        path.push(OsStr::new(":"));
        if let Some(existing) = env::var_os("PATH") {
            path.push(existing);
        }
        stub.set_var("PATH", path);

        stub
    }

    /// Opt in to socket-local managed bootstrap and a fake graphical desktop.
    /// Every variable changed here is restored with the fixture, like `PATH`.
    pub fn enable_managed_mode(&mut self) {
        let state_dir = self._dir.path().join("managed-state");
        fs::create_dir_all(&state_dir).expect("create managed stub state");
        self.set_var("TMUX_STUB_MANAGED_DIR", state_dir);
        self.set_var("TMUX_STUB_MANAGED_LOG", self.managed_log_path());
        self.set_var("TMUX_STUB_TERMINAL_LOG", self.terminal_log_path());
        self.set_var("DISPLAY", ":tmux-mcp-test");
        self.set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/tmux-mcp-test-bus");
        self.remove_var("TMUX_MCP_SSH");
        self.remove_var("TMUX_MCP_SOCKET");
    }

    /// Pinned executable injection for the managed backend; never use real tmux.
    pub fn tmux_path(&self) -> PathBuf {
        self._dir.path().join("tmux")
    }

    /// Fake GNOME launcher which attaches only the injected fake tmux.
    pub fn terminal_path(&self) -> PathBuf {
        self._dir.path().join("gnome-terminal")
    }

    pub fn managed_log_path(&self) -> PathBuf {
        self._dir.path().join("managed.log")
    }

    pub fn terminal_log_path(&self) -> PathBuf {
        self._dir.path().join("terminal.log")
    }

    /// Set an env var, restoring the prior value when this stub is dropped.
    pub fn set_var(&mut self, key: &str, value: impl AsRef<OsStr>) {
        self.record_original(key);
        env::set_var(key, value);
    }

    /// Unset an env var, restoring the prior value when this stub is dropped.
    pub fn remove_var(&mut self, key: &str) {
        self.record_original(key);
        env::remove_var(key);
    }

    fn record_original(&mut self, key: &str) {
        if self.original_vars.iter().any(|(k, _)| k == key) {
            return;
        }
        self.original_vars.push((key.to_string(), env::var_os(key)));
    }
}

impl Drop for TmuxStub {
    fn drop(&mut self) {
        for (key, value) in self.original_vars.drain(..) {
            if let Some(value) = value {
                env::set_var(key, value);
            } else {
                env::remove_var(key);
            }
        }
    }
}

fn write_executable(path: &Path, contents: &str) {
    fs::write(path, contents).expect("write tmux stub");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path).expect("stat stub").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod stub");
    }
}
