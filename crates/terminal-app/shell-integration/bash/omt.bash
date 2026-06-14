#!/usr/bin/env bash
# Oh My Terminal — bash shell integration (OSC 133 semantic prompts).
#
# This file is auto-injected: Oh My Terminal launches bash with `--posix` and points `$ENV`
# here. POSIX mode makes bash read ONLY `$ENV` at startup and skip every normal startup file,
# so we get control first and nothing the user configured is clobbered. We then leave POSIX
# mode and replay bash's real startup sequence ourselves (the block below), exactly mirroring
# the INVOCATION order in bash(1). This is the same approach Kitty and Ghostty use; it is the
# one part of shell integration that MUST be correct, or a user's ~/.bashrc / profile would be
# silently skipped.
#
# It can also be sourced manually (e.g. `source .../omt.bash` from ~/.bashrc), in which case
# OMT_BASH_INJECT is unset and the replay block is skipped — only the hooks below install.

# Nothing to do for non-interactive shells.
case "$-" in
  *i*) ;;
  *) builtin return 0 ;;
esac

if [ -n "${OMT_BASH_INJECT:-}" ]; then
  __omt_flags="$OMT_BASH_INJECT"
  builtin unset ENV OMT_BASH_INJECT

  # Restore an $ENV the user had set before injection replaced it.
  if [ -n "${OMT_BASH_ENV:-}" ]; then
    builtin export ENV="$OMT_BASH_ENV"
    builtin unset OMT_BASH_ENV
  else
    builtin unset ENV
  fi

  # We only entered POSIX mode to seize startup; restore bash's normal behavior.
  builtin set +o posix

  # If injection set HISTFILE (POSIX mode would otherwise default it to ~/.sh_history),
  # un-export it so child processes don't inherit it.
  if [ -n "${OMT_BASH_UNEXPORT_HISTFILE:-}" ]; then
    builtin export -n HISTFILE
    builtin unset OMT_BASH_UNEXPORT_HISTFILE
  fi

  # Replay the startup files bash would have read on its own. Order per bash(1) INVOCATION:
  #   login shell    -> /etc/profile, then the first of ~/.bash_profile ~/.bash_login ~/.profile
  #   interactive    -> the system bashrc, then ~/.bashrc
  # `--norc` / `--noprofile` (recorded in OMT_BASH_INJECT by the injector) suppress these just
  # as the real flags would. Everything uses `builtin` and quoting so a user alias cannot hijack
  # the replay.
  if builtin shopt -q login_shell; then
    if [[ "$__omt_flags" != *"--noprofile"* ]]; then
      [ -r /etc/profile ] && builtin source /etc/profile
      for __omt_rc in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
        [ -r "$__omt_rc" ] && {
          builtin source "$__omt_rc"
          break
        }
      done
    fi
  else
    if [[ "$__omt_flags" != *"--norc"* ]]; then
      # The system bashrc path differs across distros (Debian/Arch: /etc/bash.bashrc,
      # Void: /etc/bash/bashrc, Fedora/Nix: /etc/bashrc). Source the first that exists.
      for __omt_rc in /etc/bash.bashrc /etc/bash/bashrc /etc/bashrc; do
        [ -r "$__omt_rc" ] && {
          builtin source "$__omt_rc"
          break
        }
      done
      [ -r "$HOME/.bashrc" ] && builtin source "$HOME/.bashrc"
    fi
  fi

  builtin unset __omt_rc __omt_flags
fi

# Sourcing the user's startup files may have turned this into a non-interactive context or
# re-entered our own file; re-check before wiring hooks.
case "$-" in
  *i*) ;;
  *) builtin return 0 ;;
esac

# Install the OSC 133 hooks only once, even if this file is sourced again.
if [ -n "${__omt_integration_loaded:-}" ]; then
  builtin return 0
fi
__omt_integration_loaded=1

# Comma-padded copy of the enabled feature list, for cheap `case` membership tests
# (OMT_SHELL_FEATURES is a comma-separated list such as "cursor,title,sudo").
__omt_features=",${OMT_SHELL_FEATURES:-},"

