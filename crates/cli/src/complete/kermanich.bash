# Completion of kermanich for bash 3.2 and later.
_kermanich() {
    local value about how=
    COMPREPLY=()
    while IFS=$'\t' read -r value about; do
        case $value in
            :*) how=${value#:} ;;
            ?*) COMPREPLY+=("$value") ;;
        esac
    done < <("$1" __complete line "${COMP_LINE:0:COMP_POINT}" "$COMP_WORDBREAKS" 2>/dev/null)
    case $how in
        # bash itself offers files when nothing is in the list.
        files | folders) ;;
        open) ;;
        *)
            # Space behind the one that is left. `compopt` is missing in bash 3.2, so all of this is done here.
            if [ ${#COMPREPLY[@]} -eq 1 ]; then
                COMPREPLY[0]="${COMPREPLY[0]} "
            elif [ ${#COMPREPLY[@]} -eq 0 ]; then
                compopt +o default 2>/dev/null
            fi
            ;;
    esac
}
complete -o nospace -o default -F _kermanich kermanich kerm
