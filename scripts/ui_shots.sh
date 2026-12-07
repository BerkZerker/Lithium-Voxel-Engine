#!/usr/bin/env bash
# Renders of the GUI without the game (docs/systems/gui.md "Rendering the
# GUI without the game"): every menu screen, the HUD, the inventory, the
# radial menu and the console, rasterised on the CPU. No GPU, window or
# world required. One PNG per shot and a contact sheet (_sheet.png) per
# UI style, in target/ui-shots/<style>/.
#
#   scripts/ui_shots.sh                 every shot
#   scripts/ui_shots.sh pause           shots whose name contains "pause"
#
# Environment: UI_SHOTS_DIR (output), UI_SHOTS_SIZE (1920x1080),
# UI_SHOTS_SCALE (pixels per point, 1), UI_SHOTS_BACKDROP (a PNG, e.g. an
# F12 screenshot, behind the GUI instead of the painted hills).
set -euo pipefail
cd "$(dirname "$0")/.."

UI_SHOTS_ONLY="${1:-}" cargo test --release -p lithium-app --lib ui_shots::ui_shots \
    -- --ignored --exact --nocapture
