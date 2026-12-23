#!/usr/bin/env python3
"""Compares our translation to IBM's native gates with Qiskit's.

The same circuits (the lessons that decide nothing while they run, and some
typical ones) are translated for a practice copy of a real chip by oxid-qr2 and
by `qiskit.transpile`, both with `cz`, `sx`, `x` and `rz` and the same
calibration. For each: two-qubit gates, layers of them, and the expected
success, the probability that no two-qubit gate and no readout fails. Nothing
is sent anywhere.

    cargo build --release
    ~/.venvs/qiskit/bin/python tools/compare_mapping.py [--device fake_fez] [--level 3] [words of names…]

Qiskit's result depends on a random seed: the table shows the median of five.
"""
import argparse, glob, hashlib, json, math, os, random, re, socket, statistics, subprocess, sys, tempfile, time, urllib.request, warnings
from concurrent.futures import ProcessPoolExecutor, ThreadPoolExecutor

warnings.filterwarnings("ignore")
import qiskit
from qiskit import QuantumCircuit, qasm3, transpile
from qiskit.circuit import Measure, Parameter
from qiskit.circuit.library import CZGate, QFT, RZGate, SXGate, XGate
from qiskit.circuit.random import random_circuit
from qiskit.transpiler import InstructionProperties, Target

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.environ.get("OXID_QR2D", os.path.join(ROOT, "target", "release", "oxid-qr2d"))
LESSONS = os.path.join(ROOT, "crates", "oxid-qr2d", "examples_qr2")
SEEDS = range(5)


def snapshot(device):
    return json.load(open(os.path.join(ROOT, "crates", "oxid-qr2d", "src", "practice", device + ".json")))


def target(chip):
    t = Target(num_qubits=chip["n_qubits"])
    pulses = {(q,): InstructionProperties(error=v[5], duration=chip["sx_seconds"]) for q, v in enumerate(chip["qubits"])}
    t.add_instruction(SXGate(), pulses)
    t.add_instruction(XGate(), dict(pulses))
    t.add_instruction(RZGate(Parameter("a")), {(q,): InstructionProperties(error=0, duration=0) for q in range(chip["n_qubits"])})
    t.add_instruction(Measure(), {(q,): InstructionProperties(error=v[2], duration=1e-6) for q, v in enumerate(chip["qubits"])})
    both = {}
    for a, b, error, seconds in chip["cz"]:
        both[(a, b)] = both[(b, a)] = InstructionProperties(error=error, duration=seconds)
    t.add_instruction(CZGate(), both)
    return t


def typical():
    rng = random.Random(7)
    def circuit(n):
        return QuantumCircuit(n, n)
    def ising(n, edges, layers):
        c = circuit(n)
        c.h(range(n))
        for k in range(layers):
            for a, b in edges:
                c.rzz(0.3 + k / 10, a, b)
            c.rx(0.7, range(n))
        return c
    out = {}
    c = circuit(20); c.h(0); [c.cx(i, i + 1) for i in range(19)]; out["GHZ chain, 20"] = c
    c = circuit(9); c.h(0); [c.cx(0, i) for i in range(1, 9)]; out["GHZ star, 9"] = c
    for n in (6, 10):
        c = circuit(n); c.x(0); c.compose(QFT(n).decompose(), inplace=True); out[f"QFT, {n}"] = c
    c = circuit(13); c.x(12); c.h(range(13)); [c.cx(i, 12) for i in range(0, 12, 2)]; c.h(range(12)); out["Bernstein-Vazirani, 12"] = c
    out["Ising ring, 12"] = ising(12, [(i, (i + 1) % 12) for i in range(12)], 3)
    out["Ising grid, 4x4"] = ising(16, [(4 * r + k, 4 * r + k + 1) for r in range(4) for k in range(3)] + [(4 * r + k, 4 * r + k + 4) for r in range(3) for k in range(4)], 2)
    for n in (10, 16):
        while True:  # a random graph with three edges per vertex
            ends = [v for v in range(n) for _ in range(3)]
            rng.shuffle(ends)
            edges = {tuple(sorted(p)) for p in zip(ends[::2], ends[1::2])}
            if len(edges) == 3 * n // 2 and all(a != b for a, b in edges):
                break
        out[f"QAOA, 3-regular, {n}"] = ising(n, sorted(edges), 1)
    c = circuit(10)  # ripple-carry adder: carry, a[4], b[4], out
    a, b = [1, 3, 5, 7], [2, 4, 6, 8]
    c.x([1, 5, 2]); carry = [0] + a[:-1]
    for i in range(4): c.cx(a[i], b[i]); c.cx(a[i], carry[i]); c.ccx(carry[i], b[i], a[i])
    c.cx(a[3], 9)
    for i in reversed(range(4)): c.ccx(carry[i], b[i], a[i]); c.cx(a[i], carry[i]); c.cx(carry[i], b[i])
    out["Adder, 4 bits"] = c
    for n in (8, 14):
        c = circuit(n)
        for _ in range(n):
            order = rng.sample(range(n), n)
            for i in range(0, n - 1, 2): c.ry(rng.random(), order[i]); c.cx(order[i], order[i + 1])
        out[f"Random pairs, {n}"] = c
    for c in out.values():
        c.measure(range(c.num_qubits), range(c.num_qubits))
    return {name: qasm3.dumps(transpile(c, basis_gates=["h", "x", "rx", "ry", "rz", "cx", "cp", "rzz", "ccx", "u"], optimization_level=0)) for name, c in out.items()}


