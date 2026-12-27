#!/usr/bin/env sh
set -eu

REPO="${AGENT_BOX_REPO:-Maribbit/agent-box}"
VERSION="${AGENT_BOX_VERSION:-latest}"
INSTALL_DIR="${AGENT_BOX_INSTALL_DIR:-$HOME/.local/bin}"
FORCE="${AGENT_BOX_FORCE:-0}"
CURRENT_VERSION="${AGENT_BOX_CURRENT_VERSION:-}"

log() {
  printf '[agent-box-install] %s\n' "$*"
}

die() {
  printf '[agent-box-install] ERROR: %s\n' "$*" >&2
  exit 1
}

is_truthy() {
  case "$1" in
    1|true|TRUE|yes|YES) return 0 ;;
    *) return 1 ;;
  esac
}

OS="$(uname -s)"
if [ "$OS" != "Linux" ]; then
  die "agent-box only supports Linux / WSL2 (detected OS: $OS). On Windows, run scripts/install.ps1 instead."
fi

ARCH="$(uname -m)"
case "$ARCH" in
  x86_64|amd64)
    TARGET="x86_64-unknown-linux-musl"
    ;;
  aarch64|arm64)
    TARGET="aarch64-unknown-linux-musl"
    ;;
  *)
    die "Unsupported CPU architecture: $ARCH (supported: x86_64, aarch64)"
    ;;
esac

download() {
  url="$1"
  dest="$2"
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --retry 3 "$url" -o "$dest"
  elif command -v wget >/dev/null 2>&1; then
    wget -qO "$dest" "$url"
  else
    die "Neither curl nor wget is available."
  fi
}

resolve_version() {
  if [ "$VERSION" != "latest" ]; then
    case "$VERSION" in
      v*) printf '%s' "$VERSION" ;;
      *)  printf 'v%s' "$VERSION" ;;
    esac
    return
  fi

  api_url="https://api.github.com/repos/${REPO}/releases/latest"
  tmp_json="$(mktemp)"
  if ! download "$api_url" "$tmp_json"; then
    rm -f "$tmp_json"
    die "Failed to query latest release from $api_url"
  fi
  tag="$(sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$tmp_json" | head -n 1)"
  rm -f "$tmp_json"
  if [ -z "$tag" ]; then
    die "Could not resolve latest release tag from $api_url"
  fi
  printf '%s' "$tag"
}

TAG="$(resolve_version)"
TAG_PLAIN="${TAG#v}"

if [ -z "$CURRENT_VERSION" ] && [ -x "${INSTALL_DIR}/agent-box" ]; then
  raw_ver="$("${INSTALL_DIR}/agent-box" --version 2>/dev/null || true)"
  CURRENT_VERSION="$(printf '%s' "$raw_ver" | awk '{print $2}')"
fi
CURRENT_PLAIN="${CURRENT_VERSION#v}"

if ! is_truthy "$FORCE" && [ -n "$CURRENT_PLAIN" ] && [ "$CURRENT_PLAIN" = "$TAG_PLAIN" ]; then
  log "Already up to date (${TAG})."
  exit 0
fi

ARCHIVE="agent-box-${TAG}-${TARGET}.tar.gz"
BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"

TMP_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT INT TERM

log "Downloading ${ARCHIVE} (${TAG})..."
download "${BASE_URL}/${ARCHIVE}" "${TMP_DIR}/${ARCHIVE}"
download "${BASE_URL}/SHA256SUMS" "${TMP_DIR}/SHA256SUMS"

log "Verifying SHA-256 checksum..."
EXPECTED_LINE="$(grep " ${ARCHIVE}\$" "${TMP_DIR}/SHA256SUMS" || true)"
if [ -z "$EXPECTED_LINE" ]; then
  die "Checksum entry for ${ARCHIVE} not found in SHA256SUMS"
fi
printf '%s\n' "$EXPECTED_LINE" > "${TMP_DIR}/expected.sha256"

if command -v sha256sum >/dev/null 2>&1; then
  (cd "$TMP_DIR" && sha256sum -c expected.sha256 >/dev/null)
elif command -v shasum >/dev/null 2>&1; then
  (cd "$TMP_DIR" && shasum -a 256 -c expected.sha256 >/dev/null)
else
  die "Neither sha256sum nor shasum is available to verify checksum."
fi

log "Installing to ${INSTALL_DIR}/agent-box..."
mkdir -p "$INSTALL_DIR"
tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "$TMP_DIR" agent-box
chmod 0755 "${TMP_DIR}/agent-box"
mv -f "${TMP_DIR}/agent-box" "${INSTALL_DIR}/agent-box"

log "Installed successfully: $("${INSTALL_DIR}/agent-box" --version)"

case ":${PATH}:" in
  *":${INSTALL_DIR}:"*) ;;
  *)
    log "NOTE: ${INSTALL_DIR} is not in your PATH. Add this to ~/.bashrc or ~/.zshrc:"
    printf '  export PATH="%s:$PATH"\n' "$INSTALL_DIR"
    ;;
esac

log "Run 'agent-box doctor' to verify your Linux/WSL2 cgroup v2 environment."
