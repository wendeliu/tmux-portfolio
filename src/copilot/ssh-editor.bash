# Local, non-interactive Bash. Readline displays on the editor PTY (stderr).
# Only a confirmed line can leave through the private stdout pipe.
set -o emacs
exec 3>&1 1>&2
unset __portfolio_continuation
__portfolio_exe=$1
# Signal a consumed chat question to the local PTY relay.
__portfolio_chat_done() { exit 42; }
__portfolio_generate() {
    "$__portfolio_exe" copilot "${@:2}" 3>&- <<< "$1"
}
@READLINE@
# Do not expand remote commands or open an external editor on this machine.
bind -u edit-and-execute-command
bind -u shell-expand-line
bind -u operate-and-get-next
bind 'set disable-completion on'
bind '"\C-j":"\e[9901~\e[9902~"'
bind 'set enable-bracketed-paste on'
IFS= read -er -p 'Copilot> ' line || exit 1
[[ $line != //* && $line != '??'* && $line != *[[:cntrl:]]* ]] || exit 1
printf '%s' "$line" >&3
