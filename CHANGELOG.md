# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the versions follow [Semantic Versioning](https://semver.org/).

## [0.1.0] - 2026-12-23

The first release.

### The language and its tools

- `.qr2`: registers, gates, `ctrl` / `inv`, `compute … action … uncompute`, parameters, breakpoints with a message, and modular arithmetic.
- Decisions at run time: `while`, `if / else`, `switch`, `int` variables and arrays, and `def` subroutines.
- OpenQASM 2.0 and 3.x in, OpenQASM 3 out, checked against Qiskit.
- A readable OpenQASM 3 export that keeps loops, conditions, names, subroutines and comments, with `compute … uncompute` as a `gate` and `inv @` that gate. The gate by gate version is still there (**Export for hardware**, `export --hardware`), and it is the one devices receive.
- Lesson 12b and three exercises to learn OpenQASM from `.qr2`, and the other way round.
- Errors about OpenQASM that is not supported say how to write it instead, with an example that works.
- What each OpenQASM instruction does, in one line, when the mouse rests on it (or with `Ctrl .`).
- The program in both languages, **side by side**, with the line of the caret marked in each.
- `qr2.inc`: Fourier transforms, adders, modular multiplications and powers, and Grover oracles as OpenQASM gates. Exported programs include it, and so can yours.
- From OpenQASM back to `.qr2` (**Convert to .qr2**, `export --qr2`), without losing anything of an exported program: circuit, breakpoints, forms, parameters, names and comments.
- Remainders of numbers that may be negative mean the same in the exported text, whatever sign the other tool gives them.
- Files written by Windows editors work too (byte order mark, CRLF).
- A resource estimator, and error messages that suggest the closest valid name.
- A translator to the native gates of IonQ's trapped ions (`gpi`, `gpi2`, and `zz` or `ms`): one two-qubit gate per controlled gate, and no swaps.
- A command line: `run`, `export`, `estimate`, `exercises` and `check`. `run` uses the simulator that the file asks for.

### The simulators

- Seven backends: state vector (CPU and Metal), state vector in half precision, hybrid oracle, MPS, CAMPS and Clifford tableau.
- Noise: depolarizing errors, amplitude damping and readout errors.
- Many runs in one go: sampling, Pauli frames or parallel trajectories, chosen automatically.
- MPS and CAMPS say how much of the state survived, also in many runs and on the command line.
- An Auto backend that looks at the program and chooses the simulator, with local rules or with Jev, TypeSafe's decision model.
- Exact step back on every backend.
- Vector kernels for every pair of qubits, and many gates in each trip through memory.
- Many runs from a single simulation on every backend but CAMPS. Repeated runs that cannot be sampled share what they have in common: runs with the same outcomes so far are simulated once.
- Half precision runs as fast as the exact simulator, with half of its memory.
- The Clifford tableau works by columns, 64 rows at a time.
- Long programs compile in 40% less time, and are translated for a device in half the time.
- Measuring a whole register takes about as long as measuring one qubit.
- Metal applies many gates per dispatch, in the fast memory of the GPU.
- Threads and buffers follow the size of the state, also in the IDE.
- Noise errors travel in the same batch as the gates, and many noisy runs of a small program chosen for Metal use the CPU, which is faster there.
- The page draws at full rate only while something changes, and leaves the processor to the simulation at rest.
- MPS and CAMPS split tensors with a Hermitian eigenproblem and multiply matrices on all the cores.
- The Bloch spheres of all the qubits come from two or three trips through memory.

### The IDE

