#compdef kermanich kerm
# Completion of kermanich for zsh. Read it with `source`, or put it into a folder of $fpath as _kermanich.
_kermanich() {
    local value about how
    local -a names texts typed
    typed=("${(@Q)words[1,CURRENT]}")
    while IFS=$'\t' read -r value about; do
        if [[ $value == :* ]]; then
            how=${value#:}
        elif [[ -n $value ]]; then
            names+=("$value")
            texts+=("$value${about:+  -- $about}")
        fi
    done < <("${typed[1]}" __complete words "${(@)typed[2,-1]}" 2>/dev/null)
    if (( ${#names} )); then
        if [[ $how == open ]]; then
            compadd -S '' -l -d texts -a names
        else
            compadd -l -d texts -a names
        fi
    fi
    if [[ $how == files || $how == folders ]]; then
        compset -P '--*='
        if [[ $how == folders ]]; then _files -/; else _files; fi
    fi
}
if [[ ${funcstack[1]} == _kermanich ]]; then
    _kermanich "$@"
else
    if (( ! ${+functions[compdef]} )); then
        autoload -Uz compinit && compinit
    fi
    compdef _kermanich kermanich kerm
fi
