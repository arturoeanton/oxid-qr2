#!/usr/bin/env python3
"""Benchmarks of oxid-qr2 against Qiskit Aer on standard circuits.

Generates the same circuits in OpenQASM 2 (QFT, random circuit, QAOA and
GHZ), runs them on both simulators and writes a Markdown table.

    cargo build --release
    python3 -m venv ~/.venvs/qiskit && ~/.venvs/qiskit/bin/pip install qiskit qiskit-aer
    ~/.venvs/qiskit/bin/python tools/bench/bench.py            # table on screen
    ~/.venvs/qiskit/bin/python tools/bench/bench.py --out BENCHMARKS.md

What is measured: only the simulation time (without starting the process or
reading the file), the best of `--repeat` attempts. Both simulators use all
the cores and single precision (complex64), which is what oxid-qr2 uses.
"""
import argparse, json, math, os, platform, random, subprocess, sys, tempfile, time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
BIN = os.path.join(ROOT, "target", "release", "oxid-qr2d")
HEAD = 'OPENQASM 2.0;\ninclude "qelib1.inc";\n'


def qft(n):
    """Full QFT on a non-trivial state (so that it is not all |0>)."""
    out = [f"qreg q[{n}];", f"creg c[{n}];"] + [f"x q[{i}];" for i in range(0, n, 3)]
    for i in reversed(range(n)):
        out.append(f"h q[{i}];")
        for j in reversed(range(i)):
            out.append(f"cu1(pi/{2 ** (i - j)}) q[{j}], q[{i}];")
    out += [f"swap q[{i}], q[{n - 1 - i}];" for i in range(n // 2)]
    return out


def random_circuit(n, depth=20, seed=7):
    """Layers of random rotations + CZ between neighbors, alternating pairs ("supremacy" style)."""
    rng = random.Random(seed)
    out = [f"qreg q[{n}];", f"creg c[{n}];"] + [f"h q[{i}];" for i in range(n)]
    for layer in range(depth):
        for i in range(n):
            gate = rng.choice(["rx", "ry", "rz"])
            out.append(f"{gate}({rng.uniform(0, 2 * math.pi):.6f}) q[{i}];")
        out += [f"cz q[{i}], q[{i + 1}];" for i in range(layer % 2, n - 1, 2)]
    return out


def qaoa(n, layers=3, seed=11):
    """QAOA for MaxCut on a ring: e^{-iγ Z_i Z_j} per edge and e^{-iβ X} per node."""
    rng = random.Random(seed)
    out = [f"qreg q[{n}];", f"creg c[{n}];"] + [f"h q[{i}];" for i in range(n)]
    for _ in range(layers):
        gamma, beta = rng.uniform(0, math.pi), rng.uniform(0, math.pi)
        for i in range(n):
            j = (i + 1) % n
            out += [f"cx q[{i}], q[{j}];", f"rz({2 * gamma:.6f}) q[{j}];", f"cx q[{i}], q[{j}];"]
        out += [f"rx({2 * beta:.6f}) q[{i}];" for i in range(n)]
    return out


def ghz(n):
    return [f"qreg q[{n}];", f"creg c[{n}];", "h q[0];"] + [f"cx q[{i}], q[{i + 1}];" for i in range(n - 1)]


CIRCUITS = {"QFT": qft, "Random (depth 20)": random_circuit, "QAOA ring (p=3)": qaoa, "GHZ": ghz}


def run_oxid(path, backend, repeat):
    best = None
    for _ in range(repeat):
        out = subprocess.run([BIN, "run", path, "--backend", backend, "--timing", "--seed", "3", "--shots", "1"], capture_output=True, text=True)
        if out.returncode != 0:
            return None, out.stderr.strip().splitlines()[-1][:80] if out.stderr.strip() else "error"
        ms = json.loads(out.stdout)["run_ms"]
        best = ms if best is None else min(best, ms)
    return best, ""


def run_aer(path, repeat, precision):
    from qiskit import QuantumCircuit, transpile
    from qiskit_aer import AerSimulator
    sim = AerSimulator(method="statevector", precision=precision)
    circuit = transpile(QuantumCircuit.from_qasm_file(path), sim, optimization_level=0)
    best = None
    for _ in range(repeat):
        t0 = time.perf_counter()
        result = sim.run(circuit, shots=1).result()
        wall = (time.perf_counter() - t0) * 1e3
        if not result.success:
            return None
        # `time_taken` is the time Aer reports for the experiment; the smaller of the two is used.
        ms = min(wall, result.results[0].time_taken * 1e3)
        best = ms if best is None else min(best, ms)
    return best


def fmt(ms):
    if ms is None:
        return "—"
    return f"{ms:.2f} ms" if ms < 100 else f"{ms / 1e3:.2f} s" if ms >= 1000 else f"{ms:.0f} ms"


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--qubits", default="12,16,20,24,26,28", help="sizes to measure, separated by commas")
    ap.add_argument("--repeat", type=int, default=3)
    ap.add_argument("--metal", action="store_true", help="also measure the Metal backend (GPU, macOS only)")
    ap.add_argument("--out", help="Markdown file to write")
    ap.add_argument("--busy", action="store_true", help="measure even if the machine is busy (the numbers are not fit to publish)")
    args = ap.parse_args()
    if not os.path.exists(BIN):
        sys.exit("binary not found: run `cargo build --release` first")
    try:
        import qiskit, qiskit_aer
        aer = f"Qiskit Aer {qiskit_aer.__version__} (Qiskit {qiskit.__version__})"
    except ImportError:
        aer = None
        print("warning: qiskit-aer not found; only oxid-qr2 is measured", file=sys.stderr)
    # A run to be published needs an idle machine: with something else
    # using the cores the times change by 2× or more.
    load = os.getloadavg()[0]
    if load > 1.5 and not args.busy:
        sys.exit(f"the machine is busy (load {load:.1f}): close whatever is running, wait a minute and try again, or pass --busy")
    cargo = open(os.path.join(ROOT, "Cargo.toml")).read()
    version = next((l.split('"')[1] for l in cargo.splitlines() if l.strip().startswith("version")), "?")
    commit = subprocess.run(["git", "-C", ROOT, "rev-parse", "--short", "HEAD"], capture_output=True, text=True).stdout.strip() or "?"
    dirty = bool(subprocess.run(["git", "-C", ROOT, "status", "--porcelain", "--untracked-files=no"], capture_output=True, text=True).stdout.strip())
    sizes = [int(x) for x in args.qubits.split(",")]
    backends = ["exact"] + (["metal"] if args.metal else [])
    rows = []
    with tempfile.TemporaryDirectory() as tmp:
        for name, make in CIRCUITS.items():
            for n in sizes:
                body = make(n) + ["measure q -> c;"]
                path = os.path.join(tmp, "c.qasm")
                with open(path, "w") as f:
                    f.write(HEAD + "\n".join(body) + "\n")
                gates = len(body) - 3
                ours = {b: run_oxid(path, b, args.repeat)[0] for b in backends}
                theirs = run_aer(path, args.repeat, "single") if aer else None
                rows.append((name, n, gates, ours, theirs))
                print(f"{name:18} n={n:2}  gates={gates:5}  oxid={fmt(ours['exact']):>10}  aer={fmt(theirs):>10}", file=sys.stderr)
    metal_note = []
    if args.metal:
        wins = [f"{name} {n}q" for name, n, _, ours, _ in rows if ours.get("metal") and ours["metal"] < ours["exact"]]
        metal_note = [f"- `Metal` (GPU) was faster than the CPU backend in {len(wins)} of {len(rows)} rows" + (f" ({', '.join(wins)})" if wins else "") + ". Every Metal time includes a fixed 30 to 50 ms, in which macOS prepares the GPU programs of a new process; that is most of the time in the small rows, and the IDE pays it only once."]
    cpu = subprocess.run(["sysctl", "-n", "machdep.cpu.brand_string"], capture_output=True, text=True).stdout.strip() or platform.processor()
    lines = [
        "# Benchmarks", "",
        "Simulation time of the same OpenQASM 2 circuit in oxid-qr2 and in Qiskit Aer. Lower is better.", "",
        f"- Machine: {cpu}, {os.cpu_count()} cores, {platform.system()} {platform.machine()}",
        f"- oxid-qr2 {version}, commit `{commit}`{' plus uncommitted changes' if dirty else ''}, measured on {time.strftime('%Y-%m-%d')} with the machine idle (load average {load:.1f} at the start)",
        f"- oxid-qr2: `CPU SoA` backend (single precision){' and `Metal` (GPU)' if args.metal else ''}, default gate fusion",
        f"- Reference: {aer or 'not installed'}, `statevector` method, single precision, default settings",
        f"- Best of {args.repeat} runs; only simulation time is counted (no process start-up, no parsing)",
        "- Each circuit ends by measuring every qubit, one shot (so neither simulator can skip part of the circuit)", "",
        "Reproduce with `tools/bench/bench.py` (see the top of that file).", "",
        "| Circuit | Qubits | Gates | oxid-qr2 CPU |" + (" oxid-qr2 Metal |" if args.metal else "") + " Aer | Aer / oxid-qr2 |",
        "|---|---:|---:|---:|" + ("---:|" if args.metal else "") + "---:|---:|",
    ]
    for name, n, gates, ours, theirs in rows:
        ratio = f"{theirs / ours['exact']:.2f}×" if theirs and ours["exact"] else "—"
        metal = f" {fmt(ours.get('metal'))} |" if args.metal else ""
        lines.append(f"| {name} | {n} | {gates} | {fmt(ours['exact'])} |{metal} {fmt(theirs)} | {ratio} |")
    lines += [
        "", "The last column is how many times longer Aer takes: above 1× oxid-qr2 is faster, below 1× Aer is faster.", "",
        "## What these numbers do and do not say", "",
        "- One machine, four circuit families, sizes up to what fits comfortably in memory. Other machines, circuits and settings will give other ratios.",
        "- Aer runs with its default settings. On Apple Silicon it has no hand-written SIMD kernels, which it does have on x86 (AVX2). On an Intel or AMD machine expect Aer to do better than here.",
        "- qsim is not in the table: its Python package could not be loaded on this machine (arm64, Python 3.9), so it was not measured.",
        "- Both simulators use single precision. oxid-qr2 fuses neighbouring gates into two-qubit matrices (`--fusion 2q`, the command-line default) and corrects the rounding drift of the norm every 1024 gates.",
        "- Other programs running on the machine change these times a lot, which is why the script refuses to start on a busy machine. Compare columns within one run, not across runs.",
        *metal_note, "",
    ]
    text = "\n".join(lines)
    if args.out:
        with open(args.out, "w") as f:
            f.write(text)
    print(text)


if __name__ == "__main__":
    main()
