# Benchmarks

Simulation time of the same OpenQASM 2 circuit in oxid-qr2 and in Qiskit Aer. Lower is better.

- Machine: Apple M4, 10 cores, Darwin arm64
- oxid-qr2: `CPU SoA` backend (single precision) and `Metal` (GPU), default gate fusion
- Reference: Qiskit Aer 0.17.2 (Qiskit 2.2.3), `statevector` method, single precision, default settings
- Best of 3 runs; only simulation time is counted (no process start-up, no parsing)
- Each circuit ends by measuring every qubit, one shot (so neither simulator can skip part of the circuit)

Reproduce with `tools/bench/bench.py` (see the top of that file).

| Circuit | Qubits | Gates | oxid-qr2 CPU | oxid-qr2 Metal | Aer | Aer / oxid-qr2 |
|---|---:|---:|---:|---:|---:|---:|
| QFT | 12 | 88 | 0.13 ms | 7.15 ms | 0.19 ms | 1.45× |
| QFT | 16 | 150 | 3.94 ms | 10.91 ms | 3.29 ms | 0.84× |
| QFT | 20 | 227 | 25.38 ms | 61.70 ms | 62.15 ms | 2.45× |
| QFT | 24 | 320 | 326 ms | 1.44 s | 1.00 s | 3.08× |
| QFT | 26 | 373 | 1.56 s | 6.50 s | 4.30 s | 2.75× |
| QFT | 28 | 430 | 7.21 s | 28.88 s | 21.59 s | 3.00× |
| Random (depth 20) | 12 | 362 | 0.78 ms | 14.30 ms | 1.66 ms | 2.14× |
| Random (depth 20) | 16 | 486 | 8.25 ms | 18.72 ms | 16.63 ms | 2.01× |
| Random (depth 20) | 20 | 610 | 87.90 ms | 79.77 ms | 142 ms | 1.61× |
| Random (depth 20) | 24 | 734 | 889 ms | 1.76 s | 2.88 s | 3.24× |
| Random (depth 20) | 26 | 796 | 3.91 s | 8.03 s | 11.63 s | 2.97× |
| Random (depth 20) | 28 | 858 | 17.04 s | 39.97 s | 52.78 s | 3.10× |
| QAOA ring (p=3) | 12 | 156 | 0.47 ms | 9.03 ms | 0.84 ms | 1.78× |
| QAOA ring (p=3) | 16 | 208 | 3.76 ms | 15.41 ms | 2.66 ms | 0.71× |
| QAOA ring (p=3) | 20 | 260 | 38.61 ms | 48.90 ms | 44.86 ms | 1.16× |
| QAOA ring (p=3) | 24 | 312 | 367 ms | 824 ms | 1.05 s | 2.87× |
| QAOA ring (p=3) | 26 | 338 | 1.79 s | 4.07 s | 4.48 s | 2.50× |
| QAOA ring (p=3) | 28 | 364 | 9.05 s | 21.09 s | 19.08 s | 2.11× |
| GHZ | 12 | 12 | 0.08 ms | 6.86 ms | 0.08 ms | 1.06× |
| GHZ | 16 | 16 | 0.60 ms | 12.10 ms | 1.17 ms | 1.96× |
| GHZ | 20 | 20 | 4.27 ms | 24.68 ms | 17.85 ms | 4.18× |
| GHZ | 24 | 24 | 39.57 ms | 283 ms | 318 ms | 8.05× |
| GHZ | 26 | 26 | 217 ms | 1.29 s | 1.42 s | 6.52× |
| GHZ | 28 | 28 | 823 ms | 6.26 s | 5.88 s | 7.15× |

The last column is how many times longer Aer takes: above 1× oxid-qr2 is faster, below 1× Aer is faster.

## What these numbers do and do not say

- One machine, four circuit families, sizes up to what fits comfortably in memory. Other machines, circuits and settings will give other ratios.
- Aer runs with its default settings. On Apple Silicon it has no hand-written SIMD kernels, which it does have on x86 (AVX2). On an Intel or AMD machine expect Aer to do better than here.
- qsim is not in the table: its Python package could not be loaded on this machine (arm64, Python 3.9), so it was not measured.
- Both simulators use single precision. oxid-qr2 fuses neighbouring gates into two-qubit matrices (`--fusion 2q`, the command-line default) and corrects the rounding drift of the norm every 1024 gates.
- Other programs running on the machine change these times a lot; compare columns within one run, not across runs.