def expected_success(chip, pairs, reads):
    cz = {frozenset(e[:2]): e[2] for e in chip["cz"]}
    return math.exp(sum(math.log1p(-min(cz[frozenset(p)], 0.999)) for p in pairs) + sum(math.log1p(-min(chip["qubits"][q][2], 0.999)) for q in reads))


def layers(pairs):
    at = {}
    for a, b in pairs:
        at[a] = at[b] = max(at.get(a, 0), at.get(b, 0)) + 1
    return max(at.values(), default=0)


def theirs(job):
    text, device, level, seed = job
    chip = snapshot(device)
    # Qiskit's side does not change while ours is being worked on: it is kept.
    key = hashlib.sha256(json.dumps([qiskit.__version__, chip, *job]).encode()).hexdigest()
    kept = os.path.join(tempfile.gettempdir(), "oxid-qr2-mapping", key + ".json")
    if os.path.exists(kept):
        return json.load(open(kept))
    c = transpile(qasm3.loads(text), target=target(chip), optimization_level=level, seed_transpiler=seed)
    index = {q: i for i, q in enumerate(c.qubits)}
    pairs = [tuple(index[q] for q in i.qubits) for i in c.data if i.operation.name == "cz"]
    reads = [index[i.qubits[0]] for i in c.data if i.operation.name == "measure"]
    result = len(pairs), layers(pairs), expected_success(chip, pairs, reads)
    os.makedirs(os.path.dirname(kept), exist_ok=True)
    with open(kept, "w") as f:
        json.dump(result, f)
    return result


class Server:
    def __enter__(self):
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            self.url = f"http://localhost:{s.getsockname()[1]}"
        env = dict(os.environ, OXID_QR2_CONFIG_DIR=tempfile.mkdtemp(prefix="oxid-qr2-"))
        self.process = subprocess.Popen([BIN, "--port", self.url.rsplit(":", 1)[1]], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        for _ in range(100):
            try:
                urllib.request.urlopen(self.url)
                return self
            except OSError:
                time.sleep(0.05)
        raise RuntimeError("the server did not start")

    def __exit__(self, *_):
        self.process.terminate()

    def prepare(self, source, device):
        body = json.dumps({"source": source, "backend": device, "fractional": False}).encode()
        request = urllib.request.Request(self.url + "/api/ibm/prepare", body, {"Content-Type": "application/json", "Origin": self.url})
        answer = json.load(urllib.request.urlopen(request))
        if not answer["ok"]:
            raise RuntimeError(answer["error"])
        return answer["value"]


def main():
    args = argparse.ArgumentParser()
    args.add_argument("--device", default="fake_kingston")
    args.add_argument("--level", type=int, default=3)
    args.add_argument("words", nargs="*")
    args = args.parse_args()
    chip = snapshot(args.device)
    circuits = {}
    for path in sorted(glob.glob(os.path.join(LESSONS, "*.q*"))):
        name = os.path.basename(path).rsplit(".", 1)[0]
        if name.startswith(("06b", "11_")):  # one does not fit; the other takes minutes
            continue
        exported = subprocess.run([BIN, "export", "--hardware", path], capture_output=True, text=True).stdout
        if re.search(r"\bif\b|\bwhile\b|\breset\b", exported) or not re.search(r"\bmeasure\b", exported) or not exported:
            continue
        circuits["Lesson " + name] = (open(path).read(), exported)
    circuits.update({name: (text, text) for name, text in typical().items()})
    wanted = {n: c for n, c in circuits.items() if not args.words or any(w.lower() in n.lower() for w in args.words)}

    print(f"{args.device}, Qiskit at optimization level {args.level} (median of {len(SEEDS)} seeds)\n")
    print("| Circuit | Two-qubit gates: ours | Qiskit | Layers: ours | Qiskit | Expected success: ours | Qiskit |\n|---|---|---|---|---|---|---|")
    ratios = []
    def ours_of(source):
        start = time.time()
        return server.prepare(source, args.device)["qasm"], time.time() - start
    workers = max(1, (os.cpu_count() or 4) // 2)
    with Server() as server, ProcessPoolExecutor(max_workers=workers) as pool, ThreadPoolExecutor(max_workers=workers) as threads:
        natives = {n: threads.submit(ours_of, c[0]) for n, c in wanted.items()}
        jobs = {n: [pool.submit(theirs, (c[1], args.device, args.level, s)) for s in SEEDS] for n, c in wanted.items()}
        for name in wanted:
            native, seconds = natives[name].result()
            pairs = [tuple(map(int, m)) for m in re.findall(r"\bcz \$(\d+), \$(\d+);", native)]
            ours = len(pairs), layers(pairs), expected_success(chip, pairs, [int(q) for q in re.findall(r"measure \$(\d+)", native)])
            q = [statistics.median(v) for v in zip(*(j.result() for j in jobs[name]))]
            print(f"| {name}{f' ({seconds:.1f} s)' if seconds > 1 else ''} | {ours[0]} | {q[0]:g} | {ours[1]} | {q[1]:g} | {100 * ours[2]:.1f} % | {100 * q[2]:.1f} % |", flush=True)
            if q[0]:
                ratios.append((ours[0] / q[0], ours[1] / q[1], ours[2] / max(q[2], 1e-300)))
    mean = [math.exp(statistics.mean(math.log(max(r[k], 1e-12)) for r in ratios)) for k in range(2)]
    print(f"\nOurs against Qiskit, geometric mean over {len(ratios)} circuits: {mean[0]:.2f} times the two-qubit gates, {mean[1]:.2f} times the layers.")
    print(f"Fewer or as many two-qubit gates in {sum(r[0] <= 1 for r in ratios)}, higher or equal expected success in {sum(r[2] >= 0.999 for r in ratios)}.")


if __name__ == "__main__":
    main()
