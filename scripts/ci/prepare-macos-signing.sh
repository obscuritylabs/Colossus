#!/bin/bash
# No credentials here. Check both sides of the ditto boundary before signing.
set -euo pipefail
umask 077

temporary=$(cd "${RUNNER_TEMP:?}" && pwd -P)
artifact="$temporary/desktop-unsigned"
archive="$artifact/Colossus-Desktop-unsigned-aarch64-apple-darwin.zip"
destination="$temporary/desktop-sign"
test -f "$archive" && test ! -L "$archive" || exit 1
test -f "$artifact/expected-team-id.txt" && test ! -L "$artifact/expected-team-id.txt" || exit 1
test "$(cat "$artifact/expected-team-id.txt")" = "${COLOSSUS_DESKTOP_TEAM_ID:?}"
[[ "${UNSIGNED_SHA256:?}" =~ ^[0-9a-f]{64}$ ]] || exit 1
digest=$(/usr/bin/shasum -a 256 "$archive")
test "${digest%% *}" = "$UNSIGNED_SHA256"

protected_paths=(
  .github/workflows/release.yml
  scripts/ci/prepare-macos-signing.sh
  scripts/ci/sign-macos-desktop.sh
  scripts/ci/verify-macos-desktop.sh
  scripts/ci/verify-macos-launch.swift
  scripts/package-desktop-macos
  scripts/desktop-browser-macos.py
  scripts/desktop-browser-macos.entitlements.plist
  apps/desktop/src-tauri/dictation.entitlements.plist
  native/browser/mac/development.entitlements.plist
  native/browser/scripts/component.py
  native/browser/component/cef.lock.json
  scripts/write-desktop-bundle-manifest.mjs
  scripts/patch-desktop-manifest-binding.mjs
  scripts/verify-desktop-bundle.mjs
  scripts/verify-desktop-unsigned-archive.mjs
)
case "${COLOSSUS_DESKTOP_RELEASE_CHANNEL:?}" in
  stable)
    [[ "$COLOSSUS_DESKTOP_TEAM_ID" =~ ^[A-Z0-9]{10}$ ]] || exit 1
    [[ "${SOURCE_COMMIT:?}" =~ ^[0-9a-f]{40}$ ]] || exit 1
    git merge-base --is-ancestor "$SOURCE_COMMIT" HEAD
    git diff --exit-code --no-ext-diff "$SOURCE_COMMIT" HEAD -- "${protected_paths[@]}"
    ;;
  developer_preview | validation_only) test "$COLOSSUS_DESKTOP_TEAM_ID" = ADHOC ;;
  *) exit 1 ;;
esac

# Xcode's python3 can still be 3.9. Use only preinstalled interpreters on
# the signing runner, without installing packages or restoring branch caches.
node_command=$(command -v node)
node_dir=${node_command%/*}
python_path=
for interpreter in "$(command -v python3)" /opt/homebrew/bin/python3 \
  "${RUNNER_TOOL_CACHE:?}"/Python/3.1[2-4].*/arm64/bin/python3; do
  test -x "$interpreter" || continue
  if python_path=$("$interpreter" -I -B -c 'import os, sys
if sys.version_info < (3, 11):
    sys.exit(1)
print(os.path.realpath(sys.executable))'); then
    # A fallback Homebrew interpreter must not replace the pinned Node.js.
    export PATH="$node_dir:${interpreter%/*}:$PATH"
    printf '%s\n' "${interpreter%/*}" "$node_dir" >> "${GITHUB_PATH:?}"
    break
  fi
done
test -n "$python_path" || { echo 'Chromium signing requires Python 3.11+' >&2; exit 1; }
node_path=$(node -p 'require("node:fs").realpathSync(process.execPath)')
protected_paths+=("$python_path" "$node_path")
protected_hashes=()
for path in "${protected_paths[@]}"; do
  test -f "$path" && test ! -L "$path" || exit 1
  digest=$(/usr/bin/shasum -a 256 "$path")
  protected_hashes+=("${digest%% *}")
done

node ./scripts/verify-desktop-unsigned-archive.mjs --archive "$archive"
test ! -e "$destination"
test ! -L "$destination"
install -d -m 0700 "$destination"
/usr/bin/ditto -x -k "$archive" "$destination"

for index in "${!protected_paths[@]}"; do
  path=${protected_paths[$index]}
  test -f "$path" && test ! -L "$path" || exit 1
  digest=$(/usr/bin/shasum -a 256 "$path")
  test "${digest%% *}" = "${protected_hashes[$index]}"
done
node ./scripts/verify-desktop-unsigned-archive.mjs \
  --archive "$archive" --extracted-root "$destination"
app="$destination/Colossus Desktop.app"
test -d "$app"
test ! -L "$app"
printf 'COLOSSUS_DESKTOP_UNSIGNED_APP=%s\n' "$app" >> "${GITHUB_ENV:?}"
