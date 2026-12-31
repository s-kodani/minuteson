#!/bin/sh
# Unit tests and a run against a stand-in C library, on macOS or Windows
# (Git Bash). No model, GPU or network.
set -eu

mon_diarization_source=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
case "$(uname -s)" in
  Darwin) mon_exe= mon_library=fake_nemo.dylib ;;
  MINGW* | MSYS*) mon_exe=.exe mon_library=fake_nemo.dll ;;
  *) printf '%s\n' 'diarization helper checks require macOS or Windows' >&2; exit 1 ;;
esac
mon_diarization_check=$(mktemp -d "${TMPDIR:-/tmp}/mon-diarization-check.XXXXXX")
trap 'rm -rf -- "$mon_diarization_check"' EXIT
# rustc is a native program on Windows and needs drive paths.
if command -v cygpath >/dev/null 2>&1; then
  mon_diarization_check_native=$(cygpath -m "$mon_diarization_check")
  mon_diarization_source=$(cygpath -m "$mon_diarization_source")
else
  mon_diarization_check_native=$mon_diarization_check
fi
mon_helper="$mon_diarization_check_native/mon-diarization-helper$mon_exe"
rustfmt --edition 2021 --check "$mon_diarization_source/main.rs" "$mon_diarization_source/fake_nemo.rs"
# The helper and its tests are built with the settings it ships with.
rustc "@$mon_diarization_source/rustc.args" -D warnings \
  "$mon_diarization_source/main.rs" -o "$mon_helper"
rustc --edition=2021 -D warnings --crate-type cdylib --crate-name fake_nemo \
  "$mon_diarization_source/fake_nemo.rs" -o "$mon_diarization_check_native/$mon_library"
rustc "@$mon_diarization_source/rustc.args" -D warnings --test "$mon_diarization_source/main.rs" \
  -o "$mon_diarization_check_native/helper-tests$mon_exe"
env MON_DIARIZATION_HELPER="$mon_helper" \
  MON_NEMO_FAKE_LIBRARY="$mon_diarization_check_native/$mon_library" \
  "$mon_diarization_check/helper-tests$mon_exe" --include-ignored
