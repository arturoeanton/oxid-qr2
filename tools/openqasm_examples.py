#!/usr/bin/env python3
"""Runs the examples of the OpenQASM specification on oxid-qr2.

The examples live in the specification's own repository; this script does not
download them. With a copy of it:

    git clone --depth 1 https://github.com/openqasm/openqasm.git /some/folder
    cargo build --release
    python3 tools/openqasm_examples.py /some/folder

Every example either runs, or fails for the reason written below. The script
fails when an example does something else: one that ran stops running, or one
that failed now fails for another reason (or runs: then update the list).
"""
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.environ.get("OXID_QR2D", os.path.join(ROOT, "target", "release", "oxid-qr2d"))

RUNS = "runs"
#: example → RUNS, or a piece of the error and why it is expected.
EXPECTED = {
    "adder.qasm": RUNS,
    "alignment.qasm": RUNS,
    "inverseqft1.qasm": RUNS,
    "inverseqft2.qasm": RUNS,
    "qec.qasm": RUNS,
    "qft.qasm": RUNS,
    "qpt.qasm": RUNS,
    "rb.qasm": RUNS,
    "teleport.qasm": RUNS,
    "arrays.qasm": ("#dim", "arrays of several dimensions"),
    "cphase.qasm": ("θ", "a fragment: it uses `q` without declaring it"),
    "defcal.qasm": ("declares no", "only pulse calibrations: no program to run"),
    "dd.qasm": ("`u` expects 3 parameter(s)", "the example calls `u` without its angles"),
    "gateteleport.qasm": ("`extern`", "calls a function defined outside the program"),
    "ipe.qasm": ("`angle` variable that changes at run time", "a run-time angle"),
    "msd.qasm": ("expected `(`", "calls a `def` without parentheses, like a gate"),
    "rus.qasm": ("initializing classical bits to a non-zero value", "bits that start at 1"),
    "scqec.qasm": ("`extern`", "calls a function defined outside the program"),
    "t1.qasm": ("`extern`", "calls a function defined outside the program"),
    "varteleport.qasm": ("joins separate qubits", "an alias that changes in each turn of a loop"),
    "vqe.qasm": ("`extern`", "calls a function defined outside the program"),
}


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    folder = os.path.join(sys.argv[1], "examples")
    found = sorted(f for f in os.listdir(folder) if f.endswith(".qasm"))
    surprises, runs = [], 0
    for name in found:
        done = subprocess.run([BIN, "run", os.path.join(folder, name), "--shots", "100"], capture_output=True, text=True, timeout=300)
        error = done.stderr.strip().splitlines()[0] if done.returncode else ""
        want = EXPECTED.get(name)
        if not error:
            runs += 1
            ok = want == RUNS
            print(f"  {'✔' if ok else '?'} {name}: runs")
        else:
            ok = isinstance(want, tuple) and want[0] in error
            why = want[1] if ok else error
            print(f"  {'·' if ok else '✗'} {name}: {why}")
        if not ok:
            surprises.append(name)
    missing = sorted(set(EXPECTED) - set(found))
    print(f"\n{runs} of {len(found)} examples run.")
    if missing:
        print("Not in this copy: " + ", ".join(missing))
    if surprises:
        print("Different from what is expected: " + ", ".join(surprises))
    sys.exit(1 if surprises else 0)


if __name__ == "__main__":
    main()
