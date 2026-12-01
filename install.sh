#!/bin/sh
set -eu

REPO="original-el8/corona"
BIN_DIR="${HOME}/.local/bin"
BIN_TARGET="${BIN_DIR}/corona"

FROM_SOURCE=0
VERSION="latest"

usage() {
  cat <<'EOF'
Usage: install.sh [OPTIONS]

Install the corona NVIDIA GPU & Flare telemetry dashboard binary.
Works via `curl -fsSL https://raw.githubusercontent.com/original-el8/corona/main/install.sh | sh`
or directly from a repository checkout (`./install.sh`).

Options:
  --from-source       Build from source with cargo (inside a git checkout)
  --version <tag>     Install a specific GitHub Release tag (default: latest)
  -h, --help          Show this help message
EOF
}

while [ $# -gt 0 ]; do
  case "$1" in
    --from-source) FROM_SOURCE=1; shift ;;
    --version)     VERSION="${2:?--version requires a value}"; shift 2 ;;
    -h|--help)     usage; exit 0 ;;
    *) echo "Unknown option: $1" >&2; usage >&2; exit 2 ;;
  esac
done

detect_asset() {
  os="$(uname -s | tr '[:upper:]' '[:lower:]')"
  arch="$(uname -m)"
  case "$os" in
    linux) os="linux" ;;
    *) echo "Unsupported OS: $os (corona requires Linux)" >&2; exit 1 ;;
  esac
  case "$arch" in
    x86_64|amd64)  arch="x86_64" ;;
    aarch64|arm64) arch="aarch64" ;;
    *) echo "Unsupported architecture: $arch" >&2; exit 1 ;;
  esac
  echo "corona-${os}-${arch}"
}

download() {
  url="$1"
  dst="$2"
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL "$url" -o "$dst"
  elif command -v wget >/dev/null 2>&1; then
    wget -qO "$dst" "$url"
  else
    echo "Error: curl or wget is required." >&2
    exit 1
  fi
}

verify_sha256() {
  file="$1"
  sums="$2"
  name="$3"
  expected="$(awk -v n="$name" '$2 == n { print $1; exit }' "$sums")"
  if [ -z "$expected" ]; then
    return 0
  fi
  if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "$file" | awk '{ print $1 }')"
  elif command -v shasum >/dev/null 2>&1; then
    actual="$(shasum -a 256 "$file" | awk '{ print $1 }')"
  else
    return 0
  fi
  if [ "$actual" != "$expected" ]; then
    echo "Error: SHA-256 mismatch for ${name} (expected ${expected}, got ${actual})." >&2
    exit 1
  fi
}

SCRIPT_DIR=""
if [ -n "${0:-}" ] && [ -f "$0" ]; then
  SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
fi
LOCAL_CHECKOUT=0
if [ -n "$SCRIPT_DIR" ] && [ -f "${SCRIPT_DIR}/Cargo.toml" ] && [ -d "${SCRIPT_DIR}/src" ]; then
  LOCAL_CHECKOUT=1
fi

if [ "$VERSION" = "latest" ]; then
  RELEASE_BASE="https://github.com/${REPO}/releases/latest/download"
else
  RELEASE_BASE="https://github.com/${REPO}/releases/download/${VERSION}"
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT INT TERM

mkdir -p "$BIN_DIR"
if [ "$LOCAL_CHECKOUT" -eq 1 ] && { [ "$FROM_SOURCE" -eq 1 ] || command -v cargo >/dev/null 2>&1; }; then
  echo "Building corona from source in ${SCRIPT_DIR}..."
  (cd "$SCRIPT_DIR" && cargo build --release)
  install -m 755 "${SCRIPT_DIR}/target/release/corona" "$BIN_TARGET"
else
  ASSET="$(detect_asset)"
  echo "Downloading ${ASSET} (${VERSION})..."
  download "${RELEASE_BASE}/${ASSET}" "${TMP_DIR}/${ASSET}"
  if download "${RELEASE_BASE}/SHA256SUMS" "${TMP_DIR}/SHA256SUMS" 2>/dev/null; then
    verify_sha256 "${TMP_DIR}/${ASSET}" "${TMP_DIR}/SHA256SUMS" "$ASSET"
  fi
  install -m 755 "${TMP_DIR}/${ASSET}" "$BIN_TARGET"
fi

echo "Installed binary -> ${BIN_TARGET}"
echo "Run \`corona\` (or press Ctrl-b g inside tmux with agy-cockpit)."
