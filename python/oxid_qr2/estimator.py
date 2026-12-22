"""``EstimatorV2`` on oxid-qr2, with the same interface as Qiskit Runtime's.

    # from qiskit_ibm_runtime import EstimatorV2
    from oxid_qr2 import EstimatorV2

    estimator = EstimatorV2()
    result = estimator.run([(circuit, SparsePauliOp(["ZZ", "XX"]))]).result()
    print(result[0].data.evs)
"""
from __future__ import annotations

from typing import Optional

from qiskit.primitives import BackendEstimatorV2

from .backend import OxidQR2Backend


class EstimatorV2(BackendEstimatorV2):
    """Qiskit's ``BackendEstimatorV2`` on an oxid-qr2 simulator.

    Each observable is measured by sampling, as on a device: the precision is
    that of the number of shots (``default_precision``, 0.015625 unless set in
    ``options``). ``mode`` is accepted, like in ``qiskit_ibm_runtime.EstimatorV2``.
    """

    def __init__(self, mode: Optional[OxidQR2Backend] = None, *, backend: Optional[OxidQR2Backend] = None, options: Optional[dict] = None):
        super().__init__(backend=backend or mode or OxidQR2Backend(), options=options)
