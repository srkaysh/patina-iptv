#!/usr/bin/env bash
# BoringSSL normally probes for host benchmark targets. They cannot be
# executed during an Android cross-build. Keep other CMake projects intact.
set -euo pipefail
if [[ ${1:-} == *boringssl* ]]; then
  set -- "$@" --fresh -DBUILD_TESTING=OFF -DANDROID_ABI="$PATINA_TUNNEL_ABI" -DANDROID_PLATFORM=android-26
fi
exec cmake "$@"
