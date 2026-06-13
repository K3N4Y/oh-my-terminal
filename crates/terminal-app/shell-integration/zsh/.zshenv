# Oh My Terminal — zsh integration bootstrap (OSC 133 semantic prompts).
#
# Auto-injected by setting ZDOTDIR to this directory. zsh reads $ZDOTDIR/.zshenv first, so this
# runs before anything else. We immediately restore the user's real ZDOTDIR (so the rest of zsh
# startup — .zprofile/.zshrc/.zlogin — loads from their own directory), source their .zshenv,
# then DEFER installing the OSC 133 hooks until the first precmd, after their .zshrc has run.
# Single-quoted builtins guard against user aliases that may already be active in .zshenv.

# Restore the real ZDOTDIR (saved by the injector), or unset the one injection added.
if [[ -n "${OMT_ZSH_ZDOTDIR:-}" ]]; then
  'builtin' 'export' ZDOTDIR="$OMT_ZSH_ZDOTDIR"
  'builtin' 'unset' 'OMT_ZSH_ZDOTDIR'
else
  'builtin' 'unset' 'ZDOTDIR'
fi

# Remember where this integration lives (${(%):-%x} is the path of the current file).
OMT_ZSH_INTEGRATION_DIR="${${(%):-%x}:A:h}"
'builtin' 'export' 'OMT_ZSH_INTEGRATION_DIR'

# Source the user's real .zshenv first — it may set fpath and other things the hooks rely on.
() {
  'builtin' 'local' user_zshenv="${ZDOTDIR:-$HOME}/.zshenv"
  [[ -r "$user_zshenv" ]] && 'builtin' 'source' "$user_zshenv"
}

# Defer the hook install to the first precmd, so the user's prompt framework (.zshrc) is set up
# before we touch PS1 / precmd_functions.
if [[ -o 'interactive' ]]; then
  'builtin' 'autoload' '-Uz' 'add-zsh-hook'
  __omt_deferred_init() {
    'builtin' 'source' "$OMT_ZSH_INTEGRATION_DIR/omt-integration"
    add-zsh-hook -d precmd __omt_deferred_init
    'builtin' 'unfunction' '__omt_deferred_init'
  }
  if (( $+functions[add-zsh-hook] )); then
    add-zsh-hook precmd __omt_deferred_init
  else
    'builtin' 'typeset' '-ag' 'precmd_functions'
    precmd_functions+=(__omt_deferred_init)
  fi
fi
