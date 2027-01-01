# Source from a bash step of a workflow: `source tools/select-xcode.sh`.
# Exports DEVELOPER_DIR, here and for later steps, for the first Xcode whose Swift meets the
# package tools version, and stops the step when none does. macos-15 images may default to an
# older Xcode despite carrying 26.x.
swift_6_2_or_later() {
  python -c 'import re,sys; m=re.search(r"Swift version (\d+)\.(\d+)",sys.stdin.read()); sys.exit(0 if m and tuple(map(int,m.groups())) >= (6,2) else 1)'
}
for developer in "$(xcode-select -p)" /Applications/Xcode*.app/Contents/Developer; do
  if DEVELOPER_DIR="$developer" /usr/bin/swift --version | swift_6_2_or_later; then
    export DEVELOPER_DIR="$developer"
    echo "DEVELOPER_DIR=$developer" >> "$GITHUB_ENV"
    break
  fi
done
swift --version
swift --version | swift_6_2_or_later || { echo 'Swift 6.2 or later is required' >&2; exit 1; }
