"""A Qiskit backend that runs circuits on the oxid-qr2 simulators.

Each circuit is written as OpenQASM 3 with ``qiskit.qasm3.dumps`` and run by
the ``oxid-qr2d`` program (``oxid-qr2d run <file> --shots N``). Nothing goes
over the network, and no server has to be running.
"""
from __future__ import annotations

import json
import os
import shutil
import subprocess
import tempfile
import time
import uuid
from typing import Optional

import numpy as np
from qiskit import QuantumCircuit, qasm3
from qiskit.circuit import ForLoopOp, IfElseOp, SwitchCaseOp, WhileLoopOp
from qiskit.circuit.library import get_standard_gate_name_mapping
from qiskit.providers import BackendV2, JobStatus, JobV1, Options
from qiskit.result import Result
from qiskit.transpiler import Target

from . import __version__

#: Gates of ``qiskit.circuit.library`` that oxid-qr2 imports exactly (each one
#: is checked against Qiskit's own state vector in the tests).
GATES = [
    "c3sx", "ccx", "ccz", "ch", "cp", "crx", "cry", "crz", "cs", "csdg", "cswap", "csx", "cu", "cu1", "cu3",
    "cx", "cy", "cz", "dcx", "ecr", "h", "id", "iswap", "p", "r", "rcccx", "rccx", "rx", "rxx", "ry", "ryy",
    "rz", "rzx", "rzz", "s", "sdg", "swap", "sx", "sxdg", "t", "tdg", "u", "u1", "u2", "u3", "x",
    "xx_minus_yy", "xx_plus_yy", "y", "z", "measure", "reset",
]

#: The simulators of oxid-qr2, as ``oxid-qr2d run --backend`` names them.
SIMULATORS = ("auto", "exact", "metal", "fp16", "hybrid", "mps", "camps", "clifford")


def find_binary(binary: Optional[str] = None) -> str:
    """The ``oxid-qr2d`` program: the one given, ``$OXID_QR2D``, the one on
    ``PATH``, or the one built in this repository (``target/release``)."""
    here = os.path.dirname(os.path.abspath(__file__))
    candidates = [binary, os.environ.get("OXID_QR2D"), shutil.which("oxid-qr2d"),
                  os.path.join(here, "..", "..", "target", "release", "oxid-qr2d")]
    for candidate in candidates:
        if candidate and os.path.isfile(candidate) and os.access(candidate, os.X_OK):
            return os.path.abspath(candidate)
    raise FileNotFoundError(
        "oxid-qr2d was not found. Build it with `cargo build --release`, put it on PATH, "
        "or set OXID_QR2D to its path.")


def _target() -> Target:
    # No number of qubits: the transpiler keeps each circuit as wide as it is,
    # instead of growing it to a device (as Qiskit's BasicSimulator does).
    target = Target(description="oxid-qr2 simulator", num_qubits=None)
    library = get_standard_gate_name_mapping()
    for name in GATES:
        target.add_instruction(library[name], properties=None, name=name)
    # Decisions on measured bits and loops: OpenQASM 3 control flow.
    target.add_instruction(IfElseOp, name="if_else")
    target.add_instruction(WhileLoopOp, name="while_loop")
    target.add_instruction(ForLoopOp, name="for_loop")
    target.add_instruction(SwitchCaseOp, name="switch_case")
    return target


def _program_bits(value: int, layout: list, circuit: QuantumCircuit) -> int:
    """The circuit's own classical bits, clbit i at bit i.

    oxid-qr2 adds bits of its own: ``_reset`` (where ``reset`` measures) and
    the variables of subroutines copied in at each call. Only the circuit's
    registers count, and the bits outside registers (which ``qasm3.dumps``
    names ``_bit0``, ``_bit1``…), in the order the circuit declares them,
    which is Qiskit's."""
    own = {reg.name for reg in circuit.cregs}
    out, width = 0, 0
    for register in layout:
        name = register["name"]
        if name not in own and not (name.startswith("_bit") and name[4:].isdigit()):
            continue
        size = register["size"]
        out |= ((value >> register["start"]) & ((1 << size) - 1)) << width
        width += size
    if width != circuit.num_clbits:
        raise RuntimeError(f"oxid-qr2 returned {width} classical bits for {circuit.name!r}, which has {circuit.num_clbits}.")
    return out


class OxidQR2Job(JobV1):
    """A finished run: oxid-qr2 runs synchronously, so the result is already there."""

    def __init__(self, backend, job_id: str, result: Result):
        super().__init__(backend, job_id)
        self._result = result

    def submit(self):
        return

    def result(self, timeout=None) -> Result:
        return self._result

    def status(self) -> JobStatus:
        return JobStatus.DONE


