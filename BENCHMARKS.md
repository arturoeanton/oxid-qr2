# Benchmarks

Simulation time of the same OpenQASM 2 circuit in oxid-qr2 and in Qiskit Aer. Lower is better.

- Machine: Apple M4, 10 cores, Darwin arm64
- oxid-qr2 0.1.0, commit `303d153`, measured on 2026-12-23 with the machine idle (load average 1.4 at the start)
- oxid-qr2: `CPU SoA` backend (single precision) and `Metal` (GPU), default gate fusion
- Reference: Qiskit Aer 0.17.2 (Qiskit 2.2.3), `statevector` method, single precision, default settings
- Best of 3 runs; only simulation time is counted (no process start-up, no parsing)
- Each circuit ends by measuring every qubit, one shot (so neither simulator can skip part of the circuit)

Reproduce with `tools/bench/bench.py` (see the top of that file).

| Circuit | Qubits | Gates | oxid-qr2 CPU | oxid-qr2 Metal | Aer | Aer / oxid-qr2 |
|---|---:|---:|---:|---:|---:|---:|
| QFT | 12 | 88 | 0.22 ms | 32.06 ms | 0.18 ms | 0.79× |
| QFT | 16 | 150 | 0.48 ms | 31.69 ms | 2.78 ms | 5.77× |
| QFT | 20 | 227 | 7.27 ms | 44.46 ms | 52.78 ms | 7.26× |
| QFT | 24 | 320 | 106 ms | 190 ms | 1.03 s | 9.78× |
| QFT | 26 | 373 | 612 ms | 751 ms | 3.94 s | 6.44× |
| QFT | 28 | 430 | 2.80 s | 3.34 s | 18.11 s | 6.48× |
| Random (depth 20) | 12 | 362 | 0.42 ms | 40.61 ms | 1.38 ms | 3.26× |
| Random (depth 20) | 16 | 486 | 1.05 ms | 33.90 ms | 8.60 ms | 8.18× |
| Random (depth 20) | 20 | 610 | 12.78 ms | 58.40 ms | 137 ms | 10.69× |
| Random (depth 20) | 24 | 734 | 238 ms | 264 ms | 2.41 s | 10.16× |
| Random (depth 20) | 26 | 796 | 1.17 s | 1.01 s | 9.66 s | 8.23× |
| Random (depth 20) | 28 | 858 | 5.87 s | 4.66 s | 50.67 s | 8.63× |
| QAOA ring (p=3) | 12 | 156 | 0.37 ms | 53.87 ms | 0.68 ms | 1.84× |
| QAOA ring (p=3) | 16 | 208 | 0.48 ms | 41.62 ms | 2.71 ms | 5.60× |
| QAOA ring (p=3) | 20 | 260 | 4.30 ms | 47.76 ms | 41.78 ms | 9.71× |
| QAOA ring (p=3) | 24 | 312 | 91.42 ms | 130 ms | 838 ms | 9.16× |
| QAOA ring (p=3) | 26 | 338 | 490 ms | 411 ms | 3.62 s | 7.40× |
| QAOA ring (p=3) | 28 | 364 | 2.20 s | 1.74 s | 15.70 s | 7.13× |
| GHZ | 12 | 12 | 0.17 ms | 53.80 ms | 0.09 ms | 0.51× |
| GHZ | 16 | 16 | 0.18 ms | 42.26 ms | 0.89 ms | 4.83× |
| GHZ | 20 | 20 | 1.04 ms | 42.11 ms | 15.99 ms | 15.40× |
| GHZ | 24 | 24 | 19.38 ms | 82.70 ms | 255 ms | 13.17× |
| GHZ | 26 | 26 | 105 ms | 161 ms | 1.20 s | 11.38× |
| GHZ | 28 | 28 | 502 ms | 492 ms | 5.04 s | 10.04× |

The last column is how many times longer Aer takes: above 1× oxid-qr2 is faster, below 1× Aer is faster.

## What these numbers do and do not say

- One machine, four circuit families, sizes up to what fits comfortably in memory. Other machines, circuits and settings will give other ratios.
- Aer runs with its default settings. On Apple Silicon it has no hand-written SIMD kernels, which it does have on x86 (AVX2). On an Intel or AMD machine expect Aer to do better than here.
- qsim is not in the table: its Python package could not be loaded on this machine (arm64, Python 3.9), so it was not measured.
- Both simulators use single precision. oxid-qr2 fuses neighbouring gates into two-qubit matrices (`--fusion 2q`, the command-line default) and corrects the rounding drift of the norm every 1024 gates.
- Other programs running on the machine change these times a lot, which is why the script refuses to start on a busy machine. Compare columns within one run, not across runs.
- `Metal` (GPU) was faster than the CPU backend in 5 of 24 rows (Random (depth 20) 26q, Random (depth 20) 28q, QAOA ring (p=3) 26q, QAOA ring (p=3) 28q, GHZ 28q). Every Metal time includes a fixed 30 to 50 ms, in which macOS prepares the GPU programs of a new process; that is most of the time in the small rows, and the IDE pays it only once.
