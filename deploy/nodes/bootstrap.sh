#!/usr/bin/env bash
# Adds an execution node without a manager address, certificate or incoming
# port. Beacon introduces the node to its manager; they connect directly when
# the networks allow it, and through Beacon otherwise, always over encryption
# that ends on the manager certificate pinned below. Run only on a trusted
# Linux machine or Mac.
start_gateway_linux() {
  cat > /etc/systemd/system/cairn-node-gateway.service.new <<'UNIT'
[Unit]
Description=Cairn node gateway to the manager
After=network-online.target
Wants=network-online.target
[Service]
Type=simple
ExecStart=/opt/cairn-gateway/cairn-node-gateway run
User=root
UMask=0077
Restart=always
RestartSec=5
[Install]
WantedBy=multi-user.target
UNIT
  if ! cmp -s /etc/systemd/system/cairn-node-gateway.service.new /etc/systemd/system/cairn-node-gateway.service 2>/dev/null; then
    mv /etc/systemd/system/cairn-node-gateway.service.new /etc/systemd/system/cairn-node-gateway.service
    CAIRN_GATEWAY_CHANGED=true
  else
    rm -f /etc/systemd/system/cairn-node-gateway.service.new
  fi
  systemctl daemon-reload
  systemctl enable cairn-node-gateway.service >/dev/null 2>&1
  # Restarting interrupts node transfers, which retry; skip it when nothing changed.
  if [[ $CAIRN_GATEWAY_CHANGED == true ]]; then
    systemctl restart cairn-node-gateway.service
  else
    systemctl start cairn-node-gateway.service
  fi
}

start_gateway_macos() {
  CAIRN_PLIST=/Library/LaunchDaemons/dev.cairn.node-gateway.plist
  cat > "$CAIRN_INSTALLER_TEMP" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>dev.cairn.node-gateway</string>
  <key>ProgramArguments</key>
  <array><string>/opt/cairn-gateway/cairn-node-gateway</string><string>run</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ThrottleInterval</key><integer>5</integer>
  <key>Umask</key><integer>63</integer>
  <key>StandardErrorPath</key><string>/var/log/cairn-node-gateway.log</string>
</dict>
</plist>
PLIST
  if ! cmp -s "$CAIRN_INSTALLER_TEMP" "$CAIRN_PLIST" 2>/dev/null; then
    install -m 0644 "$CAIRN_INSTALLER_TEMP" "$CAIRN_PLIST"
    CAIRN_GATEWAY_CHANGED=true
  fi
  # Restarting interrupts node transfers, which retry; skip it when nothing changed.
  if [[ $CAIRN_GATEWAY_CHANGED == true ]]; then
    launchctl bootout system/dev.cairn.node-gateway 2>/dev/null || true
  elif launchctl print system/dev.cairn.node-gateway >/dev/null 2>&1; then
    return
  fi
  launchctl enable system/dev.cairn.node-gateway
  # launchd refuses the service while its previous process exits.
  for _ in $(seq 1 50); do
    launchctl bootstrap system "$CAIRN_PLIST" 2>/dev/null && return
    sleep 0.2
  done
  fail 'launchd did not start the node gateway.'
}