# Percent-encode $1 for an OSC 7 `file://` path: RFC 3986 unreserved bytes and `/` pass through;
# every other byte — spaces, #, ?, %, and UTF-8 — becomes %XX so the URI round-trips through the
# terminal's percent-decode (a literal `%` in a path would otherwise be mis-decoded). `LC_ALL=C`
# forces byte-wise iteration so multibyte paths encode per byte. Same approach as the fish hook.
__omt_urlencode() {
  local LC_ALL=C str="$1" safe
  while [ -n "$str" ]; do
    safe="${str%%[!a-zA-Z0-9_.~/-]*}"
    builtin printf '%s' "$safe"
    str="${str#"$safe"}"
    if [ -n "$str" ]; then
      builtin printf '%%%02X' "'$str"
      str="${str#?}"
    fi
  done
}

# precmd: runs right before each prompt is drawn.
__omt_precmd() {
  local ret=$?
  # Close the previous command's output region (D, with its exit code) and start a new
  # prompt region (A). The A mark is what jump-to-prompt navigates to. This printf writes
  # straight to the terminal (not through readline), so it carries no \[ \] width markers.
  builtin printf '\e]133;D;%s\a\e]133;A\a' "$ret"
  # Report the working directory (OSC 7) so new tabs/splits inherit it; percent-encode the path
  # so the file:// URI stays valid for spaces, %, #, ?, and non-ASCII bytes.
  builtin printf '\e]7;file://%s%s\a' "${HOSTNAME:-}" "$(__omt_urlencode "$PWD")"
  case "$__omt_features" in
    *",title,"*) builtin printf '\e]2;%s\a' "${PWD/#$HOME/\~}" ;;
  esac
  case "$__omt_features" in
    *",cursor,"*) builtin printf '\e[5 q' ;;
  esac
}

# Append B (input start) to PS1 so the parser knows where typed input begins. Wrapped in
# \[ \] so readline counts it as zero-width.
PS1="$PS1"'\[\e]133;B\a\]'

# PS0 is expanded once, right before a command runs (bash >= 4.4): emit C (output start) and,
# with the cursor feature, restore the block cursor for the duration of the command.
if ((BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4))); then
  __omt_ps0='\e]133;C\a'
  case "$__omt_features" in
    *",cursor,"*) __omt_ps0="$__omt_ps0"'\e[2 q' ;;
  esac
  PS0="$__omt_ps0${PS0:-}"
  builtin unset __omt_ps0
fi

# Register precmd in PROMPT_COMMAND. Bash >= 5.1 supports the array form (cleaner, no quoting
# hazard); older bash uses the string form with a newline separator.
if ((BASH_VERSINFO[0] > 5 || (BASH_VERSINFO[0] == 5 && BASH_VERSINFO[1] >= 1))); then
  PROMPT_COMMAND=(__omt_precmd "${PROMPT_COMMAND[@]}")
else
  case "${PROMPT_COMMAND:-}" in
    *__omt_precmd*) ;;
    '') PROMPT_COMMAND='__omt_precmd' ;;
    *) PROMPT_COMMAND=$'__omt_precmd\n'"${PROMPT_COMMAND}" ;;
  esac
fi

# sudo wrapping: keep TERM/COLORTERM across sudo's environment scrub so curses apps under
# sudo still get the right terminal and truecolor. sudoedit (-e/--edit) rejects the extra
# option, so pass those through untouched.
case "$__omt_features" in
  *",sudo,"*)
    sudo() {
      local arg
      for arg in "$@"; do
        case "$arg" in
          -e | --edit)
            builtin command sudo "$@"
            return
            ;;
          -*) ;;
          *) break ;;
        esac
      done
      builtin command sudo --preserve-env=TERM,COLORTERM,TERM_PROGRAM,OMT_SHELL_FEATURES "$@"
    }
    ;;
esac

# ssh wrapping: forward the terminal-identifying variables to the remote host so it gets
# truecolor and can identify the terminal. TERM is xterm-256color (installed everywhere), so
# unlike Ghostty we need no remote terminfo install — only environment forwarding.
case "$__omt_features" in
  *",ssh-env,"*)
    ssh() {
      builtin command ssh \
        -o SendEnv=COLORTERM \
        -o SendEnv=TERM_PROGRAM \
        -o SendEnv=TERM_PROGRAM_VERSION \
        "$@"
    }
    ;;
esac
