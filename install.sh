#!/usr/bin/env bash
set -euo pipefail

# AGY Hyper — Zero-Barrier Installer (macOS & Linux)
# Verifies SHA-256 checksums before touching ~/.gemini/config/plugins/agy-hyper.
# Never modifies ~/.gemini/config/config.json directly.

REPO="${AGY_HYPER_REPO:-BobbyCats/agy-hyper}"
VERSION="${AGY_HYPER_VERSION:-latest}"
PLUGIN_DIR="${AGY_HYPER_PLUGIN_DIR:-${HOME}/.gemini/config/plugins/agy-hyper}"
BIN_LINK="${AGY_HYPER_BIN_LINK:-${HOME}/.local/bin/agy-hyper}"
DATA_DIR="${AGY_HYPER_DATA_DIR:-${HOME}/.gemini/antigravity/agy-hyper}"

ACTION="install"
PURGE=0
OBSERVE=0
NO_MENUBAR=0
for arg in "$@"; do
  case "$arg" in
    --uninstall)  ACTION="uninstall" ;;
    --purge)      PURGE=1 ;;
    --observe)    OBSERVE=1 ;;
    --no-menubar) NO_MENUBAR=1 ;;
    -h|--help)
      cat <<'EOF'
Usage: install.sh [--observe] [--no-menubar] [--uninstall [--purge]]

Default:
  Install or upgrade AGY Hyper in the Safe profile (bundled AST/ripgrep reads
  and passive WAL while preserving Antigravity native inline edit diffs). Uses
  a local Cargo checkout if run inside the repo, otherwise downloads a SHA-256
  verified release bundle.

Options:
  --observe      Start in zero-intrusion Observe mode (read-only Hyper Deck,
                 burn audit & passive WAL capture; native tools & diff untouched).
  --no-menubar   Skip building/starting the macOS AGYHyperBar MenuBar companion
                 and skip registering its LaunchAgent login item.
  --uninstall    Stop daemon/sidecar and remove plugin files and CLI symlink.
                 Preserves ~/.gemini/antigravity/agy-hyper (config, ledger, WAL).
  --purge        With --uninstall, also remove ~/.gemini/antigravity/agy-hyper.
EOF
      exit 0
      ;;
    *)
      echo "Unknown option: $arg (use --help)" >&2
      exit 1
      ;;
  esac
done

setup_macos_menubar() {
  local swift_src="${1:-}"
  if [[ "$(uname -s | tr '[:upper:]' '[:lower:]')" != "darwin" ]]; then
    return 0
  fi
  if [[ "$NO_MENUBAR" -eq 1 || "${AGY_HYPER_NO_MENUBAR:-0}" == "1" ]]; then
    echo "ℹ Skipping macOS MenuBar companion & LaunchAgent (--no-menubar)."
    return 0
  fi
  if [[ -n "$swift_src" && -f "$swift_src" ]] && command -v swiftc >/dev/null 2>&1; then
    echo "→ Building native macOS MenuBar companion (AGYHyperBar)..."
    local tmp_bar="${PLUGIN_DIR}/bin/.agy-hyper-bar.new.$$"
    local arch_flag="arm64-apple-macos14.0"
    [[ "$(uname -m)" == "x86_64" ]] && arch_flag="x86_64-apple-macos14.0"
    if swiftc -O -target "$arch_flag" "$swift_src" -framework AppKit -framework SwiftUI -o "$tmp_bar"; then
      chmod +x "$tmp_bar"
      mv -f "$tmp_bar" "${PLUGIN_DIR}/bin/agy-hyper-bar"
    else
      rm -f "$tmp_bar" 2>/dev/null || true
    fi
  fi
  if [[ -x "${PLUGIN_DIR}/bin/agy-hyper-bar" ]]; then
    chmod +x "${PLUGIN_DIR}/bin/agy-hyper-bar"
    ln -sf "${PLUGIN_DIR}/bin/agy-hyper-bar" "${HOME}/.local/bin/agy-hyper-bar"
    local plist_dir="${HOME}/Library/LaunchAgents"
    local plist_file="${plist_dir}/com.agyhyper.menubar.plist"
    echo "→ Registering macOS LaunchAgent login item: ${plist_file} (re-run with --no-menubar to opt out)"
    mkdir -p "$plist_dir"
    cat > "$plist_file" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>com.agyhyper.menubar</string>
  <key>ProgramArguments</key>
  <array>
    <string>${PLUGIN_DIR}/bin/agy-hyper-bar</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <false/>
</dict>
</plist>
PLIST
    "${PLUGIN_DIR}/bin/agy-hyper" menubar start >/dev/null 2>&1 || true
    echo "✓ Native macOS MenuBar radar active + auto-start registered (AGYHyperBar)."
  fi
}

