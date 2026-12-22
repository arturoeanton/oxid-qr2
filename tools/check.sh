#!/bin/sh
# Everything that must pass before a commit: build, Rust tests, the IDE in a
# headless browser and (when the Qiskit environment exists) the comparison
# with Qiskit. Stops at the first failure.
set -e
cd "$(dirname "$0")/.."
cargo build --release --quiet
out=$(cargo test --workspace 2>&1) || { echo "$out" | grep -E "FAILED|panicked" -A4; echo "Rust tests failed"; exit 1; }
echo "Rust tests: $(echo "$out" | grep -c '\.\.\. ok') passed"
out=$(python3 tools/ui/test_ui.py 2>&1) || { echo "$out" | grep -E "FAIL"; echo "UI tests failed"; exit 1; }
echo "UI tests: $(echo "$out" | tail -1)"
PY="${QISKIT_PYTHON:-$HOME/.venvs/qiskit/bin/python}"
if [ -x "$PY" ]; then "$PY" tools/validar_con_qiskit.py | tail -1; fi
[ "$(wc -l < README.md)" = "$(wc -l < README.es.md)" ] || { echo "README.md and README.es.md have different lengths"; exit 1; }
echo "all checks passed"
