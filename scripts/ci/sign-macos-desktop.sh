#!/bin/bash
# Only the protected stable-tag job imports these credentials. Never run the
# candidate on this runner. The installed browser test gets its own clean job.
set -euo pipefail
umask 077
test "${GITHUB_EVENT_NAME:?}" = push
[[ "${GITHUB_REF:?}" =~ ^refs/tags/v[0-9]+\.[0-9]+\.[0-9]+$ ]] || exit 1
test "${COLOSSUS_DESKTOP_RELEASE_CHANNEL:?}" = stable
[[ "${COLOSSUS_DESKTOP_TEAM_ID:?}" =~ ^[A-Z0-9]{10}$ ]] || exit 1
: "${DEVELOPER_ID_P12_BASE64:?Missing Developer ID certificate}"
: "${DEVELOPER_ID_P12_PASSWORD:?Missing Developer ID password}"
: "${NOTARY_API_KEY_BASE64:?Missing notarization key}"
: "${NOTARY_ISSUER_ID:?Missing notarization issuer}"
: "${NOTARY_KEY_ID:?Missing notarization key ID}"

# Keep secrets out of the packaging environment and the runner's login keychain.
certificate=$DEVELOPER_ID_P12_BASE64
password=$DEVELOPER_ID_P12_PASSWORD
api_key=$NOTARY_API_KEY_BASE64
issuer=$NOTARY_ISSUER_ID
key_id=$NOTARY_KEY_ID
unset DEVELOPER_ID_P12_BASE64 DEVELOPER_ID_P12_PASSWORD
unset NOTARY_API_KEY_BASE64 NOTARY_ISSUER_ID NOTARY_KEY_ID

temporary=$(cd "${RUNNER_TEMP:?}" && pwd -P)
test "${COLOSSUS_DESKTOP_UNSIGNED_APP:?}" = "$temporary/desktop-sign/Colossus Desktop.app"
old_keychains=()
while IFS= read -r path; do
  [[ "$path" = /* ]] || exit 1
  old_keychains+=("$path")
done < <(/usr/bin/security list-keychains -d user | sed -E 's/^[[:space:]]*"(.+)"[[:space:]]*$/\1/')
test "${#old_keychains[@]}" -gt 0
private=$(mktemp -d "$temporary/desktop-signing.XXXXXXXX")
keychain="$private/desktop.keychain-db"
cleanup() {
  local result=$?
  /usr/bin/security list-keychains -d user -s "${old_keychains[@]}" || result=1
  if [ -e "$keychain" ]; then
    /usr/bin/security delete-keychain "$keychain" || result=1
  fi
  rm -rf "$private" || result=1
  exit "$result"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

keychain_password=$(/usr/bin/openssl rand -hex 32)
/usr/bin/security create-keychain -p "$keychain_password" "$keychain"
/usr/bin/security set-keychain-settings -lut 3600 "$keychain"
/usr/bin/security unlock-keychain -p "$keychain_password" "$keychain"
/usr/bin/security list-keychains -d user -s "$keychain"
printf '%s' "$certificate" | /usr/bin/base64 -D > "$private/developer.p12"
/usr/bin/security import "$private/developer.p12" -k "$keychain" \
  -f pkcs12 -P "$password" -T /usr/bin/codesign
rm -f "$private/developer.p12"
/usr/bin/security set-key-partition-list -S apple-tool:,apple:,codesign: \
  -s -k "$keychain_password" "$keychain" >/dev/null
unset certificate password keychain_password

# Reject absent, ambiguous, expired or wrong-team signing identities.
identity=$(/usr/bin/security find-identity -v -p codesigning "$keychain" |
  awk -v team="$COLOSSUS_DESKTOP_TEAM_ID" 'index($0, "\"Developer ID Application: ") && index($0, "(" team ")\"") {print $2}')
[[ "$identity" =~ ^[A-F0-9]{40}$ ]] || {
  echo 'Expected exactly one valid Developer ID Application for the configured team' >&2
  exit 1
}

printf '%s' "$api_key" | /usr/bin/base64 -D > "$private/notary.p8"
/usr/bin/xcrun notarytool store-credentials colossus-release \
  --keychain "$keychain" --key "$private/notary.p8" --key-id "$key_id" --issuer "$issuer"
rm -f "$private/notary.p8"
unset api_key issuer key_id

# Only the public identity and temporary profile references cross into the
# trusted packaging scripts. No inherited runner state or updater secrets.
node_path=$(command -v node)
python_path=$(command -v python3)
/usr/bin/env -i \
  PATH="${node_path%/*}:${python_path%/*}:/usr/bin:/bin:/usr/sbin:/sbin" \
  HOME="$HOME" TMPDIR="$private/" \
  COLOSSUS_DESKTOP_TARGET="${COLOSSUS_DESKTOP_TARGET:?}" \
  COLOSSUS_DESKTOP_RELEASE_CHANNEL="$COLOSSUS_DESKTOP_RELEASE_CHANNEL" \
  COLOSSUS_DESKTOP_TEAM_ID="$COLOSSUS_DESKTOP_TEAM_ID" \
  COLOSSUS_DESKTOP_BROWSER_FUNCTIONAL_PREVIEW=1 \
  COLOSSUS_DESKTOP_SIGNING_IDENTITY="$identity" \
  COLOSSUS_DESKTOP_NOTARY_PROFILE=colossus-release \
  COLOSSUS_DESKTOP_NOTARY_KEYCHAIN="$keychain" \
  ./scripts/package-desktop-macos sign "$COLOSSUS_DESKTOP_UNSIGNED_APP"
