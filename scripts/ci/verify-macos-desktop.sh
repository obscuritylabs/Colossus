#!/bin/bash
# Exercise the bytes in the final archive on a runner without signing authority.
set -euo pipefail
umask 077
test "$#" -eq 1
test -f "$1"
test ! -L "$1"
test "${COLOSSUS_DESKTOP_TARGET:?}" = aarch64-apple-darwin
test "$(uname -m)" = arm64
# A user install must survive the browser sandbox's home-directory restrictions.
user_home=$(cd "${HOME:?}" && pwd -P)
installed=$(mktemp -d "$user_home/.colossus-verify.XXXXXXXX")
trap 'rm -rf "$installed"' EXIT
/usr/bin/ditto -x -k "$1" "$installed"
app="$installed/Colossus Desktop.app"
host="$app/Contents/Frameworks/Colossus Browser Host.app"

verify_identity() {
  local path=$1 identifier=$2 details
  test -d "$path"
  test ! -L "$path"
  /usr/bin/codesign --verify --deep --strict --verbose=2 "$path"
  details=$(/usr/bin/codesign -d --verbose=4 "$path" 2>&1)
  grep -Fxq "Identifier=$identifier" <<< "$details"
  case "${COLOSSUS_DESKTOP_RELEASE_CHANNEL:?}" in
    stable)
      [[ "${COLOSSUS_DESKTOP_TEAM_ID:?}" =~ ^[A-Z0-9]{10}$ ]] || exit 1
      grep -Fxq "TeamIdentifier=$COLOSSUS_DESKTOP_TEAM_ID" <<< "$details"
      grep -q '^Authority=Developer ID Application: ' <<< "$details"
      ;;
    developer_preview | validation_only)
      test "${COLOSSUS_DESKTOP_TEAM_ID:?}" = ADHOC
      grep -Fxq 'Signature=adhoc' <<< "$details"
      ;;
    *) exit 1 ;;
  esac
}

verify_identity "$app" com.obscuritylabs.colossus.desktop
verify_identity "$host" com.obscuritylabs.colossus.native-browser-host.preview
if [ "$COLOSSUS_DESKTOP_RELEASE_CHANNEL" = stable ]; then
  /usr/bin/xcrun stapler validate "$app"
  /usr/sbin/spctl --assess --type execute --verbose=2 "$app"
fi
node scripts/verify-desktop-bundle.mjs --app "$app" \
  --target "$COLOSSUS_DESKTOP_TARGET" --release-channel "$COLOSSUS_DESKTOP_RELEASE_CHANNEL"
python3 -I -B scripts/desktop-browser-macos.py verify --app "$app" --team-id "$COLOSSUS_DESKTOP_TEAM_ID"

unset COLOSSUS_DESKTOP_BROWSER_FUNCTIONAL_PREVIEW COLOSSUS_DESKTOP_UNSIGNED_APP
if [ "$COLOSSUS_DESKTOP_RELEASE_CHANNEL" != validation_only ]; then
  mkdir -m 0700 "$installed/home"
  /usr/bin/xcrun swift scripts/ci/verify-macos-launch.swift "$app" "$installed/home"
fi

# The external test launches the packaged host even on validation_only, where
# Managed Local deliberately refuses to start. A stale filter must fail CI.
COLOSSUS_MAC_BROWSER_TEST_APP="$app" cargo test --locked -p colossus-sandbox \
  --features macos-browser-functional-preview --lib installed_mac_browser \
  -- --ignored --nocapture | tee "$installed/installed-browser.log"
grep -Eq '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$installed/installed-browser.log"

# Exercise the actual patched worker through the native SDK and Core in a
# disposable workspace. The test owns only its UUID-scoped test credentials.
COLOSSUS_MAC_BROWSER_TEST_APP="$app" cargo test --locked -p colossus-sidecar \
  --features macos-browser-functional-preview --test native_lifecycle \
  packaged_mac_sidecar_opens_browser -- --ignored --exact --nocapture | tee "$installed/worker-browser.log"
grep -Eq '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$installed/worker-browser.log"