recycle_sidecar() {
  # Gracefully recycle our running hyper_deck sidecar (if any) so Antigravity's
  # restart_policy="always" reloads updated routes/UI immediately without stale 404s.
  local pid_file="${DATA_DIR}/run/sidecar.pid"
  if [[ -f "$pid_file" ]]; then
    local old_pid
    old_pid="$(cat "$pid_file" 2>/dev/null || true)"
    if [[ -n "$old_pid" ]] && kill -0 "$old_pid" 2>/dev/null; then
      if ps -p "$old_pid" -o args= 2>/dev/null | grep -q "main\.mjs"; then
        kill "$old_pid" 2>/dev/null || true
      fi
    fi
  fi
}

  if [[ "$ACTION" == "uninstall" ]]; then
  printf "\n⚡ Uninstalling AGY Hyper...\n"
  if [[ -x "${PLUGIN_DIR}/bin/agy-hyper" ]]; then
    "${PLUGIN_DIR}/bin/agy-hyper" menubar stop >/dev/null 2>&1 || true
    "${PLUGIN_DIR}/bin/agy-hyper" daemon stop >/dev/null 2>&1 || true
  elif [[ -x "${BIN_LINK}" ]]; then
    "${BIN_LINK}" menubar stop >/dev/null 2>&1 || true
    "${BIN_LINK}" daemon stop >/dev/null 2>&1 || true
  fi
  rm -f "${HOME}/.local/bin/agy-hyper-bar" 2>/dev/null || true
  rm -f "${HOME}/Library/LaunchAgents/com.agyhyper.menubar.plist" 2>/dev/null || true
  recycle_sidecar

  if [[ -L "$BIN_LINK" || -f "$BIN_LINK" ]]; then
    rm -f "$BIN_LINK"
    echo "✓ Removed CLI link: ${BIN_LINK}"
  fi
  if [[ -d "$PLUGIN_DIR" ]]; then
    rm -rf "$PLUGIN_DIR"
    echo "✓ Removed plugin directory: ${PLUGIN_DIR}"
  fi

  if [[ "$PURGE" -eq 1 ]]; then
    if [[ -d "$DATA_DIR" ]]; then
      rm -rf "$DATA_DIR"
      echo "✓ Purged runtime state & WAL snapshots: ${DATA_DIR}"
    fi
  else
    echo "ℹ Preserved user config, usage ledger & WAL snapshots at: ${DATA_DIR}"
    echo "  To remove all state as well, run: rm -rf \"${DATA_DIR}\""
  fi
  echo "✓ Uninstall complete."
  exit 0
fi

printf "\n⚡ Installing AGY Hyper (%s)...\n" "$VERSION"

OS="$(uname -s | tr '[:upper:]' '[:lower:]')"
ARCH="$(uname -m)"
case "$OS" in
  darwin) TARGET_OS="apple-darwin" ;;
  linux)  TARGET_OS="unknown-linux-musl" ;;
  *) echo "Unsupported OS: $OS"; exit 1 ;;
esac
case "$ARCH" in
  arm64|aarch64) TARGET_ARCH="aarch64" ;;
  x86_64|amd64)  TARGET_ARCH="x86_64" ;;
  *) echo "Unsupported arch: $ARCH"; exit 1 ;;
esac

TARGET="${TARGET_ARCH}-${TARGET_OS}"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

