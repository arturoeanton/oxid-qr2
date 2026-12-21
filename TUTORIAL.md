# oxid-qr2 IDE tutorial

This is a step-by-step tour of the web IDE. It takes about twenty minutes and needs no previous knowledge of quantum computing: every step tells you what to click and what you should see.

The lesson texts inside the IDE are written in Spanish. The interface itself is in English, and this tutorial explains what each lesson shows, so you can follow along either way.

**Contents**

1. [Start the IDE](#1-start-the-ide)
2. [The window at a glance](#2-the-window-at-a-glance)
3. [Run a program and stop at breakpoints](#3-run-a-program-and-stop-at-breakpoints)
4. [Step forward, step back, and read the circuit](#4-step-forward-step-back-and-read-the-circuit)
5. [Measure a qubit by hand](#5-measure-a-qubit-by-hand)
6. [Programs with their own form](#6-programs-with-their-own-form)
7. [Create your own project](#7-create-your-own-project)
8. [Programs that decide while they run](#8-programs-that-decide-while-they-run)
9. [Turn on noise](#9-turn-on-noise)
10. [Estimate the machine a program would need](#10-estimate-the-machine-a-program-would-need)
11. [Take a program to another tool with OpenQASM](#11-take-a-program-to-another-tool-with-openqasm)
12. [Backends and engine tuning](#12-backends-and-engine-tuning)
13. [Arrange the panels](#13-arrange-the-panels)
14. [Quick reference](#14-quick-reference)

---

## 1. Start the IDE

Build and start the server:

```bash
cargo build --release
./target/release/oxid-qr2d
```

Open <http://localhost:9000> in your browser. If the port is taken, start it with `--port 9100` and open that port instead.

## 2. The window at a glance

![The IDE just after opening, with lesson 1 loaded](docs/img/01-overview.png)

The top bar has three groups, from left to right:

- **The program selector.** It lists the guided lessons and, below them, your own projects. Next to it are `+ project` and `save a copy`.
- **The backend selector.** It chooses which simulator runs the program. Leave it on `CPU SoA (f32)` for now.
- **The run controls:** `Compile`, `Run`, `⏪`, `Back`, `Step`, `Breakpoint`, pause and `Reset`.

Under the top bar, a status line shows the state (`READY`, `PAUSED`, `FINISHED`), the number of qubits, how many operations have run, and the memory in use.

The rest of the window is made of panels:

| Panel | What it shows |
|---|---|
| **Editor** | The source of the program. It recompiles as you type. |
| **Live qubits** | One Bloch sphere per qubit, updated while the program runs. |
| **Circuit** | The program drawn as a circuit diagram. |
| **Spectrum** | The probability of each basis state, or a histogram of measurements. |
| **Program panel** | The form that a program can bring with it (empty for most lessons). |
| **Log** | Breakpoint messages, results and errors. |
| **Engine · live tuning** | Simulator settings, including the noise model. |

**How to read a Bloch sphere.** The needle points up for `|0⟩` and down for `|1⟩`. On the equator the qubit is an equal mix of both, and the colour of the needle tells the phase (red `+1`, green `+i`, cyan `−1`, violet `−i`). The number under the sphere, `P₁`, is the probability of measuring 1. When a qubit is entangled with another one its needle shrinks towards the centre and an orange ring appears around the sphere.

## 3. Run a program and stop at breakpoints

1. In the program selector choose **2 · Bell y colapso fantasmal**. This lesson builds a Bell pair: two qubits that are perfectly correlated.
2. Click **Breakpoint**. The program runs until its first `breakpoint` statement and pauses.
3. Click **Breakpoint** again.

![Lesson 2 paused at its second breakpoint](docs/img/02-breakpoint.png)

What you should see:

- The status line says `PAUSED` and `op 3/8`: three of eight operations have run.
- In the editor, the line where the program stopped is highlighted.
- In the Log, each breakpoint prints the message written in the program.
- In **Live qubits**, `alice[0]` has moved to the equator (`P₁ 50%`) because a Hadamard gate was applied to it. `bob[0]` has not been touched yet.

The other run controls:

- **Run** executes the program to the end without pausing. Breakpoint messages still go to the Log.
- **Pause** (the `⏸` button) interrupts a long run.
- **Reset** returns every qubit to `|0⟩` so you can start again.
- The **animated** checkbox slows `Run` down so that you can watch the qubits move.

## 4. Step forward, step back, and read the circuit

1. Choose **3 · Teleportación cuántica**. This lesson moves the state of one qubit onto another using an entangled pair and two classical bits.
2. Click **Breakpoint** three times.
3. Click **Step** twice. Each click executes exactly one statement.
4. Click **Back** once. The last statement is undone.

![The teleportation lesson after stepping forward and then back](docs/img/03-step-back.png)

**Going back is exact.** `Back` undoes one statement and `⏪` returns to the previous breakpoint. A measurement that you step back over and then repeat gives the same outcome as the first time, so you can move back and forth around an interesting moment without changing the story. This works on every backend.

**The Circuit panel** draws the program the way it appears in textbooks:

![The circuit of the teleportation lesson](docs/img/04-circuit.png)

- Each horizontal line is a qubit. The bottom line, `classical`, carries the measured bits.
- A box is a gate on one qubit. A dot joined to a `⊕` is a controlled-NOT.
- A box with an `M` and an arrow down to the classical line is a measurement.
- A dotted vertical line is a breakpoint.
- Operations that already ran are bright, the ones still to come are dim, and the next one is highlighted.
- Move the mouse over an element to see what it is. Click it to jump to its line in the editor.
- With **follow** ticked, the diagram scrolls so that the current position stays visible.

## 5. Measure a qubit by hand

1. Go back to lesson **2 · Bell y colapso fantasmal**.
2. Click **Breakpoint** three times. Both qubits are now entangled: both needles have shrunk and both spheres have an orange ring.
3. Click on the sphere of `alice[0]`.

![A manual measurement of one half of a Bell pair](docs/img/11-collapse.png)

The click performs a real measurement. The Log reports the outcome (`alice[0] → |0⟩` or `|1⟩`), and `bob[0]` jumps to the same value at the same instant, although nothing was done to it. That is the correlation the lesson is about. Click **Back** and the manual measurement is undone like any other step.

## 6. Programs with their own form

A `.qr2` program can declare an HTML panel with the `ui` statement. The IDE shows it in the **Program panel**, isolated in a sandboxed iframe.

1. Choose **8 · Hola formulario**.
2. In the Program panel, move the slider to change the angle.
3. Click **Medir 50 veces** ("measure 50 times").

![Lesson 8: a slider and a button declared by the program](docs/img/06-form.png)

The form compiles the program with the angle you chose, runs it fifty times and compares the result with the theory. The program declares the value the form can change with `param theta = 1.0;`. Parameters also appear as chips above the editor.

Lessons 9, 10, 11 and 14 use the same mechanism for larger panels.

## 7. Create your own project

1. Click **+ project** and type a name, for example `my_first_project`. The editor opens a small starting program.
2. Click **+ form** in the tab bar of the editor and type a name, for example `controls`. A new tab opens with the HTML of the form, and the program gets a `ui` line that declares it.

![A new project with a form called "controls"](docs/img/10-project.png)

Things to know about projects:

- A project is one program plus its forms. Each one is a tab in the editor.
- Everything is saved automatically **in this browser** as you type. Nothing is sent to a server. Use **download** in the tab bar if you want a file.
- **save a copy** turns whatever is open (a lesson, for example) into a project of your own that you can modify.
- **archive** hides a project from the main list without deleting it; it can be restored later. **delete** removes it permanently.
- **remove form** deletes the form of the current tab together with its `ui` line.
- **open…** loads a `.qr2` or OpenQASM file from your disk.

## 8. Programs that decide while they run

A `for` loop is expanded when the program is compiled. A `while` loop is different: how many times it runs depends on what the measurements give.

1. Choose **13 · Decidir sobre la marcha**. It keeps trying to prepare a state until a "witness" qubit confirms that the attempt worked, and counts the attempts.
2. Click **Breakpoint** several times and watch the line under the qubits.

![Lesson 13 paused inside the program, with its integer variables shown](docs/img/07-control-flow.png)

What to look at:

- Under the spheres, next to the classical registers (`creg:`), there is a new group, `int:`. It shows the run-time variables of the program: here `intentos` (the number of attempts) and the array `historial`.
- In the Circuit panel, the violet brackets are the `while` and `if` blocks, with their condition written vertically. The body of the loop appears once in the diagram, however many times it runs.
- Click **Run** a few times. The number of attempts changes from run to run, because it is decided by the measurements.
- **Back** and `⏪` work inside loops too.

The run-time constructs are `int` variables and arrays, assignment, `while`, `if / else`, `switch` and `def` subroutines. The README has a one-page reference.

## 9. Turn on noise

Real qubits make mistakes. The **Noise model** box in the Engine panel has three settings, in percent:

- **1-qubit error**: after each one-qubit gate, the qubit receives a random X, Y or Z with this probability.
- **2-qubit error**: the same, for each qubit of a gate that acts on two or more qubits.
- **readout error**: the probability of writing down the opposite bit when measuring.

With every value at 0 the simulation is ideal. Lesson 14 turns the noise on for you:

1. Choose **14 · Ruido y corrección de errores**. The 1-qubit error is set to 4 %.
2. In the Program panel click **Comparar** ("compare").

![Lesson 14: an unprotected qubit against three qubits with error correction](docs/img/08-noise.png)

The lesson stores a 1 in two ways: in a single qubit, and spread over three qubits that are checked and corrected on every round. The panel runs the program 400 times and counts how often each copy was ruined. In the screenshot the single qubit failed in 9.8 % of the runs and the protected one in 3.8 %. Your numbers will differ a little, because the errors are random.

Then experiment:

- Set the 1-qubit error to 1 % and compare again. The advantage of the code grows.
- Set it to 20 %. The code stops helping: error correction only works when the physical error rate is low enough.

Two things to keep in mind. First, the errors are sampled, a different set on every run, so a single run tells you little: look at averages. The Log shows how many errors were injected in each run. Second, while noise is on, gate fusion is switched off, so the simulation is slower.

## 10. Estimate the machine a program would need

1. Choose **7 · Shor N=15 (compuertas puras)**.
2. Click **resources** in the editor toolbar.
3. Double-click the title bar of the Log panel to maximize it (press `Esc` to go back).

![The resource estimate for Shor's algorithm on N = 15](docs/img/05-resources.png)

The report has two parts:

- **What the program contains.** An exact count after lowering the program to elementary gates: logical qubits, Clifford gates, T gates, Toffolis, arbitrary rotations and measurements. T gates are the expensive ones on an error-corrected machine, so the total **T count** is the number that matters.
- **What machine that needs.** A rough estimate for a surface-code machine: the code distance, the number of physical qubits and the run time.

The second part is a textbook model with fixed assumptions (they are listed at the bottom of the report). Use it to compare programs and to get orders of magnitude, not as an engineering figure. For a program with run-time loops, the body of each loop is counted once.

The same report is available from the command line:

```bash
./target/release/oxid-qr2d estimate program.qr2 --error-rate 1e-3 --budget 1e-2
```

## 11. Take a program to another tool with OpenQASM

1. Open any lesson, for example **2 · Bell y colapso fantasmal**.
2. Click **export QASM** in the editor toolbar.

![The Bell lesson translated to OpenQASM 3 in a new tab](docs/img/09-export-qasm.png)

A new tab opens with the program translated to standard OpenQASM 3, lowered to elementary gates. Use **download** to save it and open it in Qiskit, Cirq or Braket. Breakpoints and forms are written as `// @qr2 …` comments, which other tools ignore.

The opposite direction works as well: **open…** accepts OpenQASM 2.0 and 3.x files, and lesson **12 · OpenQASM: el idioma común** is itself an OpenQASM file that runs with breakpoints and all the panels.

## 12. Backends and engine tuning

The backend selector in the top bar changes the simulator without touching the program:

| Backend | Use it for |
|---|---|
| CPU SoA | The default: exact, up to about 30 qubits |
| Metal | Large state vectors on the GPU (macOS) |
| Block-FP16 | The same state in less memory, with a small loss of precision |
| Hybrid Oracle | Shor's algorithm without helper qubits |
| MPS | Many qubits with little entanglement (lesson 6 uses 60) |
| Clifford | Hundreds of qubits, if the circuit uses only Clifford gates (lesson 6b uses 200) |

The **Engine** panel changes how the simulator works while you use it:

- **Gate Fusion** merges neighbouring gates into bigger blocks. It makes long programs faster. The line below it tells how many gates were merged.
- **Cache tile** controls how the state is split to fit the processor cache.
- **Max RAM Guard** is a memory limit. A program that would need more is refused instead of freezing the machine.
- **Noise model** is described in [step 9](#9-turn-on-noise).
- **Physical telemetry** shows memory in use, speed and numerical drift.

Every change recompiles the program immediately.

## 13. Arrange the panels

Each panel has three small buttons at the right of its title bar:

- `⇄` moves the panel to another zone of the window.
- `▾` collapses it to its title bar, and expands it again.
- `⤢` maximizes it. Double-clicking the title bar does the same, and `Esc` goes back.

Drag the borders between panels to resize them. **Reset layout**, at the right of the status line, restores the original arrangement.

## 14. Quick reference

| Control | What it does |
|---|---|
| `Compile` (Ctrl+Enter) | Compile the program now |
| `Run` | Run to the end |
| `Breakpoint` | Run to the next breakpoint |
| `Step` | Execute one statement |
| `Back` | Undo the last statement |
| `⏪` | Go back to the previous breakpoint |
| `⏸` | Pause a run |
| `Reset` | Return to `|00…0⟩` |
| Click on a qubit | Measure it by hand |
| `+ project` / `save a copy` | Create a project / copy what is open into one |
| `archive` / `delete` | Hide a project / remove it permanently |
| `+ form` / `remove form` | Add / remove an HTML form |
| `open…` | Load a `.qr2` or OpenQASM file |
| `export QASM` | Translate to OpenQASM 3 |
| `resources` | Estimate the fault-tolerant machine the program would need |

A link of the form `http://localhost:9000/#03_teleportacion_cuantica` opens the IDE directly on a lesson. The identifier is the file name of the lesson without its extension.

For the language itself, see the one-page reference in the [README](README.md#language-reference-in-one-page).
