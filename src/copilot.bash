# Only the managed interactive shell loads this file. A continuation prompt
# belongs to the previous logical command even when this physical line starts //.
if (( BASH_VERSINFO[0] < 4 )); then
    printf 'Terminal Copilot requires Bash 4.0 or newer.\n' >&2
    return
fi
__portfolio_generate() {
    @PORTFOLIO@ copilot "${@:2}" <<< "$1"
}
__portfolio_chat_done() {
    READLINE_LINE=
    READLINE_POINT=0
}
if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == 'declare -a '* ]]; then
    PROMPT_COMMAND+=('unset __portfolio_continuation')
else
    PROMPT_COMMAND+=$'\nunset __portfolio_continuation'
fi
PS2='${__portfolio_continuation=}'"${PS2-> }"
@READLINE@

# No global alias or SSH config changes. Redirected invocations stay native.
ssh() {
    if [[ -t 0 && -t 1 && -t 2 && $BASH_SUBSHELL == 0 ]]; then
        @PORTFOLIO@ copilot-ssh -- "$@"
    else
        command ssh "$@"
    fi
}
