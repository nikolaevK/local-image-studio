#!/bin/bash
# Local Studio: one-time setup on a Mac.
#   ./scripts/setup.sh             check tools, install JS packages
#   ./scripts/setup.sh --engine    also create the engine's Python environment
#                                  (the same thing the app's "Set up engine" button does)
#   ./scripts/setup.sh --install   also build Local Studio.app and copy it to Applications
#                                  (what ./install.sh runs)
set -euo pipefail
cd "$(dirname "$0")/.."

ENGINE=0
INSTALL=0
for arg in "$@"; do
  case "$arg" in
    --engine) ENGINE=1 ;;
    --install) INSTALL=1 ;;
    *) echo "Unknown option: $arg (expected --engine and/or --install)"; exit 2 ;;
  esac
done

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
need "Rust (cargo)" "command -v cargo" "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y   then: . \"\$HOME/.cargo/env\""
need "Node.js 18+ (npm)" "command -v npm" "brew install node   (or the installer from nodejs.org)"
need "uv" "command -v uv" "brew install uv   (or: curl -LsSf https://astral.sh/uv/install.sh | sh)"
if [ "$ok" = 0 ]; then
  echo "Install what is missing, then run this script again."
  exit 1
fi

echo "Installing JS packages (exactly what package-lock.json names)"
npm ci --no-audit --no-fund

if [ "$ENGINE" = 1 ]; then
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

if [ "$INSTALL" = 1 ]; then
  echo "Building Local Studio.app (the first build takes a few minutes)"
  npx tauri build --bundles app
  DEST="/Applications"
  [ -w "$DEST" ] || { DEST="$HOME/Applications"; mkdir -p "$DEST"; }
  rm -rf "$DEST/Local Studio.app"
  cp -R "target/release/bundle/macos/Local Studio.app" "$DEST/"
  cat <<MSG

Installed: $DEST/Local Studio.app
  open "$DEST/Local Studio.app"
Then, in the app: Models -> Set up engine, then Download a build, then Studio -> Generate.
MSG
  exit 0
fi

cat <<'MSG'

Ready.
  ./install.sh       build Local Studio.app and copy it to Applications
  npm run app        start the app from source (first build takes a few minutes)
  npm run app:fake   start it with the placeholder engine (no model needed)
MSG
