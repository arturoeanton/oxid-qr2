#!/bin/sh
# Everything that must pass before a commit: build, Rust tests, the IDE in a
# headless browser and (when the Qiskit environment exists) the comparison
# with Qiskit and the tests of the Qiskit package in python/. After the build the three run at the same time; the output of
# the ones that fail is shown at the end.
cd "$(dirname "$0")/.." || exit 1
cargo build --release --quiet || exit 1
python3 tools/notices.py --check || exit 1
python3 tools/make_qr2_inc.py --check || exit 1
PY="${QISKIT_PYTHON:-$HOME/.venvs/qiskit/bin/python}"
OUT=$(mktemp -d) || exit 1
trap 'rm -rf "$OUT"' EXIT

cargo test --workspace --no-fail-fast > "$OUT/rust" 2>&1 & rust=$!
uis=
for part in 1 2 3 4 5; do python3 tools/ui/test_ui.py --part $part/5 > "$OUT/ui$part" 2>&1 & uis="$uis $!"; done
if [ -x "$PY" ]; then
  "$PY" tools/compare_with_qiskit.py > "$OUT/qiskit" 2>&1 & qiskit=$!
  "$PY" -W ignore tools/compare_noise.py > "$OUT/noise" 2>&1 & noise=$!
  "$PY" -m unittest discover -s python/tests > "$OUT/package" 2>&1 & package=$!
fi

failed=0
if wait $rust; then echo "Rust tests: $(grep -c '\.\.\. ok' "$OUT/rust") passed"
else grep -E "^error|FAILED|panicked" -A4 "$OUT/rust"; echo "Rust tests failed"; failed=1; fi
part=0
for ui in $uis; do
  part=$((part + 1))
  if wait $ui; then echo "UI tests, part $part: $(tail -1 "$OUT/ui$part")"
  else grep "FAIL" "$OUT/ui$part" || tail -20 "$OUT/ui$part"; echo "UI tests failed"; failed=1; fi
done
if [ -n "$qiskit" ]; then
  if wait $qiskit; then echo "Qiskit: $(tail -1 "$OUT/qiskit")"
  else cat "$OUT/qiskit"; echo "Qiskit comparison failed"; failed=1; fi
  if wait $noise; then echo "Noise model: the same as Qiskit Aer's"
  else cat "$OUT/noise"; echo "Noise comparison failed"; failed=1; fi
  if wait $package; then echo "Qiskit package: $(grep -E '^Ran' "$OUT/package")"
  else tail -30 "$OUT/package"; echo "Qiskit package tests failed"; failed=1; fi
else echo "Qiskit: skipped (no environment at $PY)"; fi
[ $failed = 0 ] && echo "all checks passed"
exit $failed
