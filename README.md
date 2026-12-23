# oxid-qr2

[![CI](https://github.com/arturoeanton/oxid-qr2/actions/workflows/ci.yml/badge.svg)](https://github.com/arturoeanton/oxid-qr2/actions/workflows/ci.yml)

> 📘 [Step-by-step IDE tutorial](TUTORIAL.md)

![The oxid-qr2 IDE paused in the middle of the teleportation lesson](docs/img/03-step-back.png)

**oxid-qr2** is a quantum-computing lab in a single Rust binary: a small circuit language, several simulation backends, and a web IDE that shows the qubits live while your program runs. It is meant for learning and experimenting — you write a circuit, step through it, and watch superposition, entanglement and measurement happen.

There is no Node, no npm and no bundler: the IDE is plain HTML, CSS and JavaScript embedded in the executable, and all the quantum logic lives in Rust.

This project was built with [Claude Code](https://claude.com/claude-code).

## What it does

- **Its own language, `.qr2`** — registers, gates, `ctrl` / `inv` modifiers, `compute … action … uncompute` blocks, parameters, breakpoints with a message, and modular arithmetic for Shor's algorithm.
- **Control flow at run time** — `while`, `if / else` and `switch` that depend on measurement results, integer variables and arrays, assignment, and `def` subroutines.
- **OpenQASM in and out** — it opens OpenQASM 2.0 and 3.x files directly, and exports any program to standard OpenQASM 3 in two forms: readable, with its loops, names and comments, or gate by gate for Qiskit, Cirq, Braket and real devices.
- **Seven simulation backends** behind one interface, selectable live from the IDE.
- **A web IDE** with an editor, live Bloch spheres, a circuit diagram that follows the execution, an amplitude spectrum, a measurement histogram and a log. A Learn view shows only the essentials and a Lab view shows everything, in a light or a dark theme that follows the system until you pick one; engine settings live in a side drawer, a command palette (Ctrl+K) reaches every action, and a built-in help (F1) explains the controls and the language. Panels can be closed and brought back, moved, resized and maximized.
- **Statistics in one click** — ×1000 runs the program a thousand times (up to a million), draws the histogram with its statistical error and saves it as CSV.
- **Ready for a paper** — the circuit is saved as a vector drawing (SVG, black on white), the amplitudes and the counts as tables.
- **Usable from the keyboard and with a screen reader** — every control has a name, dialogs keep the focus and give it back, the qubit and circuit drawings carry a text description that follows the program, compile errors are announced, and text meets the WCAG AA contrast ratio.
- **Fits the window you have** — from a wide monitor to a 1024-pixel laptop without scrolling, and on a tablet or phone as a single column with the qubits first and the run controls always in view.
- **It always says what is going on** — placeholders while something loads, an explanation and a next step when a list is empty or a request fails, a progress line during a long run, and a notice (with automatic reconnection) if the simulator stops.
- **A debugger that goes backwards** — step back one statement or jump to the previous breakpoint, on every backend. Measurements keep the outcome they had.
- **A noise model** — depolarizing errors after gates, energy decay (amplitude damping) and readout errors, sampled run by run, so you can see why error correction is needed.
- **A resource estimator** — how many T gates a program has, and roughly what fault-tolerant machine it would need.
- **Forms declared by the program** — a `.qr2` can bring its own HTML panel, which runs isolated in a sandboxed iframe and talks to the IDE through a small message bridge.
- **Your own projects** — create, copy, archive and delete projects (a program plus its forms) from the IDE. They are stored on your computer, in a SQLite file (`~/.config/oxid-qr2/oxid-qr2.db`), so they are the same from any browser. What you change in a lesson is kept too, in your browser, until you restore the original from the same menu.
- **Twenty-six guided lessons**, from a single qubit to Shor's algorithm, error correction, chemistry (VQE), optimization (QAOA), quantum key distribution and post-quantum cryptography (LWE, ML-KEM, hash-based signatures).
- **Thirty-four exercises with a grader** — from flipping one qubit to Grover, the Fourier transform, error correction and translating to OpenQASM. The grader runs your answer instead of comparing its text, says which input fails and why, and also works from the command line for a course.
- **An AI assistant at your side.** It sees the program, the error, the exercise or the qubits you attach with `@`, answers questions, fixes code, builds the HTML form of a program, runs it to check, and points at the control you are looking for. Every change is shown as a difference you keep or undo. Bring your own model: Ollama on your computer or in its cloud, any OpenAI-compatible service, or the Anthropic API.
- **Real hardware.** Connect an IBM Quantum Platform account from the IDE, send the open program to an actual quantum computer and compare its answer with the ideal simulation. Or connect IonQ Quantum Cloud and use its simulators, with the noise of its trapped-ion machines.
- **A Qiskit backend.** `OxidQR2Backend`, `SamplerV2` and `EstimatorV2` (in `python/`) run Qiskit circuits on these simulators: code written for IBM's primitives changes one import.
- **Many runs for the price of one.** When all measurements are at the end, thousands of shots are sampled from a single simulation, on every backend but CAMPS. Noisy Clifford circuits, such as error-correcting codes, run a million shots in a few tens of milliseconds with Pauli frames. Anything else is spread over all cores, and what several runs have in common is simulated once.

## Quick start

You need [Rust](https://rustup.rs) 1.90 or newer.

```bash
cargo build --release
./target/release/oxid-qr2d
```

Then open <http://localhost:9000>. Use `--port N` to pick another port.

New to the IDE? The [tutorial](TUTORIAL.md) walks through it with screenshots.

It is developed on macOS with Apple Silicon, and continuous integration also runs the tests on Linux. The Metal backend only exists on macOS; the other backends are portable Rust.

## A first program

```
qreg q[2];
creg c[2];

h q[0];                 // superposition
cnot q[0], q[1];        // entanglement: a Bell pair
breakpoint "Both qubits are now correlated.";
measure q -> c;
```

Qubit 0 is the least significant bit.

A program can also decide what to do while it runs. This one repeats until a measurement gives 1 and counts the attempts:

```
qreg q[1];
creg c[1];
int attempts = 0;

while (c[0] == 0) {
  h q[0];
  measure_reset q[0] -> c[0];
  attempts = attempts + 1;
}
```

## Backends

| Backend | What it is | Good for |
|---|---|---|
| CPU SoA (`exact`) | Full state vector, multithreaded | The default; exact up to about 30 qubits |
| Metal (`metal`) | State vector on the GPU, zero-copy | Large circuits with many gates. On the machine we measured it beats CPU SoA from 26 qubits on circuits with many gates, and is slower below (see [BENCHMARKS.md](BENCHMARKS.md)) |
| Block-FP16 (`fp16`) | State vector in half precision | Half the memory of CPU SoA at about the same speed, with a little less precision |
| Hybrid Oracle (`hybrid`) | Modular multiplication as one operation | Shor's algorithm without ancilla qubits |
| MPS (`mps`) | Matrix product state | Many qubits with limited entanglement |
| CAMPS (`camps`) | MPS that absorbs Clifford gates in a tableau | Clifford-heavy circuits with a few other gates |
| Clifford (`clifford`) | Stabilizer tableau | Hundreds of qubits, Clifford gates only |

**Auto (`auto`) chooses for you.** It counts the qubits, the gates, which of them are Clifford and how much they can entangle, and considers only the simulators that fit in memory and lose no precision; an approximate one is used only when nothing else fits, and it says so. The result and the reason appear under the editor. The rules come from what we measured and need no network. If you connect [Jev](https://docs.typesafe.ai/introduction), TypeSafe's decision model, in the **AI** settings, it chooses among those candidates; when it is less than 75 % sure or does not answer within 3 seconds, the rules decide. Jev receives a few counts, never the program, and nothing at all for programs with one obvious choice. The command line (`--backend auto`) uses only the rules, so that a script behaves the same everywhere.

The compiler fuses gates into blocks of up to four qubits and applies many of them in each trip through memory, on pieces of the state that fit in the cache. Fusion level, tile size, MPS bond dimension and a RAM guard can all be changed from the IDE while you work.

## Command line

```bash
# Run a program and print the result as JSON
oxid-qr2d run program.qr2 --shots 1000

# Run it with noise: 1 % per one-qubit gate, 2 % per two-qubit gate, 0.5 % readout
oxid-qr2d run program.qr2 --shots 1000 --noise 0.01,0.02,0.005

# 100,000 runs cost one simulation when all measurements are at the end;
# with noise or mid-circuit measurements the runs are spread over all cores
oxid-qr2d run program.qr2 --shots 100000

# Translate a program to OpenQASM 3, as a person would write it
oxid-qr2d export program.qr2 > program.qasm

# The same gate by gate, for Qiskit's importer and for devices
oxid-qr2d export --hardware program.qr2 > program.qasm

# From OpenQASM to .qr2
oxid-qr2d export --qr2 program.qasm > program.qr2

# Estimate the fault-tolerant machine the program would need
oxid-qr2d estimate program.qr2 --error-rate 1e-3 --budget 1e-2
```

All commands accept `.qr2` and OpenQASM files. Options: `--param name=value`, `--backend name` (or `auto`), `--seed N`, `--shots K`, `--amplitudes`, `--noise P1,P2,READOUT[,DECAY]`, `--timing`, `--fusion off|1q|2q|4q`, `--chi N`, `--threads N`, `--error-rate P`, `--budget E`. Without `--backend`, `run` uses the simulator that the file asks for in its header (`//! backend: mps`), and `exact` if it asks for none. With `mps` and `camps` the result includes `fidelity`: 1 means exact, and less means that the state did not fit in the largest bond (`--chi`, 64 by default).

## Language reference in one page

| Construct | Example |
|---|---|
| Registers | `qreg q[3];` `creg c[3];` |
| Gates | `h q[0];` `rx(pi/4) q[1];` `cnot q[0], q[1];` `id q[0];` |
| Modifiers | `ctrl(q[0]) x q[1];` `inv { … }` `compute { … } action { … } uncompute;` |
| Measurement | `measure q -> c;` `measure_reset q[0] -> c[0];` |
| Constants and parameters | `let n = 4;` `let xs = [1, 2, 3];` `param theta = 0.5;` |
| Compile-time loop | `for i in 0..n { h q[i]; }` |
| Run-time variables | `int k = 0;` `int a[4];` `k = k + 1;` `a[k] = c;` |
| Run-time control flow | `while (cond) { … }` `if (cond) { … } else { … }` `switch (x) { case 0, 1 { … } default { … } }` |
| Subroutines | `def pair(theta) a, b { ry(theta) a; cnot a, b; }` then `pair(0.3) q[0], q[1];` |
| Debugging | `breakpoint "message";` |
| Forms | `ui panel = html "panel.html";` |

A condition known at compile time is resolved at compile time. A condition that depends on a measurement or on an `int` becomes a jump at run time. Run-time variables are 64-bit integers. Subroutines are expanded where they are called, so they cannot be recursive and do not return values. Run-time control flow cannot appear inside `ctrl`, `inv` or `compute`.

A mistyped name gets a suggestion: `cnto` → "did you mean `cnot`?". It covers gates, statements, functions, registers, constants and your own subroutines, and it knows the names people bring from other tools (`hadamard` → `h`, `not` → `x`, `u3` → `u`).

## Debugging, backwards too

`⏭` executes one statement and `⏩` runs to the next breakpoint. `⏮` undoes the last statement and `⏪` returns to the previous breakpoint. Going back works by replaying the run from the start with the same measurement outcomes, so it is exact on every backend, including the approximate ones, and it costs no memory. Clicking a qubit measures it by hand; that collapse is remembered too.

## Noise

The `Noise model` box in the engine settings (the `⚙` button) has four numbers: the error probability after a one-qubit gate, after a gate on two or more qubits, when reading a measurement, and the decay of `|1⟩` during a gate. A gate error applies a random X, Y or Z to the qubit (depolarizing noise). The decay is amplitude damping, the loss of energy that hardware calls T1: a qubit in `|1⟩` falls to `|0⟩` with that probability at every gate that touches it, `id` (waiting) included. The test compares it with the exact formulas for populations, coherence and entangled pairs on every backend that supports it. The Clifford and CAMPS backends refuse it, because decay is not a Clifford operation. The simulator does not store a density matrix: it samples the errors, a different set on every run, so results are meaningful as averages over many runs. Every gate you wrote stays a place where an error can happen, so the compiler does not fuse gates while noise is on. The engine still runs them in batches: it draws the errors gate by gate and adds each one to the batch as one more gate, which gives exactly the same run as going one gate at a time (a test checks it over 200 seeds). From 8 qubits up, gates and errors are also multiplied into two-qubit blocks while the program runs. With decay the engine goes gate by gate, since each step depends on the state.

## Many runs

A form can ask for thousands of runs with `qr2.shots(n)`, and the command line with `--shots n`. There are three strategies, chosen automatically:

- **Sampling.** If the program has no noise and all its measurements are at the end, it is simulated once and the results are drawn from the final state. CAMPS cannot do it and uses trajectories.
- **Pauli frames.** On the `clifford` backend, if the program takes no run-time decisions, it is simulated once on the tableau as a reference. With Pauli noise, any other run differs from that one by a Pauli operator, which needs only two bits per qubit. So 64 runs fit in one machine word and every gate costs one XOR per word. Mid-circuit measurements, `measure_reset` and Pauli corrections such as `if (c == 1) x q;` are allowed; `while`, `switch` and assignments are not.
- **Trajectories.** Otherwise every run is really different (noise, mid-circuit measurements, run-time decisions), and the runs are spread over all processor cores. Runs that have measured the same so far, and have had no error, are still the same run: it is simulated once and splits only where the outcomes differ, so a program with a few measurements in the middle costs a few simulations instead of thousands. With `metal` and fewer than 20 qubits they also run on the CPU, which is much faster at many small runs.

All three give the same statistics as repeating the program one run at a time. The same seed gives the same counts whatever the number of cores. The tests compare Pauli frames with the state-vector simulator on 24 random circuits with noise, mid-circuit measurements and corrections, and with the exact formula for repeated depolarizing errors. Trajectories are compared with the exact density matrix on 12 random circuits that mix the four kinds of noise. On an Apple M4, a distance-9 repetition code (17 qubits, three rounds of syndrome measurements, noise on every gate and readout) ran 100,000 shots in 2 ms with Pauli frames, against about 0.7 s with one tableau per run and a little over a minute on the state vector. A million shots took 13 ms.

## Running on a real quantum computer

The `Devices` button opens a dialog with one tab per provider: IBM Quantum, described here, and [IonQ](#ionqs-simulators). The first connects the IDE to [IBM Quantum Platform](https://quantum.cloud.ibm.com). You paste an API key and the CRN of your instance, pick a device, and press **Run**. When the job finishes, the dialog shows the device's results next to the ideal simulation of the same program, with one number for how well they agree.

Before sending, the program is translated to what the device can actually do: `rz`, `sx`, `x` and `cz` between neighbouring qubits. The translator looks for a place on the whole chip where the qubits that interact are already neighbours; when there is none, it adds swaps the way SABRE does (Li, Ding and Xie, 2019), looking ahead at the gates that come next. It also tries the best row of neighbouring qubits, where swaps and gates share more `cz`. Of all those ways it keeps the one with the best chance of ending without an error, from the device's latest calibration: the errors of its gates and readouts, and the time its qubits wait. A coupling or a qubit that the calibration reports as broken is never used. The dialog shows how the chosen qubits compare with the chip's median. A few rules keep the count of two-qubit gates down: a `swap` you write costs nothing (the two qubits just trade names), a swap added to bring two qubits together shares gates with the one before it on the same pair (one more `cz` instead of three), the gates that come next decide which of the two moves, consecutive one-qubit gates become a single pulse sequence, and two identical `cz` in a row cancel. Gates with many controls are written in the form that costs fewer `cz`. Heron devices also offer the fractional gates `rzz(θ)` and `rx(θ)`, used by default where they save gates: a controlled rotation (`cp`, `crz`, `ctrl(…) ry`…) or an `rzz` of your own takes one `rzz` instead of two `cz`, and a one-qubit rotation one pulse instead of two. A QAOA layer on five qubits goes from 12 `cz` to 6 `rzz`; a circuit that gains nothing keeps `cz`. Next to Qiskit's transpiler at its highest level it comes out about even, as the table below shows. The dialog shows the cost (two-qubit gates, layers, swaps) and the native circuit before you confirm. The tests check the translation against the simulator on fixed programs and on 60 random circuits (same final state), and on awkward chip shapes: rings, stars, grids, separate islands, repeated or malformed couplings.

The same circuits on `fake_fez`, against Qiskit 2.2.3 at optimization level 3 (the median of five seeds). The last two columns are the chance that a run has no error at all:

| Circuit | Two-qubit gates: ours | Qiskit | Layers: ours | Qiskit | No error: ours | Qiskit |
|---|---:|---:|---:|---:|---:|---:|
| Grover, lesson 4 | 1744 | 1924 | 1595 | 1656 | 3.8 % | 1.8 % |
| Grover against AES, lesson 23 | 494 | 530 | 448 | 466 | 39.3 % | 34.2 % |
| Hash signatures, lesson 22 | 137 | 111 | 137 | 111 | 75.2 % | 78.1 % |
| QFT, 10 qubits | 230 | 215 | 105 | 134 | 56.8 % | 58.0 % |
| Adder, 4 bits | 95 | 112 | 84 | 102 | 76.3 % | 71.9 % |
| Ising grid, 4×4 | 248 | 200 | 82 | 67 | 49.0 % | 45.1 % |
| QAOA on a 3-regular graph, 16 qubits | 106 | 87 | 33 | 34 | 70.1 % | 66.2 % |
| Random pairs, 14 qubits | 390 | 398 | 118 | 137 | 30.8 % | 31.0 % |

Over the 21 circuits compared that need two-qubit gates, ours take 0.99 times the two-qubit gates of Qiskit's and 0.94 times the layers (0.99 and 0.92 on `fake_kingston`). Neither wins always. `tools/compare_mapping.py` prints the whole table for either device.

**Simulate here first** runs that same native circuit on your computer with the error rates the device publishes, without using any IBM time, and can be stopped while it runs. Every job sent to the device also carries this local prediction, so the results show three series for each outcome: the real device, your computer with the device's noise, and the ideal simulation. The local model is built from the calibration of the exact qubits the circuit will use: the error of each `cz` and of each pulse, the two readout error probabilities of each qubit, and the loss of energy and phase (T1, T2) during gates, while a qubit waits, and while others are read in the middle of a program. `tools/compare_noise.py` runs the same native circuits in Qiskit Aer, with a noise model built from the same calibration, and over 100,000 runs of six test programs on each practice device the two histograms are at most 0.6 % apart, about what chance alone explains; the comparison is part of the checks. The model leaves out crosstalk between neighbours, so it is still somewhat optimistic: in our checks on a Heron device it predicted 99.1 % agreement for a Bell pair that came back at 97.5 %, and 94.9 % for a five-qubit GHZ state that came back at 88.8 %.

**Large circuits are simulated with noise too.** Up to 24 qubits the whole state is kept. Above that, or when a circuit is too long for it, the local model uses matrix product states, one run at a time, for 30 seconds and 2 GB of memory at most. Circuits whose qubits meet mostly their neighbours suit it well, and the qubits are put in the order that keeps the ones that interact close: on the machine of [Performance](#performance), 1000 runs of a 60-qubit GHZ circuit with the noise of `fake_kingston` take about 0.9 s, and lesson 6 (60 qubits) 2 s. If there is no time for every run, the result says how many there were; if the entanglement is too much, it says how much of the state was kept, and below 80 % nothing is shown. When almost every run gives a different outcome, as with 30 measured qubits in superposition, there is no agreement figure, because it would mean nothing.

**A program too large for the device is not translated blindly.** Its two-qubit gates are counted first, in milliseconds, and with the errors of the device that gives the chance that a run ends without any error. Below 1 % the answer is noise, and the dialog says so with the size that would still be useful (around 2,200 two-qubit gates on `fake_kingston`). If the program also has more than 20,000 of them, it is not translated until you press **Translate anyway**. The translation shows its stage and the time it takes, and can be cancelled. Above a million operations a program is never translated: it would not fit in the memory of an ordinary computer. Long programs are written in fewer variants, one at a time. The same holds for IonQ.

What to know:

- **The API key stays on your computer.** It is checked with IBM and stored in `~/.config/oxid-qr2/ibm.json`, readable only by your user. It is never written to the project folder, never kept in the browser and never shown again. **Disconnect** deletes the file.
- **Error mitigation on the device:** Pauli twirling of gates and readouts, and dynamical decoupling, chosen in the dialog and on by default.
- **Expectation values, as IBM's Estimator.** Switch the dialog to **Expectation values**, write observables (`ZZ`, `0.5 X0 X1 - Z1`), and the device measures them instead of the program's final readouts, with readout correction (TREX) and, if chosen, zero-noise extrapolation (ZNE). Each observable comes back with its exact value, the local noise model with and without the same corrections, and the device's value with its standard error. On practice devices the corrections are computed here.
- **Practice devices need no account.** `fake_kingston` and `fake_fez` are copies of real Heron devices: their connections and one day's calibration, stored in the repository. Programs are translated for them and simulated here with their noise, without a key and without using compute time. `oxid-qr2d ibm-snapshot <device>` writes a fresh copy from a connected account.
- **Runs use your IBM compute time.** The free plan gives ten minutes per month; the dialog shows how much is left, every job carries a time limit after which IBM cancels it, and each finished job shows the time it used.
- **Only IBM receives data:** the translated circuit and the number of shots. Not the source code, not the comments.
- **Errors are explained.** When IBM refuses or fails a job, the dialog says what happened and what to do (out of device time, device reserved, key revoked, too many requests…) instead of a raw error code. Anything it does not recognise is shown with IBM's own code.
- **Decisions at run time go as dynamic circuits.** An `if` / `else` on measured bits becomes an OpenQASM 3 `if` block, written the way Qiskit writes it, for devices that list dynamic circuits. Qubits are never moved inside a decision. Twirling and dynamical decoupling are left out for these circuits.
- **What the device cannot say is rewritten, and the dialog says so.** IBM runs no loops, `int` variables or nested decisions on hardware, so before sending they are written out: a `while` with a limit is repeated as many times as some outcome needs, `int` variables are worked out for each path the measurements can take, and each decision becomes a flat `if` on measured bits. Every measurement writes its own bit, and the program's registers are rebuilt from them when the results come back, so a bit measured twice reads as it does here. On a device without dynamic circuits the decisions become controlled gates instead (deferred measurement). A program that measures nothing is measured at the end, into a register `meas`. The dialog lists what was rewritten and how many qubits and two-qubit gates it adds. A `while` with no limit of its own (`while (ok[0] == 0)`) is written out 8 times, or as many as you choose in the dialog, up to 16: a run that would need more leaves the loop there, and the dialog says so. Still refused: a program whose paths depend on more than 16 measured bits at once. Of the 26 lessons, 25 go to `fake_kingston`; the other needs 200 qubits, and the IDE marks it **simulator only**.
- **Programs with a form.** The program's form opens in the dialog under **Program data**, to be filled in before sending; the values it sets are listed as they will be sent. Its runs are served from the job's samples, and its answer appears in the form as after a local run, with where it came from (device, local model or ideal). Before sending, the dialog says whether the form works with one job, needs one job per set of data, or cannot work with a device at all (it steps through the program or reads the qubits' state). A form can declare it with `<meta name="qr2-hardware" content="jobs: …">`. The same works in the IonQ tab.
- **Jobs made elsewhere.** **Jobs at IBM…** in the Jobs tab lists every job of the instance, newest first, including those sent with Qiskit or from another computer. **Bring in** adds one to the list with its status and results (it uses no device time); when its circuits are in OpenQASM, the ideal result (or the exact expectation values) is simulated here next to the device's. Qiskit sends circuits as QPY, which is not read yet: those jobs come in with the device's results only.
- **A parameter swept in one job.** For a program with a `param`, tick **Sweep** and write the values (`0, pi/2, pi`, or `0:pi:9` for nine evenly spaced ones). All of them travel in the same job, one circuit per value, so the queue is waited for once; the results come back as a curve of the device, the local model and the ideal (or the exact values, for expectation values) along the parameter, with a table. This is what IBM's batches are for, done in a single job; sessions, which keep a device for iterative work, are not available on the free (Open) plan.
- **Fractional gates where they help.** With **Fractional gates** ticked (the default where the device offers them), the translation uses `rzz(θ)` and `rx(θ)`, and the local model uses the calibrated error of each coupling's `rzz`. They are used only where they save two-qubit gates or layers, because IBM twirls no gate of a circuit that has any of them; nor does it mix them with decisions at run time. Such circuits keep `cz`, or are sent without gate twirling, and the job says so.
- **Limits for now:** devices whose native gates include `cz` (the Heron family), at most 64 classical bits, and programs that fit on the part of the chip that works: 151 of the 156 qubits of `fake_kingston` on the day of its copy.

### IonQ's simulators

The **IonQ** tab of the same dialog connects to [IonQ Quantum Cloud](https://cloud.ionq.com) with an API key, sends the open program to one of IonQ's simulators (ideal, or with the noise of Forte 1, Forte Enterprise 1, Aria 1 or Aria 2), and shows the answer next to the ideal simulation and to the same noise model computed here. IonQ's simulators are free.

- **Quantum computers, prepared but not sent yet.** Choose `qpu.forte-1` or `qpu.forte-enterprise-1` and the program is translated for it and its price asked to IonQ, which gives its own estimate for your account (`GET /jobs/estimate`, which makes no job). IonQ publishes no prices, so without that answer nothing could be sent. Debiasing, IonQ's error mitigation, can be turned on from 500 shots. This version stops there: sending is turned off until it has been tried on a real machine. Where it is turned on, a job needs a confirmation with the price on the screen, and the server asks for the price again right before sending and refuses if it went up.
- **Native gates.** In a trapped-ion computer every qubit reaches every other, so there are no swaps and no placement. The program is translated to `gpi`, `gpi2` and `zz` (Forte) or `ms` (Aria), with one two-qubit gate per controlled gate. IonQ also takes standard gates and then its own compiler rewrites them; native gates run as they are, so the circuit simulated here is the circuit that runs there and the comparison is fair. The price is that IonQ's optimizer does not take part. The native format has no measurements, so a program that measures and goes on, with no qubits left to measure at the end instead, is sent as OpenQASM 3 in standard gates.
- **The local noise model is the one IonQ documents:** a depolarizing error after each gate, with one rate for one-qubit gates and one for two-qubit gates, and no readout error. IonQ replaced its Forte model in September 2025 and has not documented the new one; the rates used here for Forte 1 are the earlier ones. For Forte Enterprise 1 IonQ publishes none: they are worked out from the machine's characterization if the key can read it, and otherwise there is no local model. Above 24 qubits it works as IBM's local model does.
- **Practice copies need no account.** `fake_forte` and `fake_aria` use those published rates and run on your computer.
- **Decisions become controlled gates.** IonQ runs no decision on measured bits, so a program that decides (`if`, a `while` with a limit, `int` variables) is written out as for IBM and then sent with deferred measurement: each decision becomes a gate controlled by the measured qubit, which is measured at the end; when that qubit is used again, its value is first copied to a new qubit. Measurements in the middle that decide nothing are moved to the end the same way, if there are qubits left for it. A `reset` becomes a copy and a correction, and a bit measured twice gets its own hidden bit. The results are read back into the program's registers. The dialog lists what was rewritten and its cost in qubits and two-qubit gates. A `while` with no limit is cut after some rounds, as for IBM. Still refused, with the reason: programs that need more qubits than the simulator has (29, or 25 for Aria), counting the copies. Of the 26 lessons, 23 go to `fake_forte`: 6 and 6b need 60 and 200 qubits, and 11 (the vault) decides on 28 measured bits, which written out need 58 qubits of the 36.
- **Sweeps in one job.** A program with a `param` can run at up to 25 values in a single job, as with IBM: one circuit per value, in IonQ's multi-circuit format. Each circuit carries its number, and that is how its result finds its value again; if IonQ answers without those numbers, no result is shown, rather than a wrong one. It has been tried against a stand-in only.
- **No time limit per job:** IonQ's API has none to ask for. The local part can be stopped, and a waiting job cancelled.
- **The key** is stored in `~/.config/oxid-qr2/ionq.json`, like IBM's. IonQ receives the translated circuit, the noise model and the number of shots; no source, comments or title.
- **What has been tried with a real account** (22 December 2026, API v0.4): a Bell pair on `forte-1` and on `aria-1`, in native gates, came back and agreed with the local model at 99.5 % and 99.8 %. Programs that measure in the middle run on `ideal`, but on `forte-1` they fail at IonQ with `SimulationError` and no reason, including the example of IonQ's own documentation; such programs are now sent with their measurements at the end; when there is no room for that, the dialog warns before sending, and the local model runs them with noise. The tests use a stand-in and no network.

### Compare devices

The **Compare** tab of the same dialog translates the open program for every device there is, one after another, and puts them side by side: qubits, two-qubit gates, the share of runs that would end without an error, the queue and the cost. It recommends one, and **Use** opens it. Nothing is sent. The comparison takes 60 seconds at most and can be cancelled. On the practice copies, lesson 14b (a surface code) needs 298 two-qubit gates on `fake_kingston` and 72 on `fake_forte`, where no swaps are needed.

### What runs on each device

Every lesson as it is written, and the solution of every exercise, translated for the two practice copies:

| | IBM `fake_kingston` | IonQ `fake_forte` |
|---|---|---|
| Lessons | 25 of 26 | 23 of 26 |
| Exercises | 34 of 34 | 34 of 34 |

The four that are left out need more qubits than the device has: lesson 6b on both, and lessons 6 and 11 on IonQ. [docs/DEVICES.md](docs/DEVICES.md) has the table program by program, with what was rewritten in each. The tests translate them all again and fail if the table is no longer true.

What a device cannot take is refused with what to change and a short example, and a test checks that following the advice works. Where there is a way to do it at once, the dialog has a button for it: fewer rounds of a loop, or measured counts instead of expectation values.

## Performance

[BENCHMARKS.md](BENCHMARKS.md) compares the CPU backend with Qiskit Aer on QFT, random, QAOA and GHZ circuits from 12 to 28 qubits, on one Apple Silicon machine, with the script to reproduce it. Read the notes there before quoting a number: it is one machine and four circuit families. The script records the version and commit it measured and refuses to start if the machine is busy.

On that machine (an Apple M4), from 20 to 28 qubits Aer takes between 6 and 15 times as long as the CPU backend, depending on the circuit. At 12 qubits the two are close, and Aer wins on QFT and GHZ. A 28-qubit QFT takes 2.8 s. Aer has no hand-written vector kernels for Apple Silicon and does have them for Intel and AMD, so expect a smaller difference there.

The number of threads follows the size of the state: one up to 14 qubits, four up to 18, every core from 19 on. Small states fit in one core's cache and each gate takes microseconds, so waking every core (and waiting for the efficiency cores) costs more than the work. `--threads N` overrides it.

## Resource estimates

`estimate` (or `Menu ▾ → Estimate resources` in the IDE) counts exactly what the program contains once lowered to elementary gates: logical qubits, Clifford gates, T gates, Toffolis, arbitrary rotations and measurements. From that count it derives a rough surface-code estimate: code distance, physical qubits and run time. The second part is a textbook model with fixed assumptions, useful for orders of magnitude and not for engineering. In a program with run-time loops each loop body is counted once. A gate is charged for its Euler angles: multiples of π/2 are Clifford, multiples of π/4 are one T, and any other angle is a rotation to synthesize.

## OpenQASM compatibility

Supported on import: `qubit` / `bit` / `qreg` / `creg`, the standard gate library (`stdgates.inc` and `qelib1.inc`), user-defined `gate`s, the `ctrl`, `negctrl`, `inv` and `pow` modifiers, `for` loops, `while`, `if / else`, `switch`, `def` subroutines with qubit and classical arguments, integer variables, one-dimensional `array`s, assignment (`=`, `+=`, `-=`, `*=`, `/=`, `++`), `measure`, `reset`, `barrier`, `input` parameters and constant expressions. Also what Qiskit writes and the specification's examples use: no version line (it is optional, and then the program is OpenQASM 3), physical qubits (`$0`, `$1`…, as in any circuit Qiskit transpiled for a device), aliases (`let`, which Qiskit writes for registers that share bits), subroutines that return a value (`def f(qubit q) -> bit { …; return measure q; }`, called as `x = f(q);`), bits of an integer (`n[i]`), `~` and `durationof`.

`pow(k)` takes any real `k` on gates of one qubit (`pow(1/2) @ x` is `sx`) and integers on the rest. Negative literal indices count from the end (`q[-1]`). In OpenQASM 3 the quotient of two integers is an integer, as the standard says: `5/2` is 2, while `5/2.0` and `pi/2` are real; in OpenQASM 2.0 every quotient is real.

Timing and calibration statements (`delay`, `duration`, `stretch`, `defcal`, `cal`, `defcalgrammar`) are accepted and skipped, because they do not change the state in this simulator; a `box` runs its contents.

IDE extensions are written as comments, so other tools skip them:

```
// @qr2 breakpoint "message"
// @qr2 ui name "file.html"
// @qr2 default theta 1.5
// @qr2 param n
```

### Export and come back

**Export to OpenQASM** (`oxid-qr2d export`) writes the program with the shape it has in `.qr2`:

| `.qr2` | OpenQASM 3 |
| --- | --- |
| `let`, `param` | `const`, `input` (a `param` that sizes a register or counts turns is a `const`, because OpenQASM needs its value to compile) |
| `for i in 0..n`, `while`, `if / else`, `switch` | the same, with `[0:n - 1]` |
| `ctrl(a, b) { … }`, `inv { … }` | `ctrl(2) @` and `inv @` on each statement |
| `compute { … } action { … } uncompute;` | a `gate`, the action, and `inv @` that gate |
| `def` | a `gate`, or a `def` if it takes whole registers |
| `qft`, `mod_mul` | a `gate` of `qr2.inc` (see below), or one with their circuit if it has no such size |
| names, comments, breakpoints, forms | kept |

What OpenQASM 3 cannot say is written out only where it appears, with a comment that says why: a loop whose controls grow at each turn, for example, or one that uses `pow_mod`. Before it is shown, the text is read back and compared with the program gate by gate. If they differed, you would get the gate by gate form with the reason at the top; among the lessons that happens only with 11 (the vault), which is too large.

**side by side**, at the top of the editor, shows both languages at once: `.qr2` on the left and readable OpenQASM 3 on the right, or the other way round if the open program is OpenQASM. The line of the caret is marked on both sides, and the translation follows what you type.

Rest the mouse on an OpenQASM instruction to read what it does, with its own qubits: `ctrl @ x q[0], q[1];` says “X on q[1] when q[0] is 1 (a CNOT).” From the keyboard, `Ctrl .` explains the one at the caret.

![Grover's algorithm in both languages, side by side](docs/img/46-side-by-side.png)

The way back is **Menu ▾ → Convert to .qr2**, with an OpenQASM program open (`oxid-qr2d export --qr2 program.qasm`). Nothing is lost in a round trip: every lesson and exercise comes back as the same circuit, with its breakpoints, forms, parameters, names and comments, and with other values of the parameters it still does what the original does. What OpenQASM has no words for travels in comments that other tools ignore:

| Comment | What it keeps |
| --- | --- |
| `// @qr2 breakpoint "…"`, `// @qr2 ui …` | breakpoints and forms |
| `// @qr2 default theta 1.5` | the default of an `input` |
| `// @qr2 param n` | a `param` written as a `const` |
| `// @qr2 formula 8 <- max(steps, 1)` | how the next constant was worked out |
| `// @qr2 source """ … """` up to `// @qr2 end` | the `.qr2` of a part written for the current value of a parameter |

A parameter with `fixed` after its name (`// @qr2 param bits fixed 4`) is one whose value shapes the circuit in the text. To try another value, change it in the `.qr2` program and export it again. If you edit the OpenQASM yourself, your version wins over what the comments say. OpenQASM from other tools is converted too, and the result is always compared with the original before you see it.

Programs with a Fourier transform or modular arithmetic start with `include "qr2.inc";`: a library of ordinary gates that keeps the program short (Shor for N = 15 is one line per multiplication). oxid-qr2 knows it already. For other tools, save it next to the program: the **qr2.inc** button of the exported tab, or

```bash
oxid-qr2d qr2.inc > qr2.inc
```

| Gates | Sizes | What they do |
| --- | --- | --- |
| `qft_n`, `fourier_n` | 1 to 12 qubits | Fourier transform, with and without its final swaps |
| `add_n`, `cadd_mod_n`, `ccadd_mod_n` | 2 to 9 qubits | add a number in Fourier space, plain or modulo another number |
| `cmod_mul_a_15`, `mod_exp_a_15` | every valid `a` | multiplications and powers modulo 15, for Shor's algorithm |
| `oracle_n`, `diffuser_n` | 2 to 8 qubits | the two halves of an iteration of Grover's algorithm |

You can use them in your own OpenQASM programs. `tools/compare_with_qiskit.py` checks them one by one against Qiskit.

**Export for hardware** (`oxid-qr2d export --hardware`) writes the circuit gate by gate, without loops, constants or subroutines. It is what IBM and IonQ receive, after translating it to their native gates. Use it for Qiskit too: `qiskit.qasm3.loads` (seen with `qiskit-qasm3-import` 0.6) does not read `const`, `int`, `def` or `switch`, although they are standard. The readable form is checked with the OpenQASM project's own parser and `tools/qasm3_to_qiskit.py`, which builds the Qiskit circuit following the specification.

Not supported: `extern` functions, a `return` before the end of a subroutine, `break`, `continue`, `end`, joining registers with `++`, giving an alias a new meaning, a set or a range with a step as an operand (`x q[0:2:6];`), run-time `float` or `angle` variables, arrays of more than one dimension and complex numbers. Each one gives an error with its line and column that also says how to write it in a supported form, with an example: `break` says “Put the reason to stop in the condition: `bool more = true; while (more) { … }`”.

The interoperability is checked against Qiskit: programs exported gate by gate give the same state in Qiskit; the readable form of 54 of the 59 lessons and solutions, too (the others are too large for it, or decide with `while` or `switch`). Both circuits generated by Qiskit and random programs that use the language itself (modifiers, user gates, slices, expressions) give the same state here. Circuits that Qiskit writes with `qasm3.dumps` give the same measurement statistics as Qiskit Aer: decisions on measured bits, `if / else`, `while`, `for`, `switch`, registers that share bits, bits outside registers, and circuits transpiled for a device, with their physical qubits and timing. The few cases where the two differ on purpose are listed in the script. The script is `tools/compare_with_qiskit.py` and needs `qiskit`, `qiskit-aer` and `qiskit-qasm3-import`.

The examples of the OpenQASM specification are checked with `tools/openqasm_examples.py`, given a copy of [its repository](https://github.com/openqasm/openqasm). 10 of its 21 examples run. Of the rest, four call `extern` functions that the program does not define, two are not valid as written (a `u` without angles, a subroutine called like a gate), one is a fragment, one holds only pulse calibrations, and three use what is listed above as not supported.

## Using it from Qiskit

The `python/` folder is a small package that lets Qiskit run its circuits on the oxid-qr2 simulators, on your computer. It needs the `oxid-qr2d` program (built with `cargo build --release`, on `PATH`, or named by `OXID_QR2D`):

```bash
pip install ./python
```

```python
from qiskit import QuantumCircuit, transpile
from oxid_qr2 import EstimatorV2, OxidQR2Backend, SamplerV2

qc = QuantumCircuit(3)
qc.h(0); qc.cx(0, 1); qc.cx(1, 2)
qc.measure_all()

backend = OxidQR2Backend()                 # or "exact", "mps", "clifford", "hybrid"…
print(backend.run(transpile(qc, backend), shots=1000).result().get_counts())

# The same interface as qiskit_ibm_runtime.SamplerV2: change the import, keep the code.
sampler = SamplerV2()                      # or SamplerV2(mode=OxidQR2Backend("mps"))
print(sampler.run([qc], shots=1000).result()[0].data.meas.get_counts())

# And qiskit_ibm_runtime.EstimatorV2: expectation values of observables.
from qiskit.quantum_info import SparsePauliOp
bare = qc.remove_final_measurements(inplace=False)
print(EstimatorV2().run([(bare, SparsePauliOp(["ZZI", "XXX"]))]).result()[0].data.evs)
```

Each circuit goes to `oxid-qr2d` as OpenQASM 3 (`qiskit.qasm3.dumps`); nothing is sent over the network. The backend accepts the 50 standard gates of `qiskit.circuit.library` that it imports exactly, plus `measure`, `reset`, `barrier` and control flow (`if_test` / `else`, `for_loop`, `while_loop`, `switch`), so `transpile` leaves most circuits as they are. Options: `shots`, `seed_simulator` and `memory` (one outcome per shot, drawn from the counts in random order). Gates outside that list, such as `unitary`, are taken apart by `transpile`, or by the backend itself if you skip it. `delay` is accepted and changes nothing. A parameter without a value is refused, with its name. Not supported: noise models and `initial_statevector`. The tests in `python/tests` compare every gate with Qiskit's exact probabilities.

Why not `QiskitRuntimeService(url=…)` pointed at this computer: Qiskit Runtime always exchanges the API key with IBM's sign-in service, so it would need a real key and a request to IBM. The import above needs neither.

## Lessons

The lessons are in English. They are one path, not a list. When a lesson finishes, a line says what you just learned and why the next one follows, with a button to go there; finished lessons get a tick, and the ones you changed a mark. **Open…** in the menu at the top left (`Ctrl O`) opens the picker, with a card for each lesson, exercise and project and a search box.

1. Superposition and phase
2. Bell pairs and collapse
3. Quantum teleportation
4. Grover's search
5. The quantum Fourier transform
6. Sixty qubits with MPS, and two hundred with the Clifford backend
7. Shor's algorithm on N = 15 with pure gates
8. A first form
9. An RSA cracker for small keys
10. Post-quantum cryptography: what breaking RSA-2048 would really take
11. The vault: factoring RSA keys as large as this machine can take, and real keys of any size up to RSA-2048, with an attack that climbs until it hits that ceiling and a live estimate of what finishing would take. It also breaks a key made elsewhere: paste N, e and the ciphertext from CrypTool-Online or dCode, and it shows p, q, d and the message as that website wrote it
12. OpenQASM as a common language
13. Deciding on the fly: `while`, `if / else`, `switch`, `def` and `int`
14. Noise and error correction: a three-qubit code, and the threshold of the surface code
15. Phase estimation: reading a phase as a number
16. BB84: sharing a key that cannot be eavesdropped
17. Simulating a material: a chain of spins, step by step (Trotter)
18. Optimization: QAOA on MaxCut
19. Chemistry: the energy of the hydrogen molecule (VQE)
20. Post-quantum: lattices and the LWE problem
21. Post-quantum: ML-KEM (Kyber) in miniature
22. Post-quantum: signatures that only need a hash (Lamport, Merkle)
23. Post-quantum: Grover against AES, and when to migrate

The cryptography in lessons 20 to 22 uses toy parameters so that every number fits on the screen. It shows how the schemes work and must not be used to protect anything.

The IDE, the lessons, the compiler messages and the comments in the source code are in English.

**Where the numbers come from.** The figures the lessons quote were checked against their sources: the H₂ coefficients of lesson 19 against table I of O'Malley et al., *Phys. Rev. X* 6, 031007 (2016); the key sizes and the failure rate of ML-KEM (lessons 10 and 21) against tables 1 and 3 of FIPS 203; the cost of breaking RSA-2048 and P-256 (lesson 10) against the abstracts of Gidney & Ekerå (2019), Gidney (2025) and Roetteler et al. (2017).

## Exercises

There are also 34 exercises, in the same picker, in seven groups: one qubit, several qubits, measurement, protocols, algorithms, error correction, and two languages (translating to OpenQASM and back). Each one has a task, hints, a solution and a grader that accepts any program that does the job. Section 18 of the [tutorial](TUTORIAL.md#18-practise-with-the-exercises) shows them.

```bash
oxid-qr2d exercises                          # the list
oxid-qr2d exercises 201_bell > bell.qr2      # the starting code of one
oxid-qr2d check 201_bell bell.qr2            # exit code 0 only if it is correct
```

They follow the idea of Microsoft's [Quantum Katas](https://github.com/microsoft/QuantumKatas) (MIT). The texts, the solutions and the grader were written for this project; the credit and the format of the files are in [`crates/oxid-qr2d/exercises/README.md`](crates/oxid-qr2d/exercises/README.md).

## The assistant

The `AI` button (or Ctrl+I) opens a chat at the right of the window. The first time, it asks for a provider, and then fills the list of models with what that provider offers:

| Provider | Base URL | Key |
|---|---|---|
| Ollama on this computer | `http://localhost:11434` | not needed |
| Ollama Cloud | `https://ollama.com` | yes |
| OpenAI and compatible services (OpenRouter, Groq, Mistral, LM Studio, vLLM…) | `https://api.openai.com/v1`, or theirs | depends on the service |
| Anthropic | `https://api.anthropic.com` | yes |
| Jev, only for the [Auto backend](#backends) | `https://api.typesafe.ai` | yes |

Section 19 of the [tutorial](TUTORIAL.md#19-work-with-the-assistant) shows what it can do. It is optional: nothing else in oxid-qr2 needs it.

**What leaves your computer.** Your message, and the parts of the IDE shown as chips above it, go to the provider you chose and nowhere else. With Ollama on your own computer, nothing leaves it. **What the assistant can do** is limited to the lab: read and edit the open program and its forms, compile, run, move the debugger, check an exercise and highlight a control. It has no access to other files, and it cannot send jobs to IBM.

**Keys** are stored by the local server in `~/.config/oxid-qr2/ai.json`, readable only by your user. The page sends a key once and never gets it back. A key is tied to its server: change the base URL to another host and the key is not sent there. It is never sent over plain `http` to another computer either.

A language model can be wrong, also about quantum mechanics. Run the program and look at the qubits: that is what the lab is for.

## About breaking RSA

The lessons factor RSA keys of up to 26 bits on a simulator. That is a teaching exercise, not an attack. RSA-2048 is not broken: published estimates put the requirement at roughly one million to twenty million error-corrected physical qubits, far beyond any machine that exists. Lesson 10 explains the numbers.

## Security

The lab runs on your computer and for you alone. What it does about the rest of the world:

- **It only listens on 127.0.0.1**, and it only answers when it is called `localhost`, `127.0.0.1` or `[::1]`. A website that points its own domain at your computer gets an error. To use it from another computer, forward the port: `ssh -L 9000:localhost:9000 that-computer`.
- **Other websites cannot use it**: requests that change something, and the WebSocket, must come from its own page, and that page cannot be shown inside another one.
- **A program can come from anybody.** Its HTML form runs in an isolated frame with no network, no access to the page and no way to navigate elsewhere. `ui … = html "file.html"` only reads `.html` files below the folder where you started the lab, never from hidden folders.
- **Keys** (IBM Quantum, IonQ, assistant) are stored in files that only your user can read, and never travel back to the browser.

If you find a security problem, please report it privately to the maintainer rather than in a public issue.

## Project layout

| Path | Contents |
|---|---|
| `crates/qr2-lang` | Lexer, parser, elaboration, lowering, gate fusion, resource census, OpenQASM import and export |
| `crates/qr2-engine` | The simulation backends and the virtual machine (control flow, noise, time travel) |
| `crates/qr2-crypto` | Shor post-processing, RSA helpers and resource estimates |
| `crates/oxid-qr2d` | The server, the command line, the lessons and the exercises |
| `static/` | The web IDE: `app.js` wires it up, `js/` has one module per part (session, editor, qubit viewer, circuit, spectrum, panels, projects…) |
| `python/` | `oxid_qr2`: a Qiskit `BackendV2`, `SamplerV2` and `EstimatorV2` that run on these simulators, with its tests |
| `tools/` | Comparisons with Qiskit (states, noise, placement), the benchmark script, and the IDE tests (`tools/ui/`) |
| `docs/` | What runs on each device, decisions still open, and the screenshots of the tutorial |
| `CHANGELOG.md`, `THIRD_PARTY_NOTICES.txt` | What changed, and the licenses of the libraries (written by `tools/notices.py`) |

## Tests

```bash
cargo test --workspace

# Agreement with Qiskit (needs Python with qiskit, qiskit-aer and qiskit-qasm3-import)
cargo build --release
python tools/compare_with_qiskit.py

# The noise of the practice devices against Qiskit Aer, and the placement against Qiskit's transpiler
python tools/compare_noise.py
python tools/compare_mapping.py

# The Qiskit package: backend, sampler and estimator (needs qiskit)
python -m unittest discover -s python/tests

# The examples of the OpenQASM specification, from a copy of its repository
python3 tools/openqasm_examples.py /path/to/openqasm

# The IDE itself, driven in a headless browser (needs Chrome, Chromium, Edge or Brave)
python3 tools/ui/test_ui.py

# Retake every screenshot of the tutorial (same requirements)
python3 tools/ui/screenshots.py

# Everything at once, stopping at the first failure (what to run before a commit)
tools/check.sh
```

They run on every push and pull request (see `.github/workflows/ci.yml`): the unit and end-to-end tests (on macOS and on Linux), the comparison of state vectors and measurement statistics against Qiskit, and the IDE tests.

The compiler is also tested against damaged programs: every lesson and exercise, cut and shuffled at random, plus nesting taken to absurd lengths. Each one must end in a program or in an error message, quickly. A longer hunt than the usual one:

```bash
FUZZ_ROUNDS=300000 cargo test --release -p qr2-lang --test fuzz
FUZZ_ROUNDS=300000 cargo test --release -p qr2-engine --test fuzz
```

The second one executes the damaged programs that still compile on every engine, with the same random draws: all of them must measure the same bits and leave the same state, and going back and forward must change nothing.

The IDE tests open every lesson, run, step and step back, break and fix a program, use Help, the command palette and the engine drawer, run a lesson panel, and go through the whole dialog of remote devices, with IBM Quantum and IonQ. They start their own server on a free port with an empty settings folder and answer every IBM and IonQ request inside the page, so they never see a stored API key and cannot send a job to a real device. The assistant is tested against a stand-in for each kind of provider (`tools/ui/fake_model.py`), so no test needs an account or a network.

## Roadmap

**Done.** Run-time control flow (`while`, `if / else`, `switch`, `def`, arrays, assignment), a first noise model, the circuit diagram, the backwards debugger, the resource estimator, cheap multi-shot runs, Pauli frames for noisy Clifford circuits, single-precision kernels with a benchmark against Qiskit Aer, and lessons on algorithms, the surface code and post-quantum cryptography. A bridge to IBM Quantum Platform and to IonQ's simulators: translators to their native gates, one that places the qubits on the whole chip from its latest calibration, a local prediction with the device's own noise (per-qubit errors, T1 and T2), and errors explained in plain words. An IDE that works from the keyboard and with a screen reader, and a compiler that suggests the closest valid name on a typo. Exercises with a grader, and an AI assistant that works with local and cloud models.

**Next — more realistic noise in the simulator.** The IBM prediction already models per-qubit errors and T1 / T2; the noise model in the engine settings still applies the same rates to every qubit. Still to do there: dephasing, noise per qubit and per gate, and device profiles you can pick for the engine's own noise model (the dialog of remote devices already has practice copies of real devices).

**Then — a richer language.** Subroutines that return values in `.qr2`, `break` and `continue`, and run-time `float` variables.

**Later — more of the real hardware.** Jobs on IonQ's quantum computers (everything is ready but the sending), the QPY format in which Qiskit sends circuits, and other providers.

## License

MIT. See [LICENSE](LICENSE). The libraries inside the binary keep their own licenses, which are in [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt): include that file when you distribute the binary. What changed in each version is in [CHANGELOG.md](CHANGELOG.md), and how to cite the project in [CITATION.cff](CITATION.cff).
