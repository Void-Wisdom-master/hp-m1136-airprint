#!/usr/bin/env bash
# Single-entrypoint macOS deployment & verification helper for hp-m1136-airprint.
# Minimal public surface (anti-Hyrum's-Law): install | test-offline | status | uninstall
set -euo pipefail

if [ "$(id -u)" -eq 0 ]; then
  echo "[error] Do not run this script with sudo/root. It installs strictly in your user directory." >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

LABEL="com.local.m1136"
BIN_DIR="$HOME/.local/bin"
BIN_PATH="$BIN_DIR/m1136-airprint"
SHARE_DIR="$HOME/.local/share/m1136-airprint"
SB_USB_DST="$SHARE_DIR/m1136-usb.sb"
LOG_DIR="$HOME/Library/Logs/m1136-airprint"
PLIST_PATH="$HOME/Library/LaunchAgents/$LABEL.plist"
GUI_DOMAIN="gui/$(id -u)"

require_macos() {
  if [ "$(uname -s)" != "Darwin" ]; then
    echo "[error] This command must be run on macOS." >&2
    exit 1
  fi
}

require_cargo() {
  if ! command -v cargo >/dev/null 2>&1; then
    echo "[error] Rust toolchain (cargo) not found. Install via https://rustup.rs" >&2
    exit 1
  fi
}

cmd_install() {
  require_macos

  local src_bin=""
  if [ -x "$REPO_ROOT/prebuilt/m1136-airprint" ]; then
    echo "[1/3] Using prebuilt binary (zero Rust toolchain required)..."
    src_bin="$REPO_ROOT/prebuilt/m1136-airprint"
  else
    require_cargo
    echo "[1/4] Running workspace tests..."
    (cd "$REPO_ROOT" && cargo test --workspace)
    echo "[2/4] Building release binary with USB support..."
    (cd "$REPO_ROOT" && cargo build --release --features usb --bin m1136-airprint)
    src_bin="$REPO_ROOT/target/release/m1136-airprint"
  fi

  echo "[+] Installing single binary and sandbox profile to user directories..."
  mkdir -p "$BIN_DIR" "$SHARE_DIR" "$LOG_DIR" "$HOME/Library/LaunchAgents"
  install -m 0755 "$src_bin" "$BIN_PATH"
  install -m 0644 "$SCRIPT_DIR/m1136-usb.sb" "$SB_USB_DST"

  # Canonicalize paths so Seatbelt (sandbox-exec) resolves symlinks accurately
  local real_bin real_log real_sb
  real_bin="$(cd "$BIN_DIR" && pwd -P)/m1136-airprint"
  real_log="$(cd "$LOG_DIR" && pwd -P)"
  real_sb="$(cd "$SHARE_DIR" && pwd -P)/m1136-usb.sb"

  echo "[+] Registering sandboxed LaunchAgent ($LABEL)..."
  cat > "$PLIST_PATH" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>$LABEL</string>
  <key>ProgramArguments</key>
  <array>
    <string>/usr/bin/sandbox-exec</string>
    <string>-f</string>
    <string>$real_sb</string>
    <string>-D</string>
    <string>BIN_PATH=$real_bin</string>
    <string>-D</string>
    <string>DATA_DIR=$real_log</string>
    <string>$real_bin</string>
    <string>serve</string>
    <string>--no-mdns</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ThrottleInterval</key>
  <integer>10</integer>
  <key>StandardOutPath</key>
  <string>$real_log/stdout.log</string>
  <key>StandardErrorPath</key>
  <string>$real_log/stderr.log</string>
</dict>
</plist>
EOF

  launchctl bootout "$GUI_DOMAIN/$LABEL" >/dev/null 2>&1 || true
  launchctl bootstrap "$GUI_DOMAIN" "$PLIST_PATH"
  echo "[ok] Installed and started in macOS sandbox (loopback-only: 127.0.0.1:8631)."
  echo ""
  echo "Next (macOS Sequoia/Tahoe - immune to Local Network Privacy):"
  echo "  1. Remove any broken native USB M1136 queue in System Settings -> Printers & Scanners."
  echo "  2. Add Printer -> IP tab -> Address: 127.0.0.1:8631, Protocol: IPP, Queue: ipp/print"
  echo "     OR run:"
  echo "     sudo lpadmin -p HP-LaserJet-M1136 -E -v ipp://127.0.0.1:8631/ipp/print -m everywhere"
}

cmd_test_offline() {
  require_macos

  local test_bin=""
  if [ -x "$REPO_ROOT/prebuilt/m1136-airprint" ]; then
    echo "[1/2] Using prebuilt binary (zero Rust toolchain required)..."
    test_bin="$REPO_ROOT/prebuilt/m1136-airprint"
  else
    require_cargo
    echo "[1/2] Building release binary (offline, no USB)..."
    (cd "$REPO_ROOT" && cargo build --release --bin m1136-airprint)
    test_bin="$REPO_ROOT/target/release/m1136-airprint"
  fi

  local test_dir="/tmp/m1136-offline-test"
  mkdir -p "$test_dir"
  # Canonicalize /tmp -> /private/tmp so Seatbelt matches exact path
  local real_bin real_dir
  real_bin="$(cd "$(dirname "$test_bin")" && pwd -P)/$(basename "$test_bin")"
  real_dir="$(cd "$test_dir" && pwd -P)"

  echo "[2/2] Running under strict offline sandbox (Ctrl+C to stop)..."
  echo "      Browser check: http://127.0.0.1:8631/"
  exec /usr/bin/sandbox-exec \
    -f "$SCRIPT_DIR/m1136-offline.sb" \
    -D "BIN_PATH=$real_bin" \
    -D "DATA_DIR=$real_dir" \
    "$real_bin" serve --bind 127.0.0.1 --port 8631 --dump-dir "$real_dir" --no-mdns
}

cmd_status() {
  require_macos
  echo "=== LaunchAgent ==="
  launchctl print "$GUI_DOMAIN/$LABEL" 2>/dev/null | head -n 20 || echo "not loaded"
  echo "=== Listening socket (should be 127.0.0.1:8631 only) ==="
  lsof -nP -iTCP:8631 -sTCP:LISTEN 2>/dev/null || echo "not listening"
  echo "=== USB probe (read-only) ==="
  if [ -x "$BIN_PATH" ]; then
    "$BIN_PATH" probe || true
  else
    echo "binary not installed at $BIN_PATH"
  fi
  echo "=== Recent logs ==="
  if [ -f "$LOG_DIR/stderr.log" ]; then
    tail -n 15 "$LOG_DIR/stderr.log"
  fi
}

cmd_uninstall() {
  require_macos
  launchctl bootout "$GUI_DOMAIN/$LABEL" >/dev/null 2>&1 || true
  rm -f "$PLIST_PATH" "$BIN_PATH"
  rm -rf "$SHARE_DIR" "$LOG_DIR"
  echo "[ok] Uninstalled cleanly. Zero system files were ever modified."
}

case "${1:-}" in
  install)      cmd_install ;;
  test-offline) cmd_test_offline ;;
  status)       cmd_status ;;
  uninstall)    cmd_uninstall ;;
  *)
    echo "Usage: $0 {install|test-offline|status|uninstall}" >&2
    exit 1
    ;;
esac
