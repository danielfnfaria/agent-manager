#!/bin/sh
# One-line installer for agent-manager prebuilt binaries from GitHub Releases.
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/danielfnfaria/agent-manager/main/install.sh | sh
# Optional env vars:
#   AGENT_MANAGER_VERSION=v0.1.0   Pin a specific release tag (default: latest)
#   INSTALL_DIR=$HOME/.local/bin   Target installation directory
#   INSTALL_GLOW=1                 Install glow for tmux .md popups (set 0 to skip)
#   GLOW_VERSION=v2.1.1            Pin a specific glow release tag (default: latest)

set -eu

REPO="danielfnfaria/agent-manager"
GLOW_REPO="charmbracelet/glow"
BIN_NAME="agent-manager"
INSTALL_DIR="${INSTALL_DIR:-$HOME/.local/bin}"
INSTALL_GLOW="${INSTALL_GLOW:-1}"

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

verify_checksum() {
  file_path="$1"
  archive_name="$2"
  checksums_url="$3"
  checksums_out="$4"

  if curl -fsSL "$checksums_url" -o "$checksums_out" 2>/dev/null; then
    expected="$(awk -v file="$archive_name" '{ name = $2; sub(/^\*/, "", name); if (name == file) print $1 }' "$checksums_out")"
    actual="$(sha256_file "$file_path")"
    if [ -n "$expected" ] && [ -n "$actual" ] && [ "$expected" != "$actual" ]; then
      echo "error: checksum mismatch for ${archive_name}" >&2
      echo "  expected: $expected" >&2
      echo "  actual:   $actual" >&2
      return 1
    fi
  fi
  return 0
}

detect_glow_arch() {
  arch="$(uname -m)"
  case "$arch" in
    arm64|aarch64) echo "arm64" ;;
    x86_64|amd64)  echo "x86_64" ;;
    *)
      echo ""
      return 1
      ;;
  esac
}

install_glow_from_release() {
  glow_os="$1"
  tmpdir="$2"

  glow_arch="$(detect_glow_arch)" || {
    echo "warning: unsupported architecture for glow prebuilt binary: $(uname -m)" >&2
    return 1
  }

  if [ -n "${GLOW_VERSION:-}" ]; then
    glow_tag="$GLOW_VERSION"
  else
    latest_url="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/${GLOW_REPO}/releases/latest")" || return 1
    latest_url="${latest_url%/}"
    glow_tag="${latest_url##*/}"
  fi

  case "$glow_tag" in
    v*) glow_ver="${glow_tag#v}" ;;
    *)
      glow_ver="$glow_tag"
      glow_tag="v${glow_tag}"
      ;;
  esac

  if [ -z "$glow_ver" ] || [ "$glow_tag" = "latest" ]; then
    echo "warning: could not determine latest glow release version" >&2
    return 1
  fi

  glow_archive="glow_${glow_ver}_${glow_os}_${glow_arch}.tar.gz"
  glow_base="https://github.com/${GLOW_REPO}/releases/download/${glow_tag}"
  glow_tmp="${tmpdir}/glow"
  mkdir -p "$glow_tmp"

  echo "Downloading ${glow_archive}..."
  if ! curl -fsSL "${glow_base}/${glow_archive}" -o "${glow_tmp}/${glow_archive}"; then
    echo "warning: failed to download ${glow_base}/${glow_archive}" >&2
    return 1
  fi

  if ! verify_checksum "${glow_tmp}/${glow_archive}" "$glow_archive" "${glow_base}/checksums.txt" "${glow_tmp}/checksums.txt"; then
    return 1
  fi

  tar -xzf "${glow_tmp}/${glow_archive}" -C "$glow_tmp"
  glow_bin="$(find "$glow_tmp" -type f -name glow | head -n 1)"
  if [ -z "$glow_bin" ] || [ ! -f "$glow_bin" ]; then
    echo "warning: glow binary not found inside ${glow_archive}" >&2
    return 1
  fi

  mkdir -p "$INSTALL_DIR"
  install -m 755 "$glow_bin" "${INSTALL_DIR}/glow"
  echo "Installed glow (${glow_tag}) to ${INSTALL_DIR}/glow"
  return 0
}

install_glow() {
  tmpdir="$1"

  if [ "$INSTALL_GLOW" = "0" ]; then
    return 0
  fi

  if command -v glow >/dev/null 2>&1; then
    echo "glow already installed ($(command -v glow))"
    return 0
  fi
  if [ -x "${INSTALL_DIR}/glow" ]; then
    echo "glow already installed (${INSTALL_DIR}/glow)"
    return 0
  fi

  os="$(uname -s)"
  case "$os" in
    Darwin)
      if command -v brew >/dev/null 2>&1; then
        echo "Installing glow via Homebrew..."
        if brew install glow; then
          return 0
        fi
        echo "warning: brew install glow failed; falling back to GitHub Release binary..." >&2
      fi
      if ! install_glow_from_release "Darwin" "$tmpdir"; then
        echo "warning: failed to install glow automatically; install manually with: brew install glow" >&2
      fi
      ;;
    Linux)
      if ! install_glow_from_release "Linux" "$tmpdir"; then
        echo "warning: failed to install glow automatically; see https://github.com/${GLOW_REPO}#installation" >&2
      fi
      ;;
    *)
      echo "warning: skipping glow installation on unsupported OS: $os" >&2
      ;;
  esac
}

main() {
  target="$(detect_target)"
  archive="${BIN_NAME}-${target}.tar.gz"

  if [ -n "${AGENT_MANAGER_VERSION:-}" ]; then
    base_url="https://github.com/${REPO}/releases/download/${AGENT_MANAGER_VERSION}"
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

  verify_checksum "${tmpdir}/${archive}" "$archive" "${base_url}/checksums.txt" "${tmpdir}/checksums.txt" || exit 1

  tar -xzf "${tmpdir}/${archive}" -C "$tmpdir"
  mkdir -p "$INSTALL_DIR"
  install -m 755 "${tmpdir}/${BIN_NAME}-${target}/${BIN_NAME}" "${INSTALL_DIR}/${BIN_NAME}"

  echo "Installed ${BIN_NAME} to ${INSTALL_DIR}/${BIN_NAME}"

  install_glow "$tmpdir"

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
