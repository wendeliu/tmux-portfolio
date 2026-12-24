# Load the same profile files as an interactive Bash login before adding bindings.
if [[ -r /etc/profile ]]; then
    source /etc/profile
fi
for __portfolio_profile in ~/.bash_profile ~/.bash_login ~/.profile; do
    if [[ -r $__portfolio_profile ]]; then
        source "$__portfolio_profile"
        break
    fi
done
unset __portfolio_profile

if (( BASH_VERSINFO[0] >= 4 )) && command -v base64 >/dev/null && command -v tr >/dev/null; then
    __portfolio_generate() {
        local encoded response
        encoded=$(printf %s "$1" | command base64 | command tr -d '\r\n') || return
        printf '\033]777;portfolio;@TOKEN@;%s\a' "$encoded" >/dev/tty || return
        # The reply terminator is not Enter. Consume any typeahead before the marker.
        IFS= read -rs -t 75 -d : response </dev/tty || return
        [[ $response == *'#@TOKEN@;'* ]] || return 1
        printf %s "${response##*#@TOKEN@;}" | command base64 -d
    }
@READLINE@
else
    printf 'Terminal Copilot requires Bash 4+, base64 and tr.\n' >&2
fi
