"""oxid-qr2 for Qiskit: run Qiskit circuits on the oxid-qr2 simulators.

* ``OxidQR2Backend`` — a ``BackendV2``: ``transpile`` and ``backend.run``.
* ``SamplerV2`` — the same interface as ``qiskit_ibm_runtime.SamplerV2``.
* ``EstimatorV2`` — the same interface as ``qiskit_ibm_runtime.EstimatorV2``.

Both need the ``oxid-qr2d`` program (``cargo build --release``).
"""
__version__ = "0.1.0"

from .backend import OxidQR2Backend, find_binary  # noqa: E402
from .sampler import SamplerV2  # noqa: E402
from .estimator import EstimatorV2  # noqa: E402

__all__ = ["OxidQR2Backend", "SamplerV2", "EstimatorV2", "find_binary", "__version__"]
