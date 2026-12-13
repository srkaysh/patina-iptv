#!/usr/bin/env bash
# Generate notices and an inventory from the locked dependency graph.
set -euo pipefail
cd "$(dirname "$0")/../.."
mkdir -p target/notices/nsh-tv
cargo about generate --fail --locked --config about.toml tools/ci/notices.hbs > target/notices/THIRD-PARTY.html
cargo metadata --locked --format-version 1 | python3 tools/ci/component-inventory.py Cargo.lock > target/notices/components.json
cp LICENSE crates/iptv-app/fonts/OFL.txt crates/iptv-cast/NOTICE-pyatv.md target/notices/
cp vendor/nsh-tv/LICENSE vendor/nsh-tv/README.md target/notices/nsh-tv/
python3 tools/ci/crypto-native-notices.py target/notices/native-crypto
# Candidate builds move the native shard before generating notices.
# Keep its NDK attribution with the inventory through the release merge.
for stage in target/android-native hosts/android/app/build/nsh; do
  if [[ -s "$stage/assets/notices/NDK-toolchain.txt" ]]; then
    cp "$stage/assets/notices/NDK-toolchain.txt" target/notices/
    break
  fi
done
runner_workspace=""
if [ -f crates/iptv-app/.nsh/rust-describe/Cargo.toml ]; then
  runner_workspace="crates/iptv-app/.nsh/rust-describe"
elif [ -f crates/iptv-app/.nsh/rust/Cargo.toml ]; then
  runner_workspace="crates/iptv-app/.nsh/rust"
fi
if [ -n "$runner_workspace" ]; then
  bash tools/ci/audit-runners.sh "$runner_workspace"
  cargo about generate --fail --locked --config about.toml --manifest-path "$runner_workspace/Cargo.toml" tools/ci/notices.hbs > target/notices/NSH-RUNNERS.html
  cargo metadata --locked --manifest-path "$runner_workspace/Cargo.toml" --format-version 1 | python3 tools/ci/component-inventory.py tools/ci/package.Cargo.lock > target/notices/runner-components.json
fi
