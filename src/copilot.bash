# Only the managed interactive shell loads this file. A continuation prompt
# belongs to the previous logical command even when this physical line starts //.
if (( BASH_VERSINFO[0] < 4 )); then
    printf 'Terminal Copilot requires Bash 4.0 or newer.\n' >&2
    return
fi
__portfolio_generate() {
    @PORTFOLIO@ copilot <<< "$1"
}
@READLINE@

# No global alias or SSH config changes. Redirected invocations stay native.
ssh() {
    if [[ -t 0 && -t 1 && -t 2 && $BASH_SUBSHELL == 0 ]]; then
        @PORTFOLIO@ copilot-ssh -- "$@"
    else
        command ssh "$@"
    fi
}
