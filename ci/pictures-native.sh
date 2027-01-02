#!/bin/bash
# Prepare a separate, CI-only entry point in a disposable checkout.
set -eu
mkdir -p dist
python3 ci/pictures.py --native-fixtures
cp ci/pictures-native.rs desktop/gui/src/pictures.rs
cat >> desktop/gui/Cargo.toml <<'TOML'

[dependencies.png]
version = "0.18"

[[bin]]
name = "pictures"
path = "src/pictures.rs"
TOML
