"""Tests of oxid-qr2 for Qiskit. They need Qiskit and a built ``oxid-qr2d``:

    cargo build --release
    python -m unittest discover -s python/tests
"""
import math
import os
import sys
import unittest
import warnings

warnings.filterwarnings("ignore", category=DeprecationWarning)
sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))

import numpy as np  # noqa: E402
from qiskit import ClassicalRegister, QuantumCircuit, QuantumRegister, transpile  # noqa: E402
from qiskit.circuit import Clbit, Parameter  # noqa: E402
from qiskit.circuit.library import PermutationGate, XGate, get_standard_gate_name_mapping  # noqa: E402
from qiskit.quantum_info import Statevector  # noqa: E402

from oxid_qr2 import EstimatorV2, OxidQR2Backend, SamplerV2  # noqa: E402
from qiskit.quantum_info import SparsePauliOp  # noqa: E402
from oxid_qr2.backend import GATES  # noqa: E402


def distance(counts, probabilities, shots):
    """Total variation distance between measured counts and exact probabilities."""
    keys = set(counts) | set(probabilities)
    return sum(abs(counts.get(k, 0) / shots - probabilities.get(k, 0.0)) for k in keys) / 2


class Backend(unittest.TestCase):
    backend = OxidQR2Backend()

    def test_every_gate_gives_qiskits_probabilities(self):
        rng = np.random.default_rng(5)
        library = get_standard_gate_name_mapping()
        qc = QuantumCircuit(5)
        for q in range(5):
            qc.ry(0.3 + 0.5 * q, q)
        for name in GATES:
            if name in ("measure", "reset"):
                continue
            gate = library[name]
            params = [float(x) for x in rng.uniform(-2, 2, len(gate.params))]
            qubits = [int(q) for q in rng.choice(5, gate.num_qubits, replace=False)]
            qc.append(gate.base_class(*params) if params else gate.base_class(), qubits)
        exact = Statevector(qc).probabilities_dict()
        qc.measure_all()
        shots = 40_000
        counts = self.backend.run(qc, shots=shots, seed_simulator=3).result().get_counts()
        self.assertLess(distance(counts, exact, shots), 0.02)

    def test_registers_keep_qiskits_bit_order(self):
        qc = QuantumCircuit(QuantumRegister(3, "q"), ClassicalRegister(2, "a"), ClassicalRegister(1, "b"))
        qc.x(1)
        qc.x(2)
        qc.measure([0, 1, 2], [0, 1, 2])
        counts = self.backend.run(qc, shots=50).result().get_counts()
        self.assertEqual(counts, {"1 10": 50})

    def test_bits_outside_registers_and_registers_with_any_name(self):
        # Between registers, where `qasm3.dumps` does not write them.
        qc = QuantumCircuit(QuantumRegister(2, "q"), [Clbit()], ClassicalRegister(2, "r"), [Clbit()], ClassicalRegister(1, "z"))
        qc.x(0)
        qc.measure([0, 1, 0, 1, 0], [0, 1, 2, 3, 4])
        value = {int(k, 16) for k in self.backend.run(qc, shots=20).result().data()["counts"]}
        self.assertEqual(value, {0b10101})
        for name in ("if", "bit", "measure", "h", "U", "c-1", "meas 1", "θ", "pi", "_bit0"):
            qc = QuantumCircuit(QuantumRegister(2, "q"), ClassicalRegister(2, name))
            qc.x(1)
            qc.reset(0)
            qc.measure([0, 1], [0, 1])
            self.assertEqual(self.backend.run(qc, shots=20).result().get_counts(), {"10": 20}, name)
        # Two registers over the same bits.
        big = ClassicalRegister(3, "big")
        qc = QuantumCircuit(QuantumRegister(3, "q"), big, ClassicalRegister(name="part", bits=[big[2], big[0]]))
        qc.x(2)
        qc.measure(range(3), range(3))
        self.assertEqual(set(self.backend.run(qc, shots=20).result().data()["counts"]), {"0x4"})

    def test_gates_that_openqasm_cannot_write(self):
        qc = QuantumCircuit(3, 3)
        qc.x(0)
        qc.append(PermutationGate([2, 0, 1]), range(3))
        qc.append(XGate().control(1, annotated=True), [1, 2])
        exact = Statevector(qc).probabilities_dict()
        qc.measure(range(3), range(3))
        self.assertEqual(self.backend.run(qc, shots=20).result().get_counts(), {next(k for k, p in exact.items() if p > 0.5): 20})

    def test_waiting_changes_nothing(self):
        qc = QuantumCircuit(1, 1)
        qc.x(0)
        qc.delay(100, 0, "ns")
        qc.measure(0, 0)
        self.assertEqual(self.backend.run(transpile(qc, self.backend), shots=20).result().get_counts(), {"1": 20})

    def test_reset_does_not_move_the_bits(self):
        # oxid-qr2 measures `reset` into a bit of its own, which must not show.
        qc = QuantumCircuit(3, 3)
        qc.x(0)
        qc.reset(1)
        qc.x(2)
        qc.reset(2)
        qc.measure(range(3), range(3))
        self.assertEqual(self.backend.run(qc, shots=20).result().get_counts(), {"001": 20})

    def test_transpile_keeps_the_width_and_the_gates(self):
        qc = QuantumCircuit(4, 4)
        qc.h(0)
        qc.ecr(0, 3)
        qc.rzz(0.4, 1, 2)
        qc.measure(range(4), range(4))
        out = transpile(qc, self.backend, optimization_level=0)
        self.assertEqual(out.num_qubits, 4)
        self.assertEqual(dict(out.count_ops()), dict(qc.count_ops()))

    def test_decisions_on_measured_bits(self):
        # Teleportation with its corrections: the last bit is always 0.
        qc = QuantumCircuit(3, 3)
        qc.ry(1.1, 0)
        qc.h(1)
        qc.cx(1, 2)
        qc.cx(0, 1)
        qc.h(0)
        qc.measure(0, 0)
        qc.measure(1, 1)
        with qc.if_test((qc.clbits[1], 1)):
            qc.x(2)
        with qc.if_test((qc.clbits[0], 1)):
            qc.z(2)
        qc.ry(-1.1, 2)
        qc.measure(2, 2)
        counts = self.backend.run(qc, shots=2000).result().get_counts()
        self.assertTrue(all(bits[0] == "0" for bits in counts), counts)
        self.assertEqual(len(counts), 4)

    def test_if_else_reset_and_loops(self):
        qc = QuantumCircuit(2, 2)
        qc.h(0)
        qc.measure(0, 0)
        with qc.if_test((qc.clbits[0], 1)) as other:
            qc.x(1)
        with other:
            qc.reset(1)
        qc.measure(1, 1)
        counts = self.backend.run(qc, shots=1000).result().get_counts()
        self.assertEqual(set(counts), {"00", "11"})
        # A loop that flips a qubit three times, and one that repeats until a 0 is measured.
        loop = QuantumCircuit(1, 1)
        with loop.for_loop(range(3)):
            loop.x(0)
        loop.measure(0, 0)
        with loop.while_loop((loop.clbits[0], 1)):
            loop.x(0)
            loop.measure(0, 0)
        self.assertEqual(self.backend.run(loop, shots=100).result().get_counts(), {"0": 100})

    def test_memory_and_seeds(self):
        qc = QuantumCircuit(2, 2)
        qc.h(0)
        qc.cx(0, 1)
        qc.measure([0, 1], [0, 1])
        first = self.backend.run(qc, shots=300, seed_simulator=9, memory=True).result()
        again = self.backend.run(qc, shots=300, seed_simulator=9, memory=True).result()
        memory = first.get_memory()
        self.assertEqual(len(memory), 300)
        self.assertEqual(memory, again.get_memory())
        self.assertEqual({k: memory.count(k) for k in set(memory)}, first.get_counts())

    def test_each_simulator(self):
        qc = QuantumCircuit(3, 3)
        qc.h(0)
        qc.cx(0, 1)
        qc.cx(1, 2)
        qc.measure(range(3), range(3))
        for simulator in ("exact", "mps", "clifford", "hybrid"):
            counts = OxidQR2Backend(simulator).run(qc, shots=2000, seed_simulator=1).result().get_counts()
            self.assertEqual(set(counts), {"000", "111"}, simulator)

    def test_mistakes_are_explained(self):
        with self.assertRaisesRegex(ValueError, "Unknown simulator"):
            OxidQR2Backend("aer")
        qc = QuantumCircuit(1, 1)
        qc.measure(0, 0)
        with self.assertRaisesRegex(TypeError, "noise_model"):
            self.backend.run(qc, noise_model=None)
        free = QuantumCircuit(1, 1)
        free.rx(Parameter("angle"), 0)
        free.measure(0, 0)
        with self.assertRaisesRegex(ValueError, "angle"):
            self.backend.run(free)
        with self.assertRaisesRegex(ValueError, "shots"):
            self.backend.run(qc, shots=0)


