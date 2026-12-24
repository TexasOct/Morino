#!/usr/bin/env bash
# Local developer build. Does not change Cargo or the macOS 13 distribution.
set -euo pipefail
here=$(cd -- "$(dirname -- "$0")" && pwd)
root=$(cd -- "$here/../../.." && pwd)
work="$root/target/termini"
upstream="$work/upstream"
rev=140238ec0d03ce0ad794765a6ceebcf2445f0894
mkdir -p "$work"
if [[ ! -d "$upstream/.git" ]]; then
    git clone https://github.com/hudsonkit/Termini.git "$upstream"
fi
if ! git -C "$upstream" cat-file -e "$rev^{commit}"; then
    git -C "$upstream" fetch origin "$rev"
fi
# Stage pristine inputs from the pinned object instead of mutating the clone.
staged="$work/bridge-package"
mkdir -p "$staged"
git -C "$upstream" archive "$rev" | tar -xf - -C "$staged"
cp "$here/OctariumBridge.swift" "$staged/Sources/Termini/"
python3 - "$staged" <<'PY'
from pathlib import Path
import sys

root = Path(sys.argv[1])

def replace(path, old, new, count=1):
    source = path.read_text()
    assert source.count(old) == count, (path, old)
    path.write_text(source.replace(old, new))

replace(root / 'Package.swift', 'name: "Termini",\n            targets:',
        'name: "Termini",\n            type: .dynamic,\n            targets:')
view = root / 'Sources/Termini/TerminiSurfaceView.swift'
replace(view, '    init(runtime: TerminiRuntime) {',
        '    var octariumDisplayOnly = false\n\n    init(runtime: TerminiRuntime) {')
replace(view, '        installKeyMonitor()', '        if !octariumDisplayOnly { installKeyMonitor() }')
replace(view, '        setSurfaceFocus(true)\n        updateSurfaceSize()',
        '        setSurfaceFocus(!octariumDisplayOnly)\n        updateSurfaceSize()')
replace(view, '    private func bringToFrontAndFocus() {',
        '    private func bringToFrontAndFocus() {\n        guard !octariumDisplayOnly else { return }')
runtime = root / 'Sources/Termini/TerminiRuntime.swift'
# Dedicated rendering library: Octarium alone handles clipboard and writes to
# the PTY. Keep a non-null no-op host writer so Ghostty never starts an exec PTY.
source = runtime.read_text()
start = source.index('            read_clipboard_cb:')
end = source.index('            write_to_host_cb:', start)
assert 'write_clipboard_cb:' in source[start:end]
# Preserve any other initializer fields between clipboard and host writer.
for old, new in [
    ('TerminiRuntime.readClipboard(userdata, location: location, state: state)', 'false'),
    ('TerminiRuntime.confirmReadClipboard(userdata, string: string, state: state)', '()'),
    ('TerminiRuntime.writeToHost(surfaceUserdata, bytes, count)', '()'),
]:
    replace(runtime, old, new)
source = runtime.read_text()
start = source.index('            write_clipboard_cb:')
end = source.index('\n            },', start)
source = source[:start] + '            write_clipboard_cb: { _, _, _, _, _ in' + source[end:]
runtime.write_text(source)
PY
swift build --package-path "$staged" --configuration release --product Termini
bin=$(swift build --package-path "$staged" --configuration release --show-bin-path)
ln -sfn "$bin/libTermini.dylib" "$work/libOctariumTermini.dylib"
printf '\nBridge: %s\n' "$work/libOctariumTermini.dylib"
