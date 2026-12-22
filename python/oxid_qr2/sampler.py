"""``SamplerV2`` on oxid-qr2, with the same interface as Qiskit Runtime's.

Code written for IBM hardware changes one line to run here::

    # from qiskit_ibm_runtime import SamplerV2
    from oxid_qr2 import SamplerV2

    sampler = SamplerV2()                 # or SamplerV2(mode=OxidQR2Backend("mps"))
    result = sampler.run([circuit], shots=1000).result()
    counts = result[0].data.meas.get_counts()
"""
from __future__ import annotations

from typing import Optional

from qiskit.primitives import BackendSamplerV2

from .backend import OxidQR2Backend


class SamplerV2(BackendSamplerV2):
    """Qiskit's ``BackendSamplerV2`` on an oxid-qr2 simulator.

    ``mode`` is accepted, like in ``qiskit_ibm_runtime.SamplerV2``: a backend
    (by default ``OxidQR2Backend()``). ``options`` are those of
    ``BackendSamplerV2`` (``default_shots``, ``seed_simulator``…).
    """

    def __init__(self, mode: Optional[OxidQR2Backend] = None, *, backend: Optional[OxidQR2Backend] = None, options: Optional[dict] = None):
        super().__init__(backend=backend or mode or OxidQR2Backend(), options=options)
