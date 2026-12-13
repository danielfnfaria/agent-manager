#!/bin/sh
# One-line installer for agent-monitor prebuilt binaries from GitHub Releases.
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/danielfnfaria/agent-monitor_rust/main/install.sh | sh
# Optional env vars:
#   AGENT_MONITOR_VERSION=v0.1.0   Pin a specific release tag (default: latest)
#   INSTALL_DIR=$HOME/.local/bin   Target installation directory

set -eu

REPO="danielfnfaria/agent-monitor_rust"
BIN_NAME="agent-monitor"
INSTALL_DIR="${INSTALL_DIR:-$HOME/.local/bin}"

detect_target() {
  os="$(uname -s)"
  arch="$(uname -m)"

  case "$os" in
    Darwin) os_part="apple-darwin" ;;
    Linux)  os_part="unknown-linux-gnu" ;;
    *)
      echo "error: unsupported OS: $os" >&2
      echo "hint: build from source with: cargo install --git https://github.com/$REPO --locked" >&2
      exit 1
      ;;
  esac

  case "$arch" in
    arm64|aarch64) arch_part="aarch64" ;;
    x86_64|amd64)  arch_part="x86_64" ;;
    *)
      echo "error: unsupported architecture: $arch" >&2
      echo "hint: build from source with: cargo install --git https://github.com/$REPO --locked" >&2
      exit 1
      ;;
  esac

  echo "${arch_part}-${os_part}"
}

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    echo ""
  fi
}

main() {
  target="$(detect_target)"
  archive="${BIN_NAME}-${target}.tar.gz"

  if [ -n "${AGENT_MONITOR_VERSION:-}" ]; then
    base_url="https://github.com/${REPO}/releases/download/${AGENT_MONITOR_VERSION}"
  else
    base_url="https://github.com/${REPO}/releases/latest/download"
  fi

  tmpdir="$(mktemp -d)"
  trap 'rm -rf "$tmpdir"' EXIT INT TERM

  echo "Downloading ${archive}..."
  if ! curl -fsSL "${base_url}/${archive}" -o "${tmpdir}/${archive}"; then
    echo "error: failed to download ${base_url}/${archive}" >&2
    echo "hint: if no binary release exists yet for ${target}, install from source:" >&2
    echo "  cargo install --git https://github.com/${REPO} --locked" >&2
    exit 1
  fi

  if curl -fsSL "${base_url}/checksums.txt" -o "${tmpdir}/checksums.txt" 2>/dev/null; then
    expected="$(awk -v file="$archive" '$2 == file {print $1}' "${tmpdir}/checksums.txt")"
    actual="$(sha256_file "${tmpdir}/${archive}")"
    if [ -n "$expected" ] && [ -n "$actual" ] && [ "$expected" != "$actual" ]; then
      echo "error: checksum mismatch for ${archive}" >&2
      echo "  expected: $expected" >&2
      echo "  actual:   $actual" >&2
      exit 1
    fi
  fi

  tar -xzf "${tmpdir}/${archive}" -C "$tmpdir"
  mkdir -p "$INSTALL_DIR"
  install -m 755 "${tmpdir}/${BIN_NAME}-${target}/${BIN_NAME}" "${INSTALL_DIR}/${BIN_NAME}"

  echo "Installed ${BIN_NAME} to ${INSTALL_DIR}/${BIN_NAME}"
  case ":$PATH:" in
    *":${INSTALL_DIR}:"*) ;;
    *)
      echo ""
      echo "Add ${INSTALL_DIR} to your PATH to run '${BIN_NAME}' from anywhere:"
      echo "  export PATH=\"${INSTALL_DIR}:\$PATH\""
      ;;
  esac
}

main "$@"