class Sampler(unittest.TestCase):
    def test_a_drop_in_for_qiskit_runtime(self):
        theta = Parameter("θ")
        qc = QuantumCircuit(2)
        qc.ry(theta, 0)
        qc.cx(0, 1)
        qc.measure_all()
        sampler = SamplerV2(mode=OxidQR2Backend())
        result = sampler.run([(qc, [[0.0], [math.pi]])], shots=400).result()
        counts = result[0].data.meas
        self.assertEqual(counts.shape, (2,))
        self.assertEqual(counts[0].get_counts(), {"00": 400})
        self.assertEqual(counts[1].get_counts(), {"11": 400})

    def test_several_registers(self):
        qc = QuantumCircuit(QuantumRegister(2), ClassicalRegister(1, "alpha"), ClassicalRegister(1, "beta"))
        qc.x(1)
        qc.measure(0, 0)
        qc.measure(1, 1)
        data = SamplerV2().run([qc], shots=64).result()[0].data
        self.assertEqual(data.alpha.get_counts(), {"0": 64})
        self.assertEqual(data.beta.get_counts(), {"1": 64})


class Estimator(unittest.TestCase):
    def test_a_drop_in_for_qiskit_runtime(self):
        theta = Parameter("θ")
        qc = QuantumCircuit(2)
        qc.ry(theta, 0)
        qc.cx(0, 1)
        observables = [SparsePauliOp("ZZ"), SparsePauliOp("XX"), SparsePauliOp.from_list([("IZ", 0.5), ("II", 0.5)])]
        estimator = EstimatorV2(mode=OxidQR2Backend(), options={"default_precision": 0.01, "seed_simulator": 4})
        result = estimator.run([(qc, [[o] for o in observables], [[0.0], [math.pi / 2]])]).result()
        evs = result[0].data.evs
        self.assertEqual(evs.shape, (3, 2))
        exact = [[Statevector(qc.assign_parameters([t])).expectation_value(o).real for t in (0.0, math.pi / 2)] for o in observables]
        self.assertLess(float(np.max(np.abs(evs - np.array(exact)))), 0.05)
        self.assertTrue(np.all(result[0].data.stds < 0.03))


if __name__ == "__main__":
    unittest.main()