# Support local repo install when run from inside a clone (safe under `curl ... | bash` with `set -u`)
SCRIPT_SRC="${BASH_SOURCE[0]:-}"
SCRIPT_DIR=""
if [[ -n "$SCRIPT_SRC" && -f "$SCRIPT_SRC" ]]; then
  SCRIPT_DIR="$(cd "$(dirname "$SCRIPT_SRC")" && pwd)"
fi
if [[ -n "$SCRIPT_DIR" && -f "${SCRIPT_DIR}/Cargo.toml" && -d "${SCRIPT_DIR}/plugin" ]]; then
  echo "→ Local source checkout detected."
  if [[ "${AGY_HYPER_SKIP_BUILD:-0}" != "1" || ! -x "${SCRIPT_DIR}/target/release/agy-hyper" ]]; then
    echo "→ Building release binary via cargo..."
    (cd "$SCRIPT_DIR" && cargo build --release)
  fi
  "${SCRIPT_DIR}/target/release/agy-hyper" menubar stop >/dev/null 2>&1 || true
  "${SCRIPT_DIR}/target/release/agy-hyper" daemon stop >/dev/null 2>&1 || true
  mkdir -p "${PLUGIN_DIR}/bin" "${HOME}/.local/bin"
  rm -rf "${PLUGIN_DIR}/sidecars" "${PLUGIN_DIR}/rules" "${PLUGIN_DIR}/assets" "${PLUGIN_DIR}/mcp_apps"
  for item in "${SCRIPT_DIR}/plugin"/*; do
    [[ "$(basename "$item")" == "mcp_apps" ]] && continue
    cp -R "$item" "${PLUGIN_DIR}/"
  done
  if [[ -d "${SCRIPT_DIR}/plugin/mcp_apps" ]]; then
    mkdir -p "${PLUGIN_DIR}/mcp_apps"
    find "${SCRIPT_DIR}/plugin/mcp_apps" -maxdepth 1 -type f -name '*.html' -exec cp {} "${PLUGIN_DIR}/mcp_apps/" \;
  fi
  # Atomic fresh-inode replace: overwriting a running Mach-O binary in-place triggers SIGKILL on Apple Silicon.
  TMP_BIN="${PLUGIN_DIR}/bin/.agy-hyper.new.$$"
  cp "${SCRIPT_DIR}/target/release/agy-hyper" "${TMP_BIN}"
  chmod +x "${TMP_BIN}"
  mv -f "${TMP_BIN}" "${PLUGIN_DIR}/bin/agy-hyper"
  ln -sf "${PLUGIN_DIR}/bin/agy-hyper" "${BIN_LINK}"
  setup_macos_menubar "${SCRIPT_DIR}/macos/AGYHyperBar/main.swift"
  if [[ "$OBSERVE" -eq 1 ]]; then
    "${PLUGIN_DIR}/bin/agy-hyper" config profile observe >/dev/null 2>&1 || true
    echo "✓ Profile set to 'observe' (zero-intrusion cockpit only; switch anytime in Hyper Deck)."
  else
    echo "✓ Default profile: 'safe' (fast AST/ripgrep reads + passive WAL; native inline diffs preserved)."
  fi
  recycle_sidecar
  if command -v agy >/dev/null 2>&1; then
    agy plugin enable agy-hyper >/dev/null 2>&1 || true
    echo "✓ Detected Antigravity CLI (agy): enabled agy-hyper plugin."
  fi
  echo "✓ Installed local build to ${PLUGIN_DIR}"
  if pgrep -f "agy-hyper mcp" >/dev/null 2>&1; then
    echo "ℹ Running MCP server detected; reload plugin in Antigravity if you updated MCP tool handlers."
  fi
  "${PLUGIN_DIR}/bin/agy-hyper" doctor
  echo "⚡ Done! Open Antigravity and click AGY Hyper Deck in your side pane (or run: agy-hyper ui)."
  exit 0
fi

# Remote release install with mandatory SHA-256 verification
if [[ "$VERSION" == "latest" ]]; then
  BASE_URL="https://github.com/${REPO}/releases/latest/download"
else
  BASE_URL="https://github.com/${REPO}/releases/download/${VERSION}"
fi

ARCHIVE="agy-hyper-${TARGET}.tar.gz"
echo "→ Downloading ${ARCHIVE} + SHA256SUMS..."
curl -fsSL "${BASE_URL}/${ARCHIVE}" -o "${TMP_DIR}/${ARCHIVE}"
curl -fsSL "${BASE_URL}/SHA256SUMS" -o "${TMP_DIR}/SHA256SUMS"

EXPECTED="$(grep "  ${ARCHIVE}\$" "${TMP_DIR}/SHA256SUMS" | awk '{print $1}')"
if [[ -z "$EXPECTED" ]]; then
  echo "✗ Checksum entry for ${ARCHIVE} missing in SHA256SUMS. Aborting."
  exit 1
fi

if command -v shasum >/dev/null 2>&1; then
  ACTUAL="$(shasum -a 256 "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
else
  ACTUAL="$(sha256sum "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
fi

if [[ "$ACTUAL" != "$EXPECTED" ]]; then
  echo "✗ SHA-256 verification FAILED!"
  echo "  expected: $EXPECTED"
  echo "  actual  : $ACTUAL"
  exit 1
fi
echo "✓ SHA-256 verified (${ACTUAL:0:16}…)"

# Atomic stage + swap (never leaves half-installed plugin on failure)
STAGE_DIR="${TMP_DIR}/stage"
mkdir -p "$STAGE_DIR"
tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "$STAGE_DIR"
if [[ -d "${STAGE_DIR}/agy-hyper/mcp_apps" ]]; then
  find "${STAGE_DIR}/agy-hyper/mcp_apps" -mindepth 1 -maxdepth 1 ! -name '*.html' -exec rm -rf {} +
fi

mkdir -p "$(dirname "$PLUGIN_DIR")" "${HOME}/.local/bin"
if [[ -x "${PLUGIN_DIR}/bin/agy-hyper" ]]; then
  "${PLUGIN_DIR}/bin/agy-hyper" menubar stop >/dev/null 2>&1 || true
  "${PLUGIN_DIR}/bin/agy-hyper" daemon stop >/dev/null 2>&1 || true
fi
BACKUP_DIR="${PLUGIN_DIR}.bak.$$"
if [[ -d "$PLUGIN_DIR" ]]; then
  mv "$PLUGIN_DIR" "$BACKUP_DIR"
fi
if mv "${STAGE_DIR}/agy-hyper" "$PLUGIN_DIR"; then
  rm -rf "$BACKUP_DIR"
else
  [[ -d "$BACKUP_DIR" ]] && mv "$BACKUP_DIR" "$PLUGIN_DIR"
  echo "✗ Swap failed; previous installation restored."
  exit 1
fi

chmod +x "${PLUGIN_DIR}/bin/agy-hyper"
ln -sf "${PLUGIN_DIR}/bin/agy-hyper" "${BIN_LINK}"
if [[ ! -x "${PLUGIN_DIR}/bin/agy-hyper-bar" && -f "${PLUGIN_DIR}/macos/AGYHyperBar/main.swift" ]]; then
  setup_macos_menubar "${PLUGIN_DIR}/macos/AGYHyperBar/main.swift"
else
  setup_macos_menubar ""
fi
if [[ "$OBSERVE" -eq 1 ]]; then
  "${PLUGIN_DIR}/bin/agy-hyper" config profile observe >/dev/null 2>&1 || true
  echo "✓ Profile set to 'observe' (zero-intrusion cockpit only; switch anytime in Hyper Deck)."
else
  echo "✓ Default profile: 'safe' (fast AST/ripgrep reads + passive WAL; native inline diffs preserved)."
fi

recycle_sidecar

if command -v agy >/dev/null 2>&1; then
  agy plugin enable agy-hyper >/dev/null 2>&1 || true
  echo "✓ Detected Antigravity CLI (agy): enabled agy-hyper plugin."
  echo "  Tip: run 'agy-hyper cli-setup --apply' to attach the live terminal statusline."
fi

"${PLUGIN_DIR}/bin/agy-hyper" doctor
echo "⚡ Done! Open Antigravity and click AGY Hyper Deck in your side pane (or run: agy-hyper ui)."
