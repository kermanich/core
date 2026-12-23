# Completion of kermanich for fish.
function __kermanich_complete
    set -l before (commandline --current-process --tokenize --cut-at-cursor)
    set -l current (commandline --current-token --cut-at-cursor)
    set -l how end
    for l in ($before[1] __complete words $before[2..-1] "$current" 2>/dev/null)
        if string match -q ':*' -- $l
            set how (string sub -s 2 -- $l)
        else
            echo $l
        end
    end
    switch $how
        case files
            __fish_complete_path "$current"
        case folders
            __fish_complete_directories "$current"
    end
end
complete -c kermanich -e
complete -c kermanich -f -a '(__kermanich_complete)'
complete -c kerm -f -a '(__kermanich_complete)'
