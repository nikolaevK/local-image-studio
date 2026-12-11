#!/bin/bash
# Local Studio: one-time setup on a Mac.
#   ./scripts/setup.sh            check tools, install JS packages
#   ./scripts/setup.sh --engine   also create the engine's Python environment
#                                 (the same thing the app's "Set up engine" button does)
set -euo pipefail
cd "$(dirname "$0")/.."

APP_DATA="$HOME/Library/Application Support/com.localstudio.desktop"
# Pinned to the reviewed commit; keep in sync with DEFAULT_MFLUX_SPEC in studio.rs.
PINNED_MFLUX="mflux @ git+https://github.com/felix-ab/mflux@9bd12ded5edc438676453c09a48f152ed20a82b1"
MFLUX_SPEC="${IDEOGRAM_STUDIO_MFLUX:-$PINNED_MFLUX}"

ok=1
need() { # name, test command, how to install
  if eval "$2" >/dev/null 2>&1; then
    printf '  ok       %s\n' "$1"
  else
    printf '  MISSING  %s  ->  %s\n' "$1" "$3"
    ok=0
  fi
}

echo "Checking tools"
[ "$(uname -s)" = "Darwin" ] && [ "$(uname -m)" = "arm64" ] || echo "  note     this app targets Apple Silicon Macs"
need "Xcode command line tools" "xcode-select -p" "xcode-select --install"
need "Rust (cargo)" "command -v cargo" "https://rustup.rs"
need "Node.js 18+ (npm)" "command -v npm" "brew install node"
need "uv" "command -v uv" "brew install uv"
if [ "$ok" = 0 ]; then
  echo "Install what is missing, then run this script again."
  exit 1
fi

echo "Installing JS packages (exactly what package-lock.json names)"
npm ci --no-audit --no-fund

if [ "${1:-}" = "--engine" ]; then
  echo "Creating the engine environment in: $APP_DATA/venv"
  mkdir -p "$APP_DATA"
  PY="$APP_DATA/venv/bin/python3"
  rm -f "$APP_DATA/engine.installed"
  uv venv --python 3.12 --allow-existing "$APP_DATA/venv"
  if [ "$MFLUX_SPEC" = "$PINNED_MFLUX" ]; then
    # Every dependency at its pinned version and hash, then mflux itself at
    # its pinned commit, so nothing is resolved at install time.
    uv pip install --python "$PY" --require-hashes -r worker/engine-requirements.txt
    uv pip install --python "$PY" --no-deps "$MFLUX_SPEC"
  else
    uv pip install --python "$PY" "$MFLUX_SPEC" huggingface_hub pillow
  fi
  "$PY" worker/worker.py --versions | tee /dev/stderr | grep -q '"ideogram46": true' \
    || { echo "The installed mflux has no Ideogram 4.6 model."; exit 1; }
  # The app reads this to know setup finished, and for which mflux.
  printf '%s' "$MFLUX_SPEC" > "$APP_DATA/engine.installed"
fi

cat <<'MSG'

Ready.
  npm run app        start the app (first build takes a few minutes)
  npm run app:fake   start it with the placeholder engine (no model needed)
  npm run app:build  build Local Studio.app and a .dmg
MSG
