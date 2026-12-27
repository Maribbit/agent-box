#!/usr/bin/env sh
set -eu

INSTALL_DIR="${AGENT_BOX_INSTALL_DIR:-$HOME/.local/bin}"
PURGE="${AGENT_BOX_PURGE:-0}"
FORCE="${AGENT_BOX_FORCE:-0}"

for arg in "$@"; do
  case "$arg" in
    --purge)
      PURGE=1
      ;;
    --force|-y)
      FORCE=1
      ;;
    --help|-h)
      printf 'Usage: uninstall.sh [--purge] [--force]\n'
      printf '  --purge   Also delete configuration directory (~/.config/agent-box)\n'
      printf '  --force   Proceed even if active sessions appear to be running\n'
      exit 0
      ;;
    *)
      printf '[agent-box-uninstall] ERROR: Unknown argument: %s\n' "$arg" >&2
      exit 1
      ;;
  esac
done

log() {
  printf '[agent-box-uninstall] %s\n' "$*"
}

die() {
  printf '[agent-box-uninstall] ERROR: %s\n' "$*" >&2
  exit 1
}

is_truthy() {
  case "$1" in
    1|true|TRUE|yes|YES) return 0 ;;
    *) return 1 ;;
  esac
}

BIN_PATH="${INSTALL_DIR}/agent-box"
OLD_BIN_PATH="${INSTALL_DIR}/agent-box.old"

if [ -n "${XDG_RUNTIME_DIR:-}" ]; then
  RUNTIME_DIR="${XDG_RUNTIME_DIR}/agent-box"
else
  RUNTIME_DIR="/run/user/$(id -u)/agent-box"
fi

if [ -n "${XDG_CONFIG_HOME:-}" ]; then
  CONFIG_DIR="${XDG_CONFIG_HOME}/agent-box"
else
  CONFIG_DIR="${HOME}/.config/agent-box"
fi

# Safety check for active sessions
ACTIVE_FOUND=0
if [ -x "$BIN_PATH" ]; then
  STATUS_JSON="$("$BIN_PATH" status --json 2>/dev/null || true)"
  case "$STATUS_JSON" in
    *'"id"'*) ACTIVE_FOUND=1 ;;
  esac
fi
if [ "$ACTIVE_FOUND" -eq 0 ] && [ -d "$RUNTIME_DIR" ]; then
  for f in "${RUNTIME_DIR}"/*.json; do
    if [ -e "$f" ]; then
      ACTIVE_FOUND=1
      break
    fi
  done
fi

if [ "$ACTIVE_FOUND" -eq 1 ] && ! is_truthy "$FORCE"; then
  die "Active agent-box session(s) detected. Stop them with 'agent-box kill <name>' or re-run with --force."
fi

if [ -e "$BIN_PATH" ]; then
  rm -f "$BIN_PATH"
  log "Removed binary: ${BIN_PATH}"
else
  log "Binary not found (already removed?): ${BIN_PATH}"
fi

if [ -e "$OLD_BIN_PATH" ]; then
  rm -f "$OLD_BIN_PATH"
  log "Removed backup binary: ${OLD_BIN_PATH}"
fi

if [ -d "$RUNTIME_DIR" ]; then
  rm -rf "$RUNTIME_DIR"
  log "Removed runtime directory: ${RUNTIME_DIR}"
fi

if is_truthy "$PURGE"; then
  if [ -d "$CONFIG_DIR" ]; then
    rm -rf "$CONFIG_DIR"
    log "Removed configuration directory: ${CONFIG_DIR}"
  else
    log "Configuration directory not found: ${CONFIG_DIR}"
  fi
else
  if [ -d "$CONFIG_DIR" ]; then
    log "Kept configuration directory: ${CONFIG_DIR} (pass --purge to remove)"
  fi
fi

log "Uninstall complete. Remember to remove any shell aliases (e.g. ~/.bashrc or ~/.zshrc) if added."