class OxidQR2Backend(BackendV2):
    """Runs Qiskit circuits on an oxid-qr2 simulator.

    >>> from oxid_qr2 import OxidQR2Backend
    >>> backend = OxidQR2Backend()                 # or OxidQR2Backend("mps")
    >>> counts = backend.run(circuit, shots=1000).result().get_counts()

    ``simulator`` is one of ``auto`` (it looks at the program and picks),
    ``exact``, ``metal``, ``fp16``, ``hybrid``, ``mps``, ``camps`` or
    ``clifford``.
    """

    def __init__(self, simulator: str = "auto", binary: Optional[str] = None):
        if simulator not in SIMULATORS:
            raise ValueError(f"Unknown simulator {simulator!r}: use one of {', '.join(SIMULATORS)}.")
        super().__init__(name=f"oxid_qr2_{simulator}", description=f"oxid-qr2 {simulator} simulator", backend_version=__version__)
        self._simulator = simulator
        self._binary = find_binary(binary)
        self._target = _target()

    @property
    def target(self) -> Target:
        return self._target

    @property
    def max_circuits(self):
        return None

    @classmethod
    def _default_options(cls) -> Options:
        # `memory`: one result per shot, as BackendSamplerV2 asks for.
        return Options(shots=1024, seed_simulator=None, memory=False)

    def run(self, run_input, **options) -> OxidQR2Job:
        circuits = [run_input] if isinstance(run_input, QuantumCircuit) else list(run_input)
        unknown = set(options) - set(self.options.__dict__)
        if unknown:
            raise TypeError(f"oxid-qr2 does not take the option(s) {', '.join(sorted(unknown))}.")
        shots = int(options.get("shots", self.options.shots))
        seed = options.get("seed_simulator", self.options.seed_simulator)
        memory = bool(options.get("memory", self.options.memory))
        if not 1 <= shots <= 100_000_000:
            raise ValueError("shots must be between 1 and 100,000,000.")
        start = time.time()
        rng = np.random.default_rng(seed)
        results = []
        for circuit in circuits:
            # A different seed for each circuit, the same for the same `seed_simulator`.
            results.append(self._run_one(circuit, shots, int(rng.integers(1, 2**31)), memory))
        job_id = str(uuid.uuid4())
        result = Result.from_dict({
            "backend_name": self.name, "backend_version": self.backend_version, "job_id": job_id,
            "results": results, "success": True, "status": "COMPLETED", "time_taken": time.time() - start,
        })
        return OxidQR2Job(self, job_id, result)

    def _run_one(self, circuit: QuantumCircuit, shots: int, seed: int, memory: bool) -> dict:
        start = time.time()
        with tempfile.TemporaryDirectory(prefix="oxid-qr2-") as folder:
            path = os.path.join(folder, "circuit.qasm")
            with open(path, "w") as f:
                f.write(qasm3.dumps(circuit, allow_aliasing=True))
            done = subprocess.run([self._binary, "run", path, "--shots", str(shots), "--seed", str(seed), "--backend", self._simulator],
                                  capture_output=True, text=True)
        if done.returncode:
            message = done.stderr.strip().removeprefix("error: ")
            raise RuntimeError(f"oxid-qr2 could not run {circuit.name!r}: {message}")
        report = json.loads(done.stdout)
        counts = {}
        for value, n in report["counts"].items():
            key = hex(_program_bits(int(value), report["layout"], circuit))
            counts[key] = counts.get(key, 0) + n
        data = {"counts": counts}
        if memory:
            # One outcome per shot, in a random order: the counts say how many of each.
            shuffled = np.repeat(list(counts), list(counts.values()))
            np.random.default_rng(seed).shuffle(shuffled)
            data["memory"] = shuffled.tolist()
        return {
            "shots": shots, "seed": seed, "success": True, "status": "DONE", "data": data,
            "time_taken": time.time() - start,
            "header": {
                "name": circuit.name, "n_qubits": circuit.num_qubits, "memory_slots": circuit.num_clbits,
                "creg_sizes": [[reg.name, reg.size] for reg in circuit.cregs],
                "clbit_labels": [[reg.name, i] for reg in circuit.cregs for i in range(reg.size)],
                "qreg_sizes": [[reg.name, reg.size] for reg in circuit.qregs],
                "global_phase": float(circuit.global_phase), "metadata": circuit.metadata or {},
                "strategy": report.get("strategy"),
            },
        }
