# oxid-qr2 for Qiskit

Runs Qiskit circuits on the [oxid-qr2](../README.md) simulators, on your computer.

```bash
cargo build --release          # from the repository root: builds oxid-qr2d
pip install ./python
```

```python
from qiskit import QuantumCircuit
from oxid_qr2 import OxidQR2Backend, SamplerV2

qc = QuantumCircuit(2)
qc.h(0)
qc.cx(0, 1)
qc.measure_all()

counts = OxidQR2Backend().run(qc, shots=1000).result().get_counts()

# Same interface as qiskit_ibm_runtime.SamplerV2: change only the import.
result = SamplerV2().run([qc], shots=1000).result()
print(result[0].data.meas.get_counts())
```

- `OxidQR2Backend(simulator="auto")` is a `BackendV2`. `simulator` is one of `auto`, `exact`, `metal`, `fp16`, `hybrid`, `mps`, `camps`, `clifford`. Options: `shots`, `seed_simulator`, `memory`.
- `SamplerV2(mode=None)` is Qiskit's `BackendSamplerV2` on that backend (by default `OxidQR2Backend()`).
- `EstimatorV2(mode=None)` is Qiskit's `BackendEstimatorV2` on it: expectation values measured by sampling, as on a device (`default_precision` sets the shots).
- `oxid-qr2d` is looked up in this order: the `binary` argument, `$OXID_QR2D`, `PATH`, and `target/release` of this repository.

Every circuit is written as OpenQASM 3 (`qasm3.dumps`, with aliases when registers share bits) and run by `oxid-qr2d run`; nothing goes over the network. Transpiled circuits work too: their physical qubits become one register. Supported: the 50 standard gates listed in `oxid_qr2/backend.py`, `measure`, `reset`, `barrier`, `delay` (it changes nothing) and control flow (`if_test` / `else`, `for_loop`, `while_loop`, `switch`). Any other gate is taken apart first, also without `transpile`. The counts have Qiskit's format: a space between registers, and bits outside them in their place. A circuit with parameters that have no value is refused, with their names. Noise models and `initial_statevector` are not supported.

Tests: `python -m unittest discover -s python/tests` (they need Qiskit and a built `oxid-qr2d`).
