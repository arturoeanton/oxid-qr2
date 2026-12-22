# Benchmarks

Simulation time of the same OpenQASM 2 circuit in oxid-qr2 and in Qiskit Aer. Lower is better.

- Machine: Apple M4, 10 cores, Darwin arm64
- oxid-qr2 0.1.0, commit `cd371f4`, measured on 2026-12-22 with the machine idle (load average 1.3 at the start)
- oxid-qr2: `CPU SoA` backend (single precision) and `Metal` (GPU), default gate fusion
- Reference: Qiskit Aer 0.17.2 (Qiskit 2.2.3), `statevector` method, single precision, default settings
- Best of 3 runs; only simulation time is counted (no process start-up, no parsing)
- Each circuit ends by measuring every qubit, one shot (so neither simulator can skip part of the circuit)

Reproduce with `tools/bench/bench.py` (see the top of that file).

| Circuit | Qubits | Gates | oxid-qr2 CPU | oxid-qr2 Metal | Aer | Aer / oxid-qr2 |
|---|---:|---:|---:|---:|---:|---:|
| QFT | 12 | 88 | 0.16 ms | 33.24 ms | 0.17 ms | 1.08× |
| QFT | 16 | 150 | 0.52 ms | 39.95 ms | 2.81 ms | 5.43× |
| QFT | 20 | 227 | 6.09 ms | 43.54 ms | 52.24 ms | 8.58× |
| QFT | 24 | 320 | 120 ms | 205 ms | 1.03 s | 8.61× |
| QFT | 26 | 373 | 549 ms | 792 ms | 3.88 s | 7.07× |
| QFT | 28 | 430 | 2.94 s | 3.33 s | 17.73 s | 6.02× |
| Random (depth 20) | 12 | 362 | 0.37 ms | 42.61 ms | 1.30 ms | 3.47× |
| Random (depth 20) | 16 | 486 | 1.16 ms | 36.49 ms | 8.61 ms | 7.41× |
| Random (depth 20) | 20 | 610 | 14.60 ms | 56.22 ms | 136 ms | 9.29× |
| Random (depth 20) | 24 | 734 | 271 ms | 280 ms | 2.39 s | 8.83× |
| Random (depth 20) | 26 | 796 | 1.27 s | 1.03 s | 9.35 s | 7.36× |
| Random (depth 20) | 28 | 858 | 6.53 s | 4.62 s | 49.87 s | 7.64× |
| QAOA ring (p=3) | 12 | 156 | 0.34 ms | 56.55 ms | 0.69 ms | 2.02× |
| QAOA ring (p=3) | 16 | 208 | 0.48 ms | 42.63 ms | 2.67 ms | 5.54× |
| QAOA ring (p=3) | 20 | 260 | 4.77 ms | 50.09 ms | 41.09 ms | 8.61× |
| QAOA ring (p=3) | 24 | 312 | 95.76 ms | 133 ms | 818 ms | 8.55× |
| QAOA ring (p=3) | 26 | 338 | 524 ms | 437 ms | 3.60 s | 6.87× |
| QAOA ring (p=3) | 28 | 364 | 2.28 s | 1.72 s | 15.81 s | 6.93× |
| GHZ | 12 | 12 | 0.14 ms | 57.89 ms | 0.08 ms | 0.55× |
| GHZ | 16 | 16 | 0.24 ms | 42.80 ms | 0.79 ms | 3.33× |
| GHZ | 20 | 20 | 1.30 ms | 43.89 ms | 13.22 ms | 10.18× |
| GHZ | 24 | 24 | 22.29 ms | 72.10 ms | 240 ms | 10.77× |
| GHZ | 26 | 26 | 105 ms | 146 ms | 1.12 s | 10.70× |
| GHZ | 28 | 28 | 472 ms | 477 ms | 5.06 s | 10.72× |

The last column is how many times longer Aer takes: above 1× oxid-qr2 is faster, below 1× Aer is faster.

## What these numbers do and do not say

- One machine, four circuit families, sizes up to what fits comfortably in memory. Other machines, circuits and settings will give other ratios.
- Aer runs with its default settings. On Apple Silicon it has no hand-written SIMD kernels, which it does have on x86 (AVX2). On an Intel or AMD machine expect Aer to do better than here.
- qsim is not in the table: its Python package could not be loaded on this machine (arm64, Python 3.9), so it was not measured.
- Both simulators use single precision. oxid-qr2 fuses neighbouring gates into two-qubit matrices (`--fusion 2q`, the command-line default) and corrects the rounding drift of the norm every 1024 gates.
- Other programs running on the machine change these times a lot, which is why the script refuses to start on a busy machine. Compare columns within one run, not across runs.
- `Metal` (GPU) was faster than the CPU backend in 4 of 24 rows (Random (depth 20) 26q, Random (depth 20) 28q, QAOA ring (p=3) 26q, QAOA ring (p=3) 28q). Every Metal time includes a fixed 30 to 50 ms, in which macOS prepares the GPU programs of a new process; that is most of the time in the small rows, and the IDE pays it only once.
