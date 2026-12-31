#!/bin/sh
set -eu

if [ "$#" -ne 2 ] || [ "$1" != --out-dir ]; then
  printf '%s\n' 'usage: sh build.sh --out-dir /absolute/output/directory' >&2
  exit 1
fi
case "$2" in /*) ;; *) printf '%s\n' 'output directory must be absolute' >&2; exit 1 ;; esac
if [ "$(uname -s)" != Darwin ]; then
  printf '%s\n' 'build.sh is for macOS; tools/mon_windows_runtime.py builds the Windows helper' >&2
  exit 1
fi
mon_diarization_source=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
mkdir -p "$2"
mon_diarization_output=$(CDPATH= cd -- "$2" && pwd)
# rustc.args holds the settings that the Windows build and check.sh use too.
rustc "@$mon_diarization_source/rustc.args" \
  "$mon_diarization_source/main.rs" -o "$mon_diarization_output/mon-diarization-helper"
codesign --force --sign - "$mon_diarization_output/mon-diarization-helper"
codesign --verify --strict "$mon_diarization_output/mon-diarization-helper"
printf '%s\n' "$mon_diarization_output/mon-diarization-helper"