- A menu for everything that opens, a quiet top bar, and a bar at the bottom with what is open, the state, the simulator and the panels. Closed panels leave their room to the others and come back with a click.
- An error shows in the state, the qubits and the circuit, with a button that corrects a mistyped name.
- Names and confirmations are asked in the page, shortcuts are written with the keys of your computer, and every control is within reach on a phone.
- Live Bloch spheres, circuit, spectrum, histogram of many runs, breakpoints, projects, and programs with their own form.
- A light and a dark theme: the IDE follows the system until you pick one with `◐`, and the drawings and lesson forms change with it.
- A picker with a card for every lesson, exercise and project, and a search box (`Ctrl O`, or **Open…** in the menu; **Exercises…** and **My projects…** show one section).
- What you change in a lesson, and what you type in its form, is kept in the browser and marked on its card, until you restore the original. A line above the editor says so at the first change, with a button to save a copy as a project, and also when a new version of the lesson has arrived, or when there was no room to keep the changes. The browser asks before closing the page only in that last case.
- 26 lessons and 34 exercises with a grader, which also works from the command line.
- The RSA vault makes real keys of any size up to RSA-2048. Breaking one climbs with real keys until the memory of the computer runs out, and two live clocks show what finishing would take: a fault-tolerant quantum computer against this simulator. How far it can go is read from the RAM guard and from the exact arithmetic.
- The RSA vault breaks a key made elsewhere: **Import a public key** takes N, e and the ciphertext from CrypTool-Online or dCode (decimal or `0x` hexadecimal, one or several blocks, or the three pasted at once), refuses with the reason what is not an RSA key worth Shor (even, prime, a power of a prime, a block not below N), and after the attack shows p, q, φ(N), d and the message as that website encoded it. It also works from the form inside the dialog of remote devices.
- An assistant that works with Ollama, any OpenAI-compatible service or the Anthropic API.
- Programs on IBM Quantum devices, next to a local prediction with the device's noise that can be stopped.
- Programs that decide at run time run on IBM devices as dynamic circuits (`if` / `else` on measured bits).
- IonQ, as a second provider in the dialog of remote devices (the `Devices` button): programs run on IonQ's simulators, ideal or with the noise of its machines, next to the ideal result and to the same noise model computed here. Practice copies `fake_forte` and `fake_aria` need no account. Nothing is sent to IonQ's quantum computers.
- Practice copies of real IBM devices (`fake_kingston`, `fake_fez`): translate and simulate with their calibration without an account; `oxid-qr2d ibm-snapshot` refreshes them.
- `python/`: a Qiskit `BackendV2`, `SamplerV2` and `EstimatorV2` that run Qiskit circuits on the oxid-qr2 simulators; `SamplerV2` has the interface of Qiskit Runtime's.
- Remote devices: programs with a form. The form opens in the dialog (IBM and IonQ) under **Program data**, with the values it will send; its `run` and `shots` are served from one job's samples and answered as a local run would be, with `source` saying where the result came from, and a `remote_result` message for every form when a job ends. Before sending, the dialog says if the form needs several jobs or cannot work with a device (stepping, reading the state); a form can declare it with `<meta name="qr2-hardware">`. Lessons 9, 11, 14b, 17, 18, 19 and 23 declare why they need several jobs.
- Remote devices run what fits them. Before sending, `while` loops with a limit and `int` variables are written out over the paths the measurements can take, every measurement writes its own hidden bit and the program's registers are rebuilt from them, and a program that measures nothing is measured at the end. For IonQ, and for IBM devices without dynamic circuits, decisions on measured bits become controlled gates (deferred measurement), with a copy to a new qubit when the measured one is used again and a `reset` as a copy and a correction. The dialog says what was rewritten and how many qubits and two-qubit gates it adds; Lessons that reach the practice copies: IBM 25 of 26, IonQ 23 of 26. A test simulates each rewritten lesson and compares it with the original.
- Remote devices: a program that a device cannot take is refused with what to change and a short example. When a loop would fit with fewer rounds, or a program with decisions would run as measured counts, a button does it.
- IonQ: a sweep of a `param` in one job, with one circuit per value, on IonQ's simulators and on the practice copies.
- IonQ: its quantum computers can be chosen to see the translated program and the price IonQ estimates for it, with debiasing or not. Sending to them is turned off in this version.
- Remote devices: a **Compare** tab translates the program for every device, shows gates, expected errors, queue and cost side by side, and recommends one. Nothing is sent.
- Remote devices: circuits of more than 24 qubits have a local model with noise and an ideal result too, with matrix product states, 30 seconds and 2 GB at most. The result says how many runs there was time for and how much of the state was kept.
- Remote devices: a `while` with no limit of its own is written out 8 times, or as many as you choose (up to 16), and the dialog says that longer runs leave the loop there. A `swap` inside an `if` no longer costs qubits on IBM.
- IonQ: measurements in the middle of a program move to the end, with one more qubit for each measured qubit that goes on being used, so these programs also run in native gates and on IonQ's noisy simulators.
- `docs/DEVICES.md`: what runs on each device, lesson by lesson and exercise by exercise, kept true by the tests.
- Remote devices: a program is estimated before it is translated. If its answer would be noise and it has more than 20,000 two-qubit gates, the dialog says so, with the useful limit of the device, and translates only on request. The translation shows its stage and time and can be cancelled, as can the noisy simulation. A program of more than a million operations is refused with the reason.
- Lessons that do not fit a remote device are marked in the list and at the top (**simulator only**, **not on IonQ**), with the reason; a lesson declares it with `//! devices:`, and a test checks it against the translators.
- IBM: the size of a program is limited by the chosen device and by the part of its chip that works. A program that would measure more than 64 qubits is refused when it is prepared, not after pressing Run.
- IBM: qubits are placed on the whole chip, where the program is most likely to end without an error, instead of on one row. Over 21 circuits it comes out even with Qiskit's transpiler at its highest level (`tools/compare_mapping.py`).
- IBM: the local noise model loses energy and phase for real (T1, T2), and agrees with Qiskit Aer on the same calibration (`tools/compare_noise.py`).
- Practice devices: long and wide circuits are simulated up to 15 times faster.
- IBM: jobs made elsewhere. **Jobs at IBM…** lists the instance's jobs, and a Sampler or Estimator job made with Qiskit or on another computer can be brought into the list with its results; OpenQASM circuits are simulated here for the ideal result.
- IBM: fractional gates are used only where they save two-qubit gates. IBM twirls no gate of a circuit with any of them, `rx` included, and refused such a job with twirling asked for.
- IBM: sweeps. A `param` of the program can be run at up to 25 values in one job, one circuit per value, for counts and for expectation values. The results are drawn as a curve along the parameter: the device, the local model and the ideal, with a table.
- IBM: fractional gates. On devices that offer them, the translation uses `rzz(θ)` and `rx(θ)` where they save gates (a controlled rotation takes one `rzz` instead of two `cz`; a QAOA layer on five qubits goes from 12 `cz` to 6 `rzz`), with the calibrated `rzz` error in the local model. The practice devices carry that calibration (new snapshots of ibm_kingston and ibm_fez).
- IBM: expectation values (the Estimator primitive). Observables are written in the dialog (`ZZ`, `0.5 X0 X1 - Z1`); the device can apply readout correction (TREX) and zero-noise extrapolation (ZNE), and the same corrections are worked out here on the noise model, also on practice devices.
- OpenQASM 3 as Qiskit and the specification write it: no version line, physical qubits (`$0`), aliases (`let`), subroutines that return a value, bits of an integer, `~` and `durationof`. Circuits exported by Qiskit (decisions, loops, `switch`, registers that share bits, transpiled for a device) are compared with Qiskit Aer, and the specification's examples are run by `tools/openqasm_examples.py` (10 of 21 run; the rest are explained).
- Qiskit package: classical bits keep their place, outside registers and under any register name, `delay` is taken, gates that OpenQASM 3 cannot write are taken apart, and a parameter without a value is refused by name.
- The local prediction with the device's noise counts the right bits in programs that reset qubits.
- IBM jobs can ask the device for error mitigation: twirling of gates and readouts, and dynamical decoupling.
- Every IBM job carries a time limit, the dialog shows the compute time left this period, and each finished job shows the device time it used.
- A Stop button ends whatever is running: the program, many runs, or what a form was doing.
- Works from the keyboard, with a screen reader, and on a narrow screen.
