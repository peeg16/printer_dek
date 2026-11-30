#!/bin/bash
# DragonPrinter installer for macOS (Apple silicon and Intel).
#
#   curl -fsSL https://<this-site>/install-mac.sh | bash
#
# Downloads the latest DragonPrinter, puts it in Applications and opens it.
# Files downloaded with curl are not marked as "from the internet", so macOS
# opens the app without the "could not verify" warning a browser download gets.
set -euo pipefail

APP="DragonPrinter.app"
FILE="DragonPrinter_universal.app.tar.gz"
# Where the installers are published, in order of preference.
SOURCES=(
  "https://github.com/peeg16/dragonprinter-releases/releases/latest/download/$FILE"
  "https://github.com/peeg16/printer_dek/releases/latest/download/$FILE"
)

say() { printf '\033[1m%s\033[0m\n' "$*"; }
fail() { printf '\033[31mError: %s\033[0m\n' "$*" >&2; exit 1; }

[ "$(uname -s)" = "Darwin" ] || fail "this installer is for macOS. On Windows or Linux, use the download page."

# /Applications when we may write there (admin users), else ~/Applications.
DEST="${DRAGONPRINTER_DIR:-/Applications}"
if [ ! -w "$DEST" ]; then
  DEST="$HOME/Applications"
  mkdir -p "$DEST"
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

say "Downloading DragonPrinter…"
ok=""
for url in "${SOURCES[@]}"; do
  if curl -fL --progress-bar -o "$TMP/app.tar.gz" "$url"; then ok=1; break; fi
done
[ -n "$ok" ] || fail "could not download DragonPrinter. Check the internet connection and try again."

tar -xzf "$TMP/app.tar.gz" -C "$TMP" || fail "the download is damaged. Try again."
[ -d "$TMP/$APP" ] || fail "the download does not contain $APP."

# Close a running copy before replacing it.
if pgrep -f "$DEST/$APP/Contents/MacOS/" >/dev/null 2>&1; then
  say "Closing the running DragonPrinter…"
  osascript -e 'quit app "DragonPrinter"' >/dev/null 2>&1 || true
  sleep 2
fi

say "Installing to ${DEST}…"
rm -rf "${DEST:?}/$APP"
mv "$TMP/$APP" "$DEST/$APP"
xattr -dr com.apple.quarantine "$DEST/$APP" 2>/dev/null || true

if [ -z "${DRAGONPRINTER_NO_OPEN:-}" ]; then
  say "Opening DragonPrinter…"
  open "$DEST/$APP" || true
fi
say "Done. DragonPrinter is in ${DEST} and in Launchpad."
