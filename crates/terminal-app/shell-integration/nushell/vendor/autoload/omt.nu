# Oh My Terminal — nushell integration (OSC 133 semantic prompts).
#
# Auto-loaded from a vendor/autoload directory on the XDG_DATA_DIRS that the terminal prepends.
# Unlike bash/zsh/fish, nushell has no precmd/preexec; we wire OSC 133 through the config hooks
# (pre_prompt / pre_execution). This is best-effort: a user config.nu that REPLACES
# `$env.config` wholesale (rather than mutating fields) will drop these hooks. We append to any
# existing hooks rather than overwriting them. `\u{1b}` is ESC and `\u{07}` is BEL.

let omt_features = $",($env.OMT_SHELL_FEATURES? | default ''),"

# pre_prompt: close the previous command (D, with its exit code) and open a new prompt (A),
# then report the working directory (OSC 7). Cursor/title features are applied here too.
$env.config.hooks.pre_prompt = (
    $env.config.hooks.pre_prompt? | default [] | append {||
        let code = ($env.LAST_EXIT_CODE? | default 0)
        print -rn $"\u{1b}]133;D;($code)\u{07}\u{1b}]133;A\u{07}"
        print -rn $"\u{1b}]7;file://($env.PWD)\u{07}"
        if ($omt_features | str contains ',title,') {
            print -rn $"\u{1b}]2;($env.PWD | str replace $nu.home-path '~')\u{07}"
        }
        if ($omt_features | str contains ',cursor,') {
            print -rn "\u{1b}[5 q"
        }
    }
)

# pre_execution: command output starts (C); restore the block cursor for the command's run.
$env.config.hooks.pre_execution = (
    $env.config.hooks.pre_execution? | default [] | append {||
        print -rn "\u{1b}]133;C\u{07}"
        if ($omt_features | str contains ',cursor,') {
            print -rn "\u{1b}[2 q"
        }
    }
)

# sudo wrapping: preserve the terminal environment across sudo's scrub (pass sudoedit through).
if ($omt_features | str contains ',sudo,') {
    def --wrapped sudo [...args] {
        if ($args | any {|a| $a == '-e' or $a == '--edit'}) {
            ^sudo ...$args
        } else {
            ^sudo --preserve-env=TERM,COLORTERM,TERM_PROGRAM,OMT_SHELL_FEATURES ...$args
        }
    }
}

# ssh wrapping: forward COLORTERM + terminal identification to the remote.
if ($omt_features | str contains ',ssh-env,') {
    def --wrapped ssh [...args] {
        ^ssh -o SendEnv=COLORTERM -o SendEnv=TERM_PROGRAM -o SendEnv=TERM_PROGRAM_VERSION ...$args
    }
}

# Strip our injected entry back out of XDG_DATA_DIRS so child processes don't inherit it.
if 'OMT_SHELL_INTEGRATION_XDG_DIR' in $env {
    $env.XDG_DATA_DIRS = (
        $env.XDG_DATA_DIRS
        | split row ':'
        | where {|p| $p != $env.OMT_SHELL_INTEGRATION_XDG_DIR }
        | str join ':'
    )
    hide-env OMT_SHELL_INTEGRATION_XDG_DIR
}
