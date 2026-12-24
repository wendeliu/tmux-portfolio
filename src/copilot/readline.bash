if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == 'declare -a '* ]]; then
    PROMPT_COMMAND+=('unset __portfolio_continuation')
else
    PROMPT_COMMAND+=$'\nunset __portfolio_continuation'
fi
PS2='${__portfolio_continuation=}'"${PS2-> }"

__portfolio_enter() {
    # Readline expands Enter into a dispatcher followed by a second key.
    # Only ordinary input may dispatch that key to accept-line.
    if [[ $READLINE_LINE != //* || ${__portfolio_continuation+x} ]]; then
        builtin bind '"\e[9902~":accept-line'
        return
    fi
    builtin bind '"\e[9902~":end-of-line'
    local reply old_int interrupted=
    old_int=$(trap -p INT)
    trap 'interrupted=1; printf "\r\033[K" >&2' INT
    if reply=$(__portfolio_generate "${READLINE_LINE:2}") && [[ -z $interrupted ]]; then
        case $reply in
            pass) builtin bind '"\e[9902~":accept-line' ;;
            command:*) READLINE_LINE=${reply#command:}
                       READLINE_POINT=${#READLINE_LINE} ;;
        esac
    fi
    # Restore only the previous Bash trap definition, never the model reply.
    if [[ -n $old_int ]]; then builtin eval "$old_int"; else trap - INT; fi
}
# Keep Bash's last-argument variable unchanged across the key binding.
bind -x '"\e[9901~":__portfolio_enter "$_"'
bind '"\C-m":"\e[9901~\e[9902~"'
