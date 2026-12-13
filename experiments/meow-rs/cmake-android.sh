#!/usr/bin/env bash
# Avoid BoringSSL's host benchmark checks when cross-compiling.
if [[ "$1" != --* ]]; then
    set -- "$@" --fresh -DBUILD_TESTING=OFF -DANDROID_ABI=x86_64 -DANDROID_PLATFORM=android-26
fi
exec cmake "$@"