main() {
  set -euo pipefail
  # macOS keeps the caller's PATH under sudo. Root must not run programs from it.
  [[ $OSTYPE != darwin* ]] || export PATH=/usr/bin:/bin:/usr/sbin:/sbin
  CAIRN_BEACON_ORIGIN=__CAIRN_BEACON_ORIGIN__
  CAIRN_GATEWAY_SHA256=__CAIRN_GATEWAY_SHA256__
  CAIRN_GATEWAY_MACOS_SHA256=__CAIRN_GATEWAY_MACOS_SHA256__
  CAIRN_GATEWAY=http://127.0.0.1:4319
  fail() { echo "Cairn node installer: $*" >&2; exit 1; }
  checksum() {
    if [[ $CAIRN_SYSTEM == macos ]]; then shasum -a 256 "$@"; else sha256sum "$@"; fi
  }

  [[ $# == 3 ]] || fail 'Copy the complete command from Machines → Add a machine.'
  CAIRN_INSTALLATION_ID=$1
  CAIRN_MANAGER_PIN=$3
  case $2 in
    firecracker) CAIRN_NODE_INSTALLER=install.sh ;;
    native) CAIRN_NODE_INSTALLER=native-install.sh ;;
    *) fail 'Copy the complete command from Machines → Add a machine.' ;;
  esac
  [[ $(id -u) == 0 ]] || fail 'Run the command with sudo bash.'
  case $(uname -s)-$(uname -m) in
    Linux-x86_64)
      CAIRN_SYSTEM=linux
      CAIRN_GATEWAY_PATH=/install/node-gateway
      CAIRN_LOGS='journalctl -u cairn-node-gateway'
      for command in curl sha256sum systemctl; do
        command -v "$command" >/dev/null || fail "Install $command before adding this machine."
      done
      ;;
    Darwin-arm64)
      CAIRN_SYSTEM=macos
      CAIRN_GATEWAY_PATH=/install/node-gateway/macos-arm64
      CAIRN_GATEWAY_SHA256=$CAIRN_GATEWAY_MACOS_SHA256
      CAIRN_LOGS='sudo cat /var/log/cairn-node-gateway.log'
      [[ $2 == native ]] || fail 'A Mac cannot isolate agents in virtual machines. Choose native execution in Cairn.'
      # Without these tools, /usr/bin/python3 only opens their installation window.
      xcode-select --print-path >/dev/null 2>&1 \
        || fail 'Install the Xcode Command Line Tools first: xcode-select --install'
      ;;
    *) fail 'An x86-64 Linux machine or a Mac with Apple silicon is required.' ;;
  esac
  [[ -n $CAIRN_GATEWAY_SHA256 ]] || fail 'This Beacon has no node gateway for this system. Enter a direct manager address in Cairn instead.'

  install -d -m 0755 /opt/cairn-gateway
  CAIRN_GATEWAY_TEMP=$(mktemp /opt/cairn-gateway/gateway.XXXXXX)
  CAIRN_INSTALLER_TEMP=$(mktemp /opt/cairn-gateway/installer.XXXXXX)
  trap 'rm -f "$CAIRN_GATEWAY_TEMP" "$CAIRN_INSTALLER_TEMP"' EXIT
  curl --fail --silent --show-error --proto '=https,http' --max-time 120 "$CAIRN_BEACON_ORIGIN$CAIRN_GATEWAY_PATH" > "$CAIRN_GATEWAY_TEMP" \
    || fail 'Cannot download the node gateway. Check outbound HTTPS connectivity.'
  echo "$CAIRN_GATEWAY_SHA256  $CAIRN_GATEWAY_TEMP" | checksum --check --status \
    || fail 'Node gateway checksum mismatch. Copy a fresh command from Cairn and retry.'
  chmod 0755 "$CAIRN_GATEWAY_TEMP"
  "$CAIRN_GATEWAY_TEMP" --version >/dev/null 2>&1 \
    || fail 'The node gateway does not run on this machine. Copy a fresh command from Cairn and retry.'

  CAIRN_GATEWAY_CHANGED=false
  if ! cmp -s "$CAIRN_GATEWAY_TEMP" /opt/cairn-gateway/cairn-node-gateway 2>/dev/null; then
    install -m 0755 "$CAIRN_GATEWAY_TEMP" /opt/cairn-gateway/cairn-node-gateway
    CAIRN_GATEWAY_CHANGED=true
  fi
  CAIRN_GATEWAY_CONFIGURED=$(/opt/cairn-gateway/cairn-node-gateway configure "$CAIRN_BEACON_ORIGIN" "$CAIRN_INSTALLATION_ID" "$CAIRN_MANAGER_PIN") || exit 1
  [[ $CAIRN_GATEWAY_CONFIGURED == unchanged ]] || CAIRN_GATEWAY_CHANGED=true
  start_gateway_"$CAIRN_SYSTEM"

  # The installer download doubles as the end-to-end check to the manager.
  CAIRN_STATUS=000
  for _ in $(seq 1 30); do
    CAIRN_STATUS=$(curl --silent --max-time 15 --output "$CAIRN_INSTALLER_TEMP" --write-out '%{http_code}' "$CAIRN_GATEWAY/internal/nodes/$CAIRN_NODE_INSTALLER" || true)
    [[ $CAIRN_STATUS == 200 ]] && break
    [[ $CAIRN_STATUS == 000 ]] || [[ $CAIRN_STATUS == 502 ]] || [[ $CAIRN_STATUS == 503 ]] || break
    sleep 1
  done
  if [[ $CAIRN_STATUS != 200 ]]; then
    CAIRN_REASON=$(python3 -I -c 'import json,sys
try: print(json.load(open(sys.argv[1])).get("error", ""))
except Exception: print("")' "$CAIRN_INSTALLER_TEMP")
    [[ $CAIRN_STATUS != 000 ]] || CAIRN_REASON='The node gateway did not start. Inspect: '"$CAIRN_LOGS"
    fail "Cannot reach the installation (HTTP $CAIRN_STATUS). ${CAIRN_REASON:-Check that the installation is online and up to date.}"
  fi
  bash "$CAIRN_INSTALLER_TEMP" "$CAIRN_GATEWAY"
}

main "$@"
