#!/usr/bin/env python3
"""Compares the noise model of the practice devices with Qiskit Aer.

    ~/.venvs/qiskit/bin/python tools/compare_noise.py [--device fake_fez]

Each program is sent to a practice device, which simulates it here with that
day's calibration. The same native circuit is then simulated by Aer, with its
density matrix and its own thermal relaxation, depolarizing and readout errors
built from the same calibration. The figure is the total variation distance
between the two histograms (0 = equal), next to the one expected from the
number of shots alone and to how far the ideal result is. Nothing goes to IBM.
"""
import argparse, json, math, os, re, sys, urllib.request

import numpy as np
from qiskit import QuantumCircuit, qasm3
from qiskit.quantum_info import average_gate_fidelity
from qiskit_aer import AerSimulator
from qiskit_aer.noise import NoiseModel, ReadoutError, depolarizing_error, thermal_relaxation_error

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import compare_mapping

SHOTS = 100_000
PROGRAMS = {
    "Bell pair": "qreg q[2]; creg c[2]; h q[0]; cnot q[0], q[1]; measure q -> c;",
    "GHZ, 6": "qreg q[6]; creg c[6]; h q[0]; for i in 0..5 { cnot q[i], q[i+1]; } measure q -> c;",
    "QFT there and back, 4": "qreg q[4]; creg c[4]; x q[1]; qft q; iqft q; measure q -> c;",
    "Echo of 200 gates": "qreg q[2]; creg c[2]; x q[0]; x q[1]; for i in 0..100 { cz q[0], q[1]; h q[1]; h q[0]; cz q[0], q[1]; h q[1]; h q[0]; } measure q -> c;",
    "Excited while another works": "qreg q[4]; creg c[4]; x q[0]; cnot q[0], q[1]; for i in 0..60 { cnot q[1], q[2]; ry(0.1) q[2]; cnot q[2], q[3]; ry(0.2) q[3]; } measure q -> c;",
    "Superposition through a readout": "qreg q[3]; creg c[3]; h q[0]; x q[1]; cnot q[1], q[2]; measure q[2] -> c[2]; cnot q[0], q[1]; h q[0]; measure q[0] -> c[0]; measure q[1] -> c[1];",
}


def ask(server, what, body):
    request = urllib.request.Request(f"{server.url}/api/ibm/{what}", json.dumps(body).encode(), {"Content-Type": "application/json", "Origin": server.url})
    answer = json.load(urllib.request.urlopen(request))
    if not answer["ok"]:
        raise RuntimeError(answer["error"])
    return answer["value"]


def reference(native, chip):
    """The native circuit with the errors of the calibration written in it."""
    used = list(dict.fromkeys(int(x) for x in re.findall(r"\$(\d+)", native)))
    text = re.sub(r"\$(\d+)", lambda m: f"q[{used.index(int(m[1]))}]", native)
    text = text.replace('include "stdgates.inc";', f'include "stdgates.inc";\nqubit[{len(used)}] q;')
    source = qasm3.loads(text)
    cz = {frozenset(e[:2]): e[2:] for e in chip["cz"]}
    out = QuantumCircuit(len(used), source.num_clbits)
    free, paid, started = [0.0] * len(used), [0.0] * len(used), [False] * len(used)
    relax = lambda q, t: thermal_relaxation_error(chip["qubits"][used[q]][0], min(chip["qubits"][used[q]][1], 2 * chip["qubits"][used[q]][0]), t)
    where = [[source.find_bit(q).index for q in i.qubits] for i in source.data]
    names = [i.operation.name for i in source.data]
    last = max(k for k, name in enumerate(names) if name != "measure")
    closing = None
    for k, (item, qubits) in enumerate(zip(source.data, where)):
        name = names[k]
        if name == "rz":
            out.append(item.operation, qubits)
            continue
        if name == "cz":
            error, seconds = cz[frozenset(used[q] for q in qubits)]
        else:
            error, seconds = chip["qubits"][used[qubits[0]]][5], chip["sx_seconds"]
        start = max(free[q] for q in qubits)
        if name == "measure":
            seconds = chip.get("read_seconds", 1.5e-6)
            if k > last:
                closing = max(free) if closing is None else closing
                start = closing
        for q in qubits:
            if started[q] and start > paid[q]:
                out.append(relax(q, start - paid[q]), [q])
            started[q], free[q] = True, start + seconds
            paid[q] = start + seconds if name == "measure" else start
        if name == "measure":
            out.measure(qubits[0], source.find_bit(item.clbits[0]).index)
            continue
        assert name in ("sx", "x", "cz"), name
        out.append(item.operation, qubits)
        # What the calibration says the gate fails, beyond what time already did.
        decay = relax(qubits[0], seconds)
        for q in qubits[1:]:
            decay = decay.expand(relax(q, seconds))
        size, kept = 2 ** len(qubits), average_gate_fidelity(decay)
        extra = min(1.0, max(0.0, (kept - (1 - error)) / (kept - 1 / size)))
        out.append(depolarizing_error(extra, len(qubits)), qubits)
    noise = NoiseModel()
    for q, p in enumerate(used):
        _, _, _, zero_given_one, one_given_zero, _ = chip["qubits"][p]
        noise.add_readout_error(ReadoutError([[1 - one_given_zero, one_given_zero], [zero_given_one, 1 - zero_given_one]]), [q])
    counts = AerSimulator(method="density_matrix", noise_model=noise).run(out, shots=SHOTS, seed_simulator=5).result().get_counts()
    return {bits.replace(" ", ""): k / SHOTS for bits, k in counts.items()}


def distance(a, b):
    return sum(abs(a.get(k, 0) - b.get(k, 0)) for k in set(a) | set(b)) / 2


def main():
    args = argparse.ArgumentParser()
    args.add_argument("--device", default="fake_kingston")
    args = args.parse_args()
    chip = compare_mapping.snapshot(args.device)
    print(f"{args.device}, {SHOTS:,} shots\n\n| Program | Model against Aer | From the shots alone | Ideal against Aer |\n|---|---|---|---|")
    worst = 0
    with compare_mapping.Server() as server:
        for name, source in PROGRAMS.items():
            base = {"source": source, "backend": args.device, "fractional": False}
            native = ask(server, "prepare", base)["qasm"]
            job = ask(server, "jobs", {**base, "shots": SHOTS, "max_seconds": 30, "local": True, "title": name, "ticket": name})
            rows = {series: {r["bits"].replace(" ", ""): (r[series] or 0) / SHOTS for r in job["rows"]} for series in ("model", "ideal")}
            theirs = reference(native, chip)
            chance = sum(math.sqrt(2 * p * (1 - p) / SHOTS / (2 * math.pi)) * 2 for p in theirs.values()) / 2
            ours = distance(rows["model"], theirs)
            worst = max(worst, ours - 3 * chance)
            print(f"| {name} | {100 * ours:.2f} % | {100 * chance:.2f} % | {100 * distance(rows['ideal'], theirs):.2f} % |")
    sys.exit("\nThe model and Aer differ." if worst > 0.002 else 0)


if __name__ == "__main__":
    main()
