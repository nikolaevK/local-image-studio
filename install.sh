#!/bin/bash
# Local Studio: check tools, build the app from this checkout, copy it to Applications.
#   ./install.sh            the app only; set up the engine with its button (Models -> Set up engine)
#   ./install.sh --engine   also set up the engine from the terminal
exec "$(dirname "$0")/scripts/setup.sh" --install "$@"
