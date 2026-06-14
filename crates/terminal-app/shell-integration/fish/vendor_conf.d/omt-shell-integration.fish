# Oh My Terminal — fish integration (OSC 133 semantic prompts).
#
# Auto-loaded from a vendor_conf.d directory on the XDG_DATA_DIRS that the terminal prepends.
# fish sources every vendor_conf.d/*.fish at startup, before the user's config.fish, so the
# event functions below are registered early; they are independent of `fish_prompt`, so a user
# redefining their prompt does not disturb them.

status is-interactive
or return 0

# Strip the injected entry back out of XDG_DATA_DIRS so children don't inherit it.
if set -q OMT_SHELL_INTEGRATION_XDG_DIR
    if set -l idx (contains -i -- "$OMT_SHELL_INTEGRATION_XDG_DIR" $XDG_DATA_DIRS)
        set -e XDG_DATA_DIRS[$idx]
    end
    set -e OMT_SHELL_INTEGRATION_XDG_DIR
end

set -g __omt_features ",$OMT_SHELL_FEATURES,"

# Prompt start (A); bar cursor at the prompt when the cursor feature is on.
function __omt_prompt_start --on-event fish_prompt
    printf '\e]133;A\a'
    if string match -q '*,cursor,*' -- $__omt_features
        printf '\e[5 q'
    end
end

# Command output start (C); block cursor while the command runs.
function __omt_output_start --on-event fish_preexec
    printf '\e]133;C\a'
    if string match -q '*,cursor,*' -- $__omt_features
        printf '\e[2 q'
    end
end

# Command end (D) with the exit status (captured before anything can clobber $status).
function __omt_command_end --on-event fish_postexec
    set -l code $status
    printf '\e]133;D;%s\a' $code
end

# Report the working directory (OSC 7) on change and once at startup; the path is URL-escaped
# to survive spaces and other characters.
function __omt_report_pwd --on-variable PWD
    printf '\e]7;file://%s%s\a' $hostname (string escape --style=url -- "$PWD")
end
__omt_report_pwd

# sudo wrapping: preserve the terminal environment across sudo's scrub (skip for sudoedit).
if string match -q '*,sudo,*' -- $__omt_features
    function sudo
        for arg in $argv
            switch $arg
                case -e --edit
                    command sudo $argv
                    return
                case '-*'
                case '*'
                    break
            end
        end
        command sudo --preserve-env=TERM,COLORTERM,TERM_PROGRAM,OMT_SHELL_FEATURES $argv
    end
end

# ssh wrapping: forward COLORTERM + terminal identification to the remote.
if string match -q '*,ssh-env,*' -- $__omt_features
    function ssh
        command ssh -o SendEnv=COLORTERM -o SendEnv=TERM_PROGRAM -o SendEnv=TERM_PROGRAM_VERSION $argv
    end
end
