# oxid-qr2 IDE tutorial

This is a step-by-step tour of the web IDE. It takes about twenty minutes and needs no previous knowledge of quantum computing: every step tells you what to click and what you should see.

The interface, the lessons and the compiler messages are in English.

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
12. [Learn view, Lab view, themes and the command palette](#12-learn-view-lab-view-themes-and-the-command-palette)
13. [Backends and engine settings](#13-backends-and-engine-settings)
14. [Arrange the panels](#14-arrange-the-panels)
15. [Help inside the IDE](#15-help-inside-the-ide)
16. [A tour of the algorithm lessons](#16-a-tour-of-the-algorithm-lessons)
17. [A tour of the post-quantum lessons](#17-a-tour-of-the-post-quantum-lessons)
18. [Practise with the exercises](#18-practise-with-the-exercises)
19. [Work with the assistant](#19-work-with-the-assistant)
20. [Run on a real quantum computer](#20-run-on-a-real-quantum-computer)
21. [Quick reference](#21-quick-reference)

---

> The screenshots in this tutorial are generated from the running IDE with `python3 tools/ui/screenshots.py`. The IBM Quantum and IonQ pictures use example devices and results, not a real account, and the assistant's answers come from a script, not from a model.

## 1. Start the IDE

Build and start the server:

```bash
cargo build --release
./target/release/oxid-qr2d
```

Open <http://localhost:9000> in your browser. If the port is taken, start it with `--port 9100` and open that port instead.

Keep that terminal open: the page talks to the server all the time. If you stop it, the page says so, switches the run controls off, and reconnects by itself when the server is back. What you write meanwhile stays in the page and is stored as soon as the server answers again, so do not close the tab before that.

## 2. The window at a glance

![The IDE just after opening, with lesson 1 loaded](docs/img/01-overview.png)

The IDE opens in the **Learn** view, which shows only what you need to follow a program. The top bar has three groups:

- **Left: the menu.** The **Menu ▾** button holds everything you can open and do with a program. **Open…** (`Ctrl O`) shows the lessons, the exercises and your projects; **Exercises…** and **My projects…** show only those. Below are create, copy, open, export and more. The bar at the bottom of the window says what is open.
- **Centre: the transport.** The buttons that move through the program, like the controls of a music player: `▶` (which becomes `⏸` while something runs) and `■`, then `⏪ ⏮ ⏭ ⏩`, and `×1000`. Hover over any of them to see its name and its key.
- **Right: around the program.** `Devices` runs it on a remote device, `AI` opens the assistant, the gear `⚙` opens the engine settings, and `?` the help.

The bar at the bottom has the rest: **Panels** opens and closes each panel; the middle shows what is open, the state (`ready`, `paused`, `finished`), the number of qubits and how many operations have run; and at the right are the simulator (leave it on `CPU SoA (f32)` for now), the **Learn / Lab** switch and the theme `◐`.

The shortcuts in this tutorial are written with `Ctrl`. On a Mac it is `⌘`, and the IDE writes it that way.

There is no Compile button: the program is compiled automatically while you type.

Between the two bars there are three panels:

| Panel | What it shows |
|---|---|
| **Editor** | The source of the program. |
| **Live qubits** | One Bloch sphere per qubit, updated while the program runs. The banner at the top carries the message of the lesson or of the last breakpoint. |
| **Circuit** | The program drawn as a circuit diagram. |

A fourth panel, **Program panel**, appears on the right only when the program brings its own form (see [step 6](#6-programs-with-their-own-form)). The log and the spectrum live in the Lab view (see [step 12](#12-learn-view-lab-view-themes-and-the-command-palette)).

**How to read a Bloch sphere.** The needle points up for `|0⟩` and down for `|1⟩`. On the equator the qubit is an equal mix of both, and the colour of the needle tells the phase (red `+1`, green `+i`, cyan `−1`, violet `−i`). The number under the sphere, `P₁`, is the probability of measuring 1. When a qubit is entangled with another one its needle shrinks towards the centre and an orange ring appears around the sphere.

## 3. Run a program and stop at breakpoints

1. Open **Menu ▾**, at the top left, and choose **Open…** (or press `Ctrl O`). Every lesson, exercise and project is a card that says in a line what it is about. Type `bell` and press `Enter`, or click the card **2 · Bell pairs and spooky collapse**. This lesson builds a Bell pair: two qubits that are perfectly correlated.
   ![The picker: lessons, exercises and projects as cards, with a search box](docs/img/44-picker.png)

   From the keyboard, `↓` goes from the search box to the cards, the arrows move between them, `Enter` opens one and `Esc` closes. The search looks at the number, the title and the summary: try `rsa`, `12` or `noise`. Small marks say which lessons you have finished, which bring a form, and on whose devices each one runs.

2. Click `⏩` (**next breakpoint**). The program runs until its first `breakpoint` statement and pauses.
3. Click `⏩` again.

![Lesson 2 paused at its second breakpoint](docs/img/02-breakpoint.png)

What you should see:

- The bar at the bottom says `paused` and `op 3/8`: three of eight operations have run.
- In the editor, the line where the program stopped is highlighted.
- The banner above the qubits shows the message written in that `breakpoint`.
- In **Live qubits**, `alice[0]` has moved to the equator (`P₁ 50%`) because a Hadamard gate was applied to it. `bob[0]` has not been touched yet.

The other transport buttons:

- `▶` (**run**) executes the program to the end without pausing.
- `⏸` (**pause**) interrupts a long run; `▶` continues it.
- `■` (Stop) ends whatever is running and goes back to the start: the program, many runs, or what a form was doing (such as breaking a key in lesson 11). It turns red while there is something to stop.
- `×1000` runs the whole program a thousand times and counts what it measured (see [step 12](#12-learn-view-lab-view-themes-and-the-command-palette)).

When the program reaches the end, a line under the banner says what the lesson was about and why the next one follows, with a **Next: …** button that opens it. A lesson you have finished gets a tick (✓) on its card, so you can see how far you are.

![After running lesson 1: the line that leads to lesson 2 and its button](docs/img/30-next-lesson.png)

## 4. Step forward, step back, and read the circuit

1. Choose **3 · Quantum teleportation**. This lesson moves the state of one qubit onto another using an entangled pair and two classical bits.
2. Click `⏩` three times.
3. Click `⏭` (**step**) twice. Each click executes exactly one statement.
4. Click `⏮` (**step back**) once. The last statement is undone.

![The teleportation lesson after stepping forward and then back](docs/img/03-step-back.png)

**Going back is exact.** `⏮` undoes one statement and `⏪` returns to the previous breakpoint. A measurement that you step back over and then repeat gives the same outcome as the first time, so you can move back and forth around an interesting moment without changing the story. This works on every backend.

**The Circuit panel** draws the program the way it appears in textbooks:

![The circuit of the teleportation lesson](docs/img/04-circuit.png)

- Each horizontal line is a qubit. The bottom line, `classical`, carries the measured bits.
- A box is a gate on one qubit. A dot joined to a `⊕` is a controlled-NOT.
- A box with an `M` and an arrow down to the classical line is a measurement.
- A dotted vertical line is a breakpoint. Violet brackets are run-time `while` and `if` blocks.
- Operations that already ran are bright, the ones still to come are dim, and the next one is highlighted.
- Move the mouse over an element to see what it is. Click it to jump to its line in the editor.
- With **follow** ticked, the diagram scrolls so that the current position stays visible.
- **SVG** saves the whole circuit as a vector drawing, black on white, ready for a paper or a slide.

## 5. Measure a qubit by hand

1. Go back to lesson **2 · Bell pairs and spooky collapse**.
2. Click `⏩` three times. Both qubits are now entangled: both needles have shrunk and both spheres have an orange ring.
3. Click on the sphere of `alice[0]`.

![A manual measurement of one half of a Bell pair](docs/img/11-collapse.png)

The click performs a real measurement. `alice[0]` falls to `|0⟩` or `|1⟩`, and `bob[0]` jumps to the same value at the same instant, although nothing was done to it. That is the correlation the lesson is about. Click `⏮` and the manual measurement is undone like any other step. (In the Lab view the log also records the outcome.)

## 6. Programs with their own form

A `.qr2` program can declare an HTML panel with the `ui` statement. When it does, a **Program panel** appears on the right, with the form isolated in a sandboxed iframe. Programs without a form do not show that panel at all.

1. Choose **8 · Hello form (`param` + `ui`)**.
2. In the Program panel, move the slider to change the angle.
3. Click **Measure 50 times**.

![Lesson 8: a slider and a button declared by the program](docs/img/06-form.png)

The form compiles the program with the angle you chose, runs it fifty times and compares the result with the theory. The program declares the value the form can change with `param theta = 1.0;`. Parameters also appear as chips above the editor.

Lessons 9, 10, 11 and 14 use the same mechanism for larger panels.

The same form also opens in the dialog of remote devices, to send the program to IBM or IonQ with the values chosen in it and to read the device's answer (section 20, *Programs with a form*). A form that knows it needs the simulator itself, or several jobs, can say so in a tag of its own, which the dialog shows before sending:

```html
<meta name="qr2-hardware" content="jobs: one job for each angle of the curve.">
```

`yes` means one job is enough, `jobs: …` that each set of data it tries is one more job, and `no: …` that it cannot work with a device; the text after the colon is the reason shown. Without the tag, the dialog judges by what the form's code asks for.

## 7. Create your own project

Everything about projects and files is in the **Menu ▾** menu:

![The menu](docs/img/12-project-menu.png)

1. Open **Menu ▾** and choose **New project…**. Type a name, for example `my_first_project`. The editor opens a small starting program.
2. Click **+ form** in the tab bar of the editor and type a name, for example `controls`. A new tab opens with the HTML of the form, the program gets a `ui` line that declares it, and the Program panel appears.

![A new project with a form called "controls"](docs/img/10-project.png)

Things to know about projects:

- A project is one program plus its forms. Each one is a tab in the editor.
- The program is compiled as you type. An error shows its line and the reason under the editor; when the problem is a mistyped name (`cnto`, `mesure`, a register that does not exist), the message proposes the closest valid one and a button, such as **Change to cnot**, corrects it. **Go to it** puts the cursor on the mistake. Until it is fixed, the status says in which line it is, and the qubits stay as they were.
- The editor helps while you type: Enter keeps the indentation, Tab and Shift+Tab move the selected lines, and Ctrl+/ (⌘/ on a Mac) turns them into comments and back. Long lines are wrapped; **wrap lines** switches that off.
- **What you change in a lesson is kept too**, in this browser, along with what you typed in its form: it is there when you come back from another one, when you reload the page and tomorrow. The lesson itself is never touched, and its card in the picker says **Modified**. **Menu ▾ → Restore the original lesson** asks, and then deletes your changes. The answers to the exercises are kept with your projects instead, so they follow you to any browser; there the entry says **Restore the original exercise**.
- The first time you change a lesson, a line above the editor says where your changes are kept, with a **Save a copy** button to turn them into a project of your own. `✕` closes it, and it is not shown again in that lesson.

  ![The first change to a lesson: where it is kept, and a button to save a copy](docs/img/53-lesson-note.png)

- If a new version of oxid-qr2 brings a different version of a lesson that you had changed, a line above the editor says so: **See the new one** opens it in another tab, next to yours, and **Keep mine** goes on with what you had. If the browser has no room left to keep your changes, it says that as well, and asks before you close the page: save a copy.
- Everything is saved automatically as you type, **on your computer**: the oxid-qr2 server keeps it in `~/.config/oxid-qr2/oxid-qr2.db`, so you find the same projects from any browser. Use **Menu ▾ → Download this file** if you want a file.
- You can have the same project open in two tabs of the browser: what you write in one appears in the other.
- Projects that an older version left in the browser are moved to that file the first time you open the IDE.
- To go back to a clean start, the menu has **Restore the original lesson** (deletes your changes to the open lesson), **Reset all settings…** (layout, view mode, theme and finished lessons; your projects and your changes to the lessons stay) and **Delete all projects…**.
- **Save a copy…** turns whatever is open (a lesson with your changes, for example) into a project of your own.
- **Archive** hides a project from the main list without deleting it; it can be restored later. **Delete** removes it permanently. Both appear in the menu only while a project is open.
- **remove form**, in the tab bar, deletes the form of the current tab together with its `ui` line.
- **Open file…** loads a `.qr2` or OpenQASM file from your disk. Dropping the file on the page does the same.

## 8. Programs that decide while they run

A `for` loop is expanded when the program is compiled. A `while` loop is different: how many times it runs depends on what the measurements give.

1. Choose **13 · Deciding on the fly**. It keeps trying to prepare a state until a "witness" qubit confirms that the attempt worked, and counts the attempts.
2. Click `⏩` several times and watch the line under the qubits.

![Lesson 13 paused inside the program, with its integer variables shown](docs/img/07-control-flow.png)

What to look at:

- Under the spheres, next to the classical registers (`creg:`), there is a new group, `int:`. It shows the run-time variables of the program: here `attempts` (the number of attempts) and the array `history`.
- In the Circuit panel, the violet brackets are the `while` and `if` blocks, with their condition written vertically. The body of the loop appears once in the diagram, however many times it runs.
- Click `▶` a few times. The number of attempts changes from run to run, because it is decided by the measurements.
- `⏮` and `⏪` work inside loops too.

The run-time constructs are `int` variables and arrays, assignment, `while`, `if / else`, `switch` and `def` subroutines. The README has a one-page reference.

## 9. Turn on noise

Real qubits make mistakes. Click the gear `⚙` to open the engine settings; the **Noise model** box has four settings, in percent:

- **1-qubit error**: after each one-qubit gate, the qubit receives a random X, Y or Z with this probability.
- **2-qubit error**: the same, for each qubit of a gate that acts on two or more qubits.
- **readout error**: the probability of writing down the opposite bit when measuring.
- **decay |1⟩ → |0⟩**: amplitude damping, the loss of energy that hardware calls T1. At every gate that touches it (`id`, waiting, included) a qubit in `|1⟩` falls to `|0⟩` with this probability. It does not work on the Clifford and CAMPS backends.

With every value at 0 the simulation is ideal. Lesson 14 turns the noise on for you:

1. Choose **14 · Noise and error correction**. The 1-qubit error is set to 4 %, and a `noise 4 %` chip appears in the status as a reminder. Clicking the chip opens the noise settings.
2. In the Program panel click **Compare**.

![Lesson 14: an unprotected qubit against three qubits with error correction](docs/img/08-noise.png)

The lesson stores a 1 in two ways: in a single qubit, and spread over three qubits that are checked and corrected on every round. The panel runs the program 20,000 times (it takes about a second: the runs are spread over all the processor cores) and counts how often each copy was ruined. In the screenshot the single qubit failed in about 12 % of the runs and the protected one in a little over 3 %. Your numbers will differ a little, because the errors are random.

Then experiment:

- Set the 1-qubit error to 1 % and compare again. The advantage of the code grows.
- Set it to 20 %. The code stops helping: error correction only works when the physical error rate is low enough.

Lesson **14b · Surface code: the threshold** takes the same idea to the code used on real devices. Its **Compare d = 3 and d = 5** button runs a 17-qubit and a 49-qubit version 20,000 times each and decodes every run. At the suggested noise of 0.2 % the bigger code fails several times less often. Raise the first three noise values to 2 % and compare again: now the bigger code is the worse one. The crossing point is the threshold.

Two things to keep in mind. First, the errors are sampled, a different set on every run, so a single run tells you little: look at averages. The banner shows how many errors were injected in the last run. Second, while noise is on the compiler does not fuse gates (each one must remain a place where an error can happen), so the simulation is somewhat slower.

## 10. Estimate the machine a program would need

1. Choose **7 · Shor N=15 (pure gates)**.
2. Open **Menu ▾** and choose **Estimate resources**. The IDE switches to the Lab view and writes the report in the log.
3. Double-click the title bar of the Output panel to maximize it (press `Esc` to go back).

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

1. Open any lesson, for example **4 · Grover: search with an oracle**.
2. Open **Menu ▾** and choose **Export to OpenQASM**.

![Grover's algorithm translated to OpenQASM 3 in a new tab](docs/img/09-export-qasm.png)

A new tab opens with the program in standard OpenQASM 3, with the same loops, names and comments. In the picture, each `compute` block of Grover's algorithm became a `gate`, and its `uncompute` is `inv @` that gate. Breakpoints and forms are written as `// @qr2 …` comments, which other tools ignore. Use **download** to save it.

Programs with a Fourier transform or modular arithmetic, like lesson **7 · Shor**, also start with `include "qr2.inc";`. It is a library of ordinary gates (`qft_8`, `cmod_mul_7_15`, `oracle_3`…) that oxid-qr2 already has. For another tool, press **qr2.inc** in the exported tab and keep that file next to the program. You can include it in the OpenQASM programs you write, too.

To learn one language from the other, tick **side by side** at the top of the editor:

![Grover's algorithm in both languages, side by side](docs/img/46-side-by-side.png)

Put the caret on a line and its translation is marked on the right, even if it is far away: a `compute` block marks the `gate` it became and the places where it is used. Click a line on the right to go to where it comes from. The translation follows what you type. While the program has an error, the last good translation stays, and the heading says so.

Rest the mouse on any OpenQASM instruction, on either side or in an exported tab, and a line of plain English says what it does with the qubits and bits it names. `Ctrl .` does the same for the instruction at the caret:

![What an instruction does, explained when the mouse rests on it](docs/img/47-explained.png)

To open the program in Qiskit, or to send it somewhere else, choose **Menu ▾ → Export for hardware** instead: the same circuit gate by gate, without loops or constants, which every tool reads.

The opposite direction works as well: **Open file…** accepts OpenQASM 2.0 and 3.x files, including what Qiskit writes with `qasm3.dumps` (also a circuit transpiled for an IBM device, with its physical qubits `$0`, `$1`…), and lesson **12 · OpenQASM: the common language** is itself an OpenQASM file that runs with breakpoints and all the panels.

Lesson **12b · From .qr2 to OpenQASM, phrase by phrase** goes through both languages with one small program: values, registers, gates, `compute … uncompute`, loops, controls and measurements. Open it, tick **side by side**, and move the caret down. Then three exercises, in the topic *Two languages*, ask you for a translation: one to OpenQASM, one back to `.qr2`, and one with decisions that depend on a measurement.

![Lesson 12b with the same program in both languages](docs/img/48-two-languages.png)

If the file uses something that oxid-qr2 does not read, the error under the editor says how to write it in a way that it does, with an example that you can copy. A `break;` inside a loop, for instance, gives:

> `break` is outside the supported OpenQASM subset. Put the reason to stop in the condition: `bool more = true; while (more) { … if (c == 1) { more = false; } }`

With an OpenQASM program open, **Menu ▾ → Convert to .qr2** writes it in the language of the lessons. The result opens in its own tab; choose **open as program** there to run and change it. A program that you exported comes back as it was, with its breakpoints, forms and parameters.

## 12. Learn view, Lab view, themes and the command palette

The **Learn / Lab** switch at the right of the bottom bar changes how much is on screen. The IDE remembers your choice.

- **Learn** shows the editor, the qubits, the circuit and the message of the program. It is the view used in the steps above.
- **Lab** adds the **Output** panel at the bottom, with two tabs.

![The Lab view with the spectrum tab open](docs/img/14-lab.png)

The tabs of the Output panel:

- **Log** keeps every breakpoint message, result and error of the session. **clear** empties it.
- **Spectrum** has two modes. **Amplitudes** draws the probability of each basis state, with the colour of the bar giving its phase; **CSV** saves them as a table (the 64 most likely). **Measurements** draws a histogram of the results of the runs so far.

One run of a quantum program gives one answer; the probabilities only show after many. Press `×1000` in the top bar: the program runs a thousand times without drawing each one, and the histogram opens. Each press adds to the count, and **■** ends it. Next to the histogram you can choose how many runs each press makes, look at one classical register or at all of them together, and save the table with **CSV**. Point at a bar to read its count and its statistical error (± one standard deviation). The count starts again when the program or the engine changes.

![A thousand runs of the Fourier transform lesson: only multiples of 32 come out](docs/img/35-many-runs.png)

The IDE comes in a light and a dark theme. It follows your system's setting until you press `◐` in the bottom bar, which goes from following the system to light, to dark and back. Your choice is remembered, and the circuit, the qubits, the spectrum and the forms of the lessons change with it. A circuit saved as SVG is always black on white.

![The Lab view in the light theme](docs/img/36-light-theme.png)

Anything that is not on screen is one shortcut away. Press **Ctrl+K** (**⌘K** on a Mac) to open the command palette, type a few letters and press Enter:

![The command palette filtered by the word "show"](docs/img/13-palette.png)

The palette lists every action of the IDE (run, step, export, resources, noise, reset layout, the view modes, the themes, the backends) and every lesson and project, so you can also use it to jump to a lesson by typing part of its name.

The palette is also the keyboard way to do what the mouse does on the drawings: type `measure by hand` to collapse a qubit without clicking on it. The whole IDE works from the keyboard (**Tab** moves between controls, **Esc** closes a dialog and returns to where you were), and people using a screen reader get a text description of the qubits and of the circuit that follows the program.

## 13. Backends and engine settings

The selector in the bottom bar changes the simulator without touching the program:

| Backend | Use it for |
|---|---|
| Auto | Letting the lab choose one of the others by looking at the program |
| CPU SoA | The default: exact, up to about 30 qubits |
| Metal | State vector on the GPU (macOS). Worth trying from about 26 qubits; slower than CPU SoA below |
| Block-FP16 | The same state in half the memory, about as fast, with a small loss of precision |
| Hybrid Oracle | Shor's algorithm without helper qubits |
| MPS | Many qubits with little entanglement (lesson 6 uses 60) |
| CAMPS | The same, for circuits made mostly of Clifford gates (the ones that entangle without cost) and a few others |
| Clifford | Hundreds of qubits, if the circuit uses only Clifford gates (lesson 6b uses 200) |

With **Auto**, a line under the editor says which simulator was chosen and why, for example `Auto → Clifford Tableau: every gate is Clifford`. It never trades precision for speed: an approximate simulator appears only if no exact one fits in memory, with a warning. The choice is made again each time the program changes.

The rules behind Auto work without a network. You can also let **Jev**, a decision model made by TypeSafe, choose among the simulators that would do:

1. Press **AI**, then the gear, and choose **Jev**.
2. Paste a key from `console.typesafe.ai`. The list of models fills itself.
3. Press **Save**, and choose **Auto** in the backend selector.

The line under the editor then ends with `chosen by Jev (94 %)`. If Jev is less than 75 % sure, or does not answer, the rules decide and the line says that too. Jev receives a few numbers about the program (qubits, gates, how much they can entangle), never its text, and small programs ask nothing. It works next to the assistant's model and does not replace it.

The gear `⚙` opens the **Engine** drawer, with the settings an expert would want to touch. `Esc` or `✕` closes it.

![The engine drawer](docs/img/15-engine.png)

- **Gate Fusion** merges neighbouring gates into bigger blocks. It makes long programs faster. The line below it tells how many gates were merged.
- **Cache tile** is the size of the pieces in which the state is processed, for each thread. Many gates are applied to a piece while it is in the processor cache. `Auto` (512 KB) was the fastest on the machine we measured; try the others on yours.
- **Max RAM Guard** is a memory limit. A program that would need more is refused instead of freezing the machine. It applies to each open tab on its own: close the ones you do not use before a large simulation.
- **Noise model** is described in [step 9](#9-turn-on-noise).
- **Playback** has the **animated run** option, which slows `▶` down so that you can watch the qubits move.
- **Physical telemetry** shows memory in use, speed, numerical drift and fidelity.

Every change recompiles the program immediately. The backend, *Absorb Cliffords* and the noise are saved with each project; a new project starts with the exact simulator and no noise.

## 14. Arrange the panels

Move the mouse over the title bar of a panel and three small buttons appear at its right:

- `⇄` moves the panel to another zone of the window.
- `⤢` maximizes it. Double-clicking the title bar does the same, and `Esc` goes back.
- `✕` closes it, and the others take its room. Its name stays in the bar at the bottom: click it to bring the panel back. **Panels**, next to it, lists them all.

You can also drag a panel by its title bar, and drag the borders between panels to resize them. **Reset layout**, in the menu, restores the original arrangement.

In a narrow window (a tablet, a phone, or half of your screen) the panels stack in a single column: the qubits first, then the circuit, then the editor. The run controls stay at the top while you scroll, and the dialogs use the whole screen.

<img src="docs/img/29-phone.png" alt="The Bell lesson on a phone-sized window: run controls, then the two qubits" width="300">

## 15. Help inside the IDE

The `?` button at the right of the top bar (or `F1`) opens the built-in help. It has four tabs:

- **Getting started**: the first steps, and how to read a qubit and the circuit.
- **The language**: every construct of `.qr2` with a one-line explanation and an example.
- **Controls**: the transport buttons, the keyboard shortcuts and the menu.
- **About**: the version you are running and the details of your machine.

![The language reference inside the IDE](docs/img/16-help.png)

## 16. A tour of the algorithm lessons

Lessons 15 to 19 each pair a short circuit with a form that runs it thousands of times and draws the result. The steps below tell you what to press.

**Lesson 15, phase estimation.** Press `⏩` four times and watch the counting qubits: after the controlled rotations they all show different colours, and after the inverse QFT each one points straight up or down. In the form, move the `φ` slider and press **Measure 4000 times**. The bars are the measured estimates. When `φ` fits exactly in the number of bits there is one bar; when it does not, the result spreads over the neighbours.

![Phase estimation: a single peak at the true phase](docs/img/17-phase-estimation.png)

**Lesson 16, BB84.** One run is one photon. Press **Send** to send 20,000 photons, then tick **Eve eavesdrops** and send again. Without an eavesdropper the error rate of the key is 0 %. With one it is 25 %, which is how Alice and Bob find out.

![BB84 with an eavesdropper](docs/img/18-bb84.png)

**Lesson 17, a chain of spins.** Each `⏩` advances the simulated time by one step, and the needles are the atomic magnets. **Simulate** plots the average magnetization against time twice: with coarse steps and with fine steps. Where the two curves separate, the coarse steps are no longer accurate enough.

![Magnetization of a spin chain over time](docs/img/19-trotter.png)

**Lesson 18, QAOA.** The circuit has two knobs, `gamma` and `beta`. **Explore** tries 192 pairs of values and paints how many edges each pair cuts on average. Click anywhere on the map to pick a pair; the graph on the right shows the most frequent answer, with the cut edges dashed.

![QAOA: the map of the two knobs and the best cut found](docs/img/20-qaoa.png)

**Lesson 19, VQE.** **Sweep θ** measures the energy of the hydrogen molecule for 25 values of the knob `θ` and draws them over the exact curve. **Optimise** starts from a bad value and walks down the curve. Lower **Measurements per basis** to 200 and sweep again to see how much the statistical noise matters.

![VQE: the energy curve of H₂ and the path of the optimizer](docs/img/21-vqe.png)

**Lesson 11, a key made on a website.** The vault can make its own keys, but a demo is more convincing when someone else makes the key. They choose two primes on another website, keep p, q and d to themselves, and give you only N, e and the ciphertext. Keep N at about 22 bits or less, so that it breaks in a second or two: two primes near 1,000 to 2,000 give that.

1. On [CrypTool-Online](https://www.cryptool.org/en/cto/rsa-step-by-step/), *RSA (explained step by step)*: enter two primes p and q, an exponent e, and a number m below N. It shows N, e and the ciphertext c in decimal. Its *RSA didactic* page encrypts text instead: each letter becomes its position in an alphabet (A = 0 … z = 51), in blocks of one or two letters, and the ciphertext comes out as numbers separated by commas.
2. On [dCode](https://www.dcode.fr/rsa-cipher), *RSA Cipher*: a word is written as one number, its bytes one after another (the letters `Hi` are 0x4869 = 18537). The person can compute the ciphertext there, or check your answer afterwards: dCode decrypts C with N, E and the P and Q you found.
3. In lesson 11, choose **Import a public key**, type N, e and the ciphertext (in decimal, or in hexadecimal starting with `0x`; several blocks separated by commas, spaces or lines), and press **Use this key**. If the website shows the three together, open **Paste the three at once**: it reads `n = … e = … c = …` in any order, and CrypTool's `(n, e) = (…, …)`.
4. The form checks the key before trying it. It refuses, with the reason: an even N, a prime N, a power of a prime (its root gives the factor: Shor is not needed), e not between 1 and N, and a block not smaller than N. A key larger than this computer can simulate is accepted, measured and estimated, as for a large key made here.
5. Press **Break the vault with Shor**. The phase bits drop one by one, as for a key made here. Then the form shows p and q, φ(N) = (p − 1)(q − 1), the private exponent d = e⁻¹ mod φ(N) (the same d that CrypTool and dCode show), the message as a number, and as text when it decodes. **How the website turned text into numbers** guesses the convention; choose one to read it another way.

The person who made the key confirms on their own screen that the message is theirs. For example, CrypTool with p = 1361, q = 2003, e = 65537 and m = 1234567 gives N = 2726083 and c = 1050319, and the vault answers m = 1234567 and d = 2717153. With the same key, c = 2411070 is `Hi` in dCode's convention.

![Lesson 11: a key from a website, pasted in and broken](docs/img/52-vault-import.png)

## 17. A tour of the post-quantum lessons

Lessons 20 to 23 are about the cryptography that replaces RSA. Most of the work happens in the form; the circuit shows the quantum side of each story. The numbers are deliberately tiny so that they fit on the screen: these forms explain the schemes and protect nothing.

**Lesson 20, lattices and LWE.** In part 1, click anywhere in the picture: the green circle is the lattice point found with the good basis, and the red one with the bad basis. In part 2, press **Attack with Gauss** with the noise at 2 and then at 0: without noise, the secret falls at once. In part 3, **Encrypt 0** and **Encrypt 1** show where the decrypted value lands on the number line. For the circuit, switch to **Lab**, open the **Spectrum** tab, and compare `noise = 0` (four clean peaks) with `noise = 1` (no structure).

![Lattices: the closest point with a good and a bad basis, and an LWE instance](docs/img/22-lattices-lwe.png)

**Lesson 21, ML-KEM in miniature.** Press the three buttons in order. Bob creates his keys, Alice tosses eight quantum coins and encapsulates the result, and Bob recovers it. The bars at the end show the leftover noise in each coefficient against the threshold where decryption would fail.

![ML-KEM in miniature: keys, ciphertext and the recovered secret](docs/img/23-ml-kem.png)

**Lesson 22, hash-based signatures.** Press **Sign**, change the message, and press **Sign** again with the same key: the grid shows how many secrets are now exposed, which is why a Lamport key signs only once. Below, click a leaf of the Merkle tree to see the three hashes that prove it belongs to the root.

![A Lamport signature used twice, and a Merkle authentication path](docs/img/24-hash-signatures.png)

**Lesson 23, Grover against AES.** **Measure** runs Grover's search with 0, 1, 2, … iterations and plots the probability of finding the key. It peaks near `(π/4)·√N` and then falls again. The table extrapolates to real key sizes, and the three sliders at the bottom answer the practical question of when a migration has to start.

![Grover: success probability against iterations, and the cost for real key sizes](docs/img/25-grover-aes.png)

## 18. Practise with the exercises

The lessons explain; the exercises ask. **Exercises…**, in the menu, opens them: 34, in seven groups: one qubit, several qubits, measurement, protocols, algorithms, error correction and two languages.

![The exercise “An even superposition” after a wrong answer: the state expected and the state obtained](docs/img/31-exercise.png)

1. Read the task above the qubits and write your answer in the editor. You can run it and step through it like any other program.
2. Press **Check**. If it is not right yet, the verdict says what is wrong: which input fails, and the state you should have next to the one you have. A forbidden gate or a compile error marks its line.
3. Stuck? **Hint** gives one hint at a time, from vague to concrete. **Show a solution** shows one below the task and leaves your code alone.
4. When it is correct, you get a short explanation of what you just did and a button to go to the next one. Its card is ticked off.

There is usually more than one right answer, and the grader accepts them all. It does not compare your code with the solution. It runs both, and compares what they do on every basis state and on entangled inputs, or what they measure in every case. A global phase makes no difference, because nothing can observe it.

Your answers are saved as you type. **Start over** goes back to the starting code of one exercise, and **Menu ▾ → Reset all exercises…** forgets them all.

### In a course

The same grader works from the command line, without the IDE:

```bash
oxid-qr2d exercises                          # the list
oxid-qr2d exercises 201_bell > bell.qr2      # the starting code, with the task as a comment
oxid-qr2d check 201_bell bell.qr2            # the verdict
```

`check` ends with exit code 0 only if the answer is correct, so a script or a CI job can grade a whole class. To add an exercise of your own, see [`crates/oxid-qr2d/exercises/README.md`](crates/oxid-qr2d/exercises/README.md).

## 19. Work with the assistant

The assistant is an AI expert that sits next to your program. It is optional, and you bring the model: a free one on your own computer, or one from a cloud provider.

### Connect a model, once

1. Click `AI` at the right of the top bar (or press Ctrl+I), then **Connect a model**.
2. Choose the provider:
   - **Ollama**, for a model on this computer (install it from `ollama.com` and download one, for example `ollama pull gpt-oss:20b`) or for Ollama Cloud, which needs a key.
   - **OpenAI-compatible**, for OpenAI and the many services and local servers that speak its API. The buttons under **Base URL** fill in the usual ones.
   - **Anthropic**, for Claude models.
   - **Jev** is there too, but it does not chat: it chooses the simulator (see [Backends](#13-backends-and-engine-settings)).
3. Paste the key, if the provider needs one. The list of models fills itself with what the provider offers. Type to search it, or write a name that is not in it.
4. Press **Save**.

![The settings: provider, address, key, and the models the provider offers](docs/img/32-assistant-settings.png)

The key is stored in a file on your computer that only your user can read. From then on the dialog shows only its last four characters. To use another model later, click its name under the message box; the `⚙` at the top of the chat comes back to this dialog.

### Ask

Open lesson 2 and ask something, or click one of the suggestions. The assistant already sees your program: the chips above the message box are what goes with it. Take one out with its `✕`, or type `@` to attach something else: the compile error, the selected text, the state of the qubits, the circuit, the results, the form, the log or the settings.

![Typing @ shows everything that can be attached](docs/img/33-assistant-context.png)

### Let it change the program

Ask for a change in your own words. It edits the program, compiles it, corrects itself if something broke, and runs it when the result matters. Each file it touches appears as a card with the lines that changed: **Keep** accepts them and **Undo** puts the file back.

![A change made by the assistant, with Undo and Keep, and the control it is pointing at](docs/img/34-assistant-change.png)

Things to try:

- Break a line on purpose (`cnto`) and press **Fix with AI**, next to the error.
- “Make a form with a slider for the angle and a bar chart of 1000 runs.” It writes the HTML, declares the form in the program and checks that it works. In a lesson, use **Menu ▾ → Save a copy…** to keep it.
- “Where do I turn on noise?” It highlights the control.
- In an exercise, **Ask the assistant** gives a hint based on what you have written so far. It keeps the answer to itself unless you ask for it.
- “Walk me through it, step by step.” It moves the debugger while it explains.

**Stop** ends an answer at once. **＋ New** starts from nothing, which also makes answers faster after a long conversation. The chat stays while the tab is open and is not stored anywhere else.

Good to know:

- What you attach goes to the provider you chose. With Ollama on your computer, nothing leaves it.
- Small models may answer well but edit badly, or not be able to edit at all; the chat says so. Code in an answer always has a **Copy** button, and **Use this** when it is a whole program or form.
- It can be wrong. It works in a lab where you can check: run the program and look at the qubits.
- It can only act on what is open in the lab. It cannot read other files, and it cannot send jobs to IBM or IonQ.

## 20. Run on a real quantum computer

Everything so far ran on a simulator. The `Devices` button at the right of the top bar opens a dialog with one tab per provider. **IBM Quantum** sends the open program to an actual quantum computer or, without an account, to a practice copy of one. **IonQ**, at the end of this section, sends it to IonQ's simulators. The dialog opens on the tab you used last.

**Connect, once.**

1. Create a free account at `quantum.cloud.ibm.com`.
2. On its dashboard, create an **API key** and copy it. IBM shows it only once.
3. Open **Instances**, choose your instance and copy its **CRN**.
4. In the IDE, click `Devices`, choose **IBM Quantum**, paste both values and press **Connect**.

![The connection form](docs/img/26-ibm-connect.png)

The key is checked with IBM and then stored in a file on your computer that only your user can read. It is not kept in the browser and it is not shown again; from then on the dialog shows only its last four characters. The dot on the `Devices` button turns green while a key is stored. **Disconnect** deletes the file.

**No account? Practice first.** Under the form, **Practice without an account** opens the same dialog with practice copies of real devices: `fake_kingston` and `fake_fez` keep the connections of `ibm_kingston` and `ibm_fez` and one day's calibration (the date is on each card). A program is translated for the copy exactly as for the real device, and **Simulate on fake_kingston** runs it on your computer with that device's noise. Copies are never sent anywhere and use no compute time. Once an account is connected they stay in the list, after the real devices. To refresh a copy with today's calibration, run `oxid-qr2d ibm-snapshot ibm_kingston` with an account connected; it prints the file that goes in `crates/oxid-qr2d/src/practice/`.

![Practice mode: copies of real devices, simulated here](docs/img/37-ibm-practice.png)

**Send a program.** Open lesson 2 (a Bell pair) and click `Devices`.

![Choosing a device and reviewing what will be sent](docs/img/27-ibm-run.png)

- **Device** lists the machines of your instance with their size, how many jobs are waiting, and their typical error rates. The one with the shortest queue is selected.
- **Program** shows what will be sent. A real device only has a few native gates and can only join neighbouring qubits, so the program is translated first. The line under the title is the cost of that translation: which physical qubits are used (anywhere on the chip, wherever the program costs least), how many two-qubit gates, in how many layers, and how many swaps had to be added. The qubits are picked from the device's latest calibration, the ones with the lowest error; the next line compares them with the chip's median. Two-qubit gates are the main source of errors, so fewer is better. **Native circuit sent to the device** shows the exact text.
- **Too many gates** is said before translating. Open lesson 11, whose circuit has about 900,000 two-qubit gates, and click `Devices`: the dialog counts them at once and answers that the result would be noise, because fewer than 1 run in 100 would end without an error. The useful limit it gives depends on the errors of the device. **Translate anyway** goes on: a line shows the stage (choosing qubits, *variant 2 of 6*…) and the time, and **Cancel** stops it. Smaller programs, like lesson 7, are translated straight away and carry the warning. With a key of 16 bits or more the circuit would not fit in the memory of your computer, and the dialog explains it instead of trying. A form that asks for such a program gets the same words as an error.

![Lesson 11: estimated before translating, with the useful limit of the device](docs/img/45-noise-warning.png)

- **Fractional gates** appears when the device can run `rzz(θ)` and `rx(θ)` directly, and is ticked by default. A controlled rotation then takes one `rzz` instead of two `cz` (the summary says how many of the two-qubit gates are `rzz`), and a one-qubit rotation one pulse instead of two. Try it with `ctrl(q[0]) ry(0.7) q[1];`: two `cz` become one `rzz`. Circuits that decide while they run, and expectation values with zero-noise extrapolation, keep `cz`; they are used only where they save two-qubit gates, because gates are not twirled in a circuit with any fractional gate.
- **Shots** is how many times the device runs the circuit.
- **Time limit** is the most device time the job may use, in seconds. If the device works on it for longer, IBM cancels it, so a mistake cannot use up your month. A small program like a Bell pair uses a few seconds; the dialog remembers the last limit you chose.
- **Error mitigation** asks the device to reduce its own errors, at no extra device time worth mentioning. **Twirling** runs many randomized versions of the circuit that are equivalent to it, so that systematic errors average out into random ones; readouts in the middle of a circuit are left as they are. **Dynamical decoupling** fills the time a qubit waits with pairs of pulses that cancel each other, so that it loses less of its state while idle. Both are on by default, and each job's results say which ones it ran with.

Press **Run on …**. The dialog switches to **Jobs**. A job waits in the queue of the device, runs, and completes; the dialog checks every few seconds, and you can close it and come back later.

![Results from the device next to the ideal simulation](docs/img/28-ibm-results.png)

For every result there are three bars and three numbers:

- what the **real device** returned;
- what **this computer** gets running the same native circuit **with the device's noise** (the calibration IBM publishes for the exact qubits used);
- what this computer gets with **no noise at all**.

A perfect Bell pair gives only `00` and `11`. The device also returned some `01` and `10`: that is its noise, and the local noisy run predicts the same kind of leak. The percentage at the top says how close the device is to the ideal result; the sentence next to it says what the local model predicted and how well device and model agree with each other.

**Simulate here first**, next to the Run button, produces only the two local series without sending anything to IBM. Use it to see what to expect before spending device time. While it runs, the same button says **■ Stop** and ends it. It also stops a job for the device while its local prediction is being computed, and then nothing is sent to IBM. The model uses the calibration of the chosen qubits (gate errors, readout errors, and how fast each qubit loses its energy and its phase, in the gates and while it waits). Qiskit Aer gives practically the same histograms with that calibration. The model ignores crosstalk between neighbours, so the real device usually does a little worse than predicted.

Circuits of more than 24 qubits are simulated too, with matrix product states, for 30 seconds at most. The result says when there was not time for all the runs, or when the simulation is approximate. Try it with lesson 6 (60 qubits) on `fake_kingston`.

Things to try: send lesson 3 (teleportation) or lesson 4 (Grover) and watch the agreement drop as the circuit gets deeper. Then compare with lesson 14, where you set the noise yourself.

If something goes wrong (no device time left, the device is reserved, the key was revoked), the dialog says what happened and what to do next. If the list of devices cannot be loaded, **Try again** asks IBM once more.

Each run uses the compute time of your IBM instance (ten minutes per month on the free plan). Under the Run button the dialog shows how much is left this period, and every finished job shows the device time it used next to its limit. Programs that decide at run time can be sent too: lesson 3's corrections (`if (mx[0] == 1) x bob[0];`) reach the device as `if` blocks, and the line under the program says how many decisions the circuit takes. For these circuits IBM uses neither twirling nor dynamical decoupling, and the job says so.

The device cannot run loops, `int` variables or one `if` inside another, so the translation writes them out first, and a box under the program says what it rewrote and what it costs. Open lesson 13: its `while` tries until the witness says yes, at most eight times, and counts the attempts in an `int`. On the device it becomes eight rounds of flat `if` blocks on the witness's earlier answers. Every measurement writes its own bit, and the results are read back into the program's own registers, so the job shows the same `ok` and `final` as a run here. A program that measures nothing is measured at the end, into a new register `meas`.

A `while` with no limit of its own, such as `while (ok[0] == 0)`, could repeat forever, and a device needs to know the whole circuit beforehand. It is written out 8 times, and the box has a field to choose another number, from 1 to 16. A run that needs more rounds leaves the loop there with the bits it has: with a coin that comes up right half of the times, 8 rounds are enough in 255 runs out of 256. More rounds make a longer circuit, and so more noise.

**Expectation values.** Many research programs (VQE, chemistry, simulations of physics) do not want the counts but the average of an observable, such as the energy of a molecule. Next to the program's name, switch from **Measured counts** to **Expectation values** and write the observables, one per line: a Pauli label with one letter per qubit and qubit 0 on the right (`ZZ`, as in Qiskit), or the qubits by number (`0.5 X0 X1 - Z1`). The program's final measurements are left out, and the device measures the observables instead (IBM's Estimator). Two more corrections appear under **Error mitigation**:

- **Readout correction (TREX)** learns how much the readout errors shrink each value and divides it out. It is cheap and usually worth it; it is on by default.
- **Zero-noise extrapolation (ZNE)** runs the circuit again with its noise amplified 3 and 5 times and draws a straight line back to zero noise. It takes about three times the device time and the values come out noisier, but closer to the truth on deeper circuits.

![Expectation values: exact, the local model with and without corrections, and the device](docs/img/38-ibm-expectation-values.png)

For each observable the job shows its exact value, what this computer gets with the device's noise, the same with the corrections you chose, and what the device returned with its standard error. The local corrections use the calibration (the readout errors of the chosen qubits, and each `cz` repeated 3 and 5 times), so on a practice copy you can see what TREX and ZNE would do before spending device time.

**Sweep a parameter.** A program with a `param` (lesson 8 has one, `param theta = 1.0;`) can be run at several values of it in one job. Under the program summary, tick **Sweep**, pick the parameter and write the values: separated by commas (`0, pi/2, pi`), or as `start:stop:count` (`0:pi:9` gives nine evenly spaced values). The line next to it says how it reads them. Every value becomes one circuit of the same job, so the device's queue is waited for only once (up to 25 values).

![A parameter swept in one job: the device, the local model and the ideal along theta](docs/img/39-ibm-sweep.png)

The job shows a curve along the parameter: for counts, the probability of one outcome (pick it in the list; it starts with the most frequent one); for expectation values, one observable. The ideal (or exact) line, the local model with the device's noise and the device's points are drawn together, and the table under the chart gives the numbers, with the agreement of each value's result with the ideal. **Simulate here first** does the same on this computer.

### Programs with a form

When the open program has a form, it appears in the **Run** tab under **Program data**, in the same isolated frame as in its panel, and you fill it in there. Under it, **Sent with** lists the values the job will carry (`theta = 2`). A program without a form but with parameters shows them as boxes to change instead.

![Lesson 8's form inside the dialog: filled in, simulated on a practice copy, and its answer read by the form](docs/img/41-remote-form.png)

Use the form as usual. When it asks for runs, the step says how many and with which values (*The form asks for 50 runs with theta = 2*), and makes the shots at least that many. Press **Run** (or **Simulate here first**, or simulate on a practice copy): the form's runs are served from that one job, and its answer appears in the form as it would after a local run. The dialog stays on **Run**, so the form is in view when the job ends. A form can tell where its results came from (the device, the local model with the device's noise, or the ideal simulation), but forms that do not look keep working as they always have.

A device runs the whole program and returns only the final measurements, so the step says, before sending, what a form cannot do with it:

- **Works on a device**: one job serves all its runs while its data stay the same. Lesson 8 measures fifty times from one job.
- **Several jobs**: it runs the program again with other data (a curve, a grid). Each set of data is one more job: after the first, the step says that the form changed its data and waits for you to send again. It never sends on its own.
- **Cannot work with a device**: it runs the program one statement at a time, or reads the qubits' state while it runs. The program can still be sent, but the form will not get what it needs.
- **Nothing to send from the form**: it never runs the program (its arithmetic is done on this computer).

How the lessons do:

| Lesson | On a device |
|---|---|
| 8 · Hello form | One job: its fifty measurements come from it. |
| 9 · RSA cracker | One job per base it tries; with a small N, usually one. The circuit grows fast with N. |
| 10 · Post-quantum, 20 · Lattices, 22 · Hash signatures | Nothing to send: they compute on this computer. |
| 11 · The vault | One job per base; its dial does not move while the job runs. |
| 14 · Noise and correction | One job. The device's own noise replaces the noise model of the settings. |
| 14b · Surface code | Two jobs, d = 3 and d = 5. |
| 15 · Phase estimation, 16 · BB84, 21 · ML-KEM | One job. |
| 17 · Spin chain | One job per point of its curves. |
| 18 · QAOA | **Measure with these knobs** is one job; **Explore** is one per square of the grid. |
| 19 · VQE | Two jobs per energy (one per measured basis); the sweep and the optimiser need many. |
| 23 · Grover against AES | One job per number of iterations. |

### IonQ: trapped ions

IonQ's computers hold each qubit in an ion, and any two ions can interact directly. The **IonQ** tab sends the open program to IonQ's simulators, which imitate those machines with their noise and are free. This version does not send anything to IonQ's quantum computers yet: it translates the program for them and shows what it would cost.

**Without an account**, press **Practice without an account** and pick `fake_forte` or `fake_aria`: copies with the error rates of the noise models that IonQ documents, simulated on your computer.

**With an account**, create a key under **API Keys** at `cloud.ionq.com`, paste it and press **Connect**. It is stored like IBM's, in a file that only your user can read.

![IonQ's simulators and the translated program](docs/img/40-ionq-run.png)

- **IonQ's simulators** go from `ideal` (no noise) to the noise of each machine. **Quantum computers** come next, with their state and queue.
- **Program** shows the translation: how many two-qubit gates (`zz` for Forte, `ms` for Aria) in how many layers. There are no swaps to add. A program with too many gates is estimated first, as with IBM. Compare it with the IBM tab in a program that joins distant qubits.
- **Simulate here first** runs the same native circuit on your computer with the rates shown on the card. Nothing is sent.

Press **Send to IonQ**. The results have the same three series as IBM's: IonQ, this computer with noise, and the ideal result.

![An IonQ result next to both local simulations](docs/img/41-ionq-results.png)

A program with a `param` also has the **Sweep** row here. It works as in the IBM tab: write the values, for example `0:pi:9`, and they travel in one job, with one curve as the result.

![A sweep on one of IonQ's simulators: one job, nine values](docs/img/51-ionq-sweep.png)

Pick `qpu.forte-1` to see what a real machine would cost. IonQ gives the price for your account, this program and these shots. **Debiasing** runs several versions of the circuit, each on other ions, and averages them; it needs 500 shots or more. The **Run** button stays off in this version.

![The price of a program on one of IonQ's quantum computers](docs/img/50-ionq-price.png)

When both use the same rates, IonQ and your computer should agree except for chance. For `forte-1` they can differ: IonQ changed that model in September 2025 and has not documented the new one. `forte-enterprise-1` has no published rates, so the local series appears only if your key can read the machine's characterization.

IonQ runs no decisions on measured bits, so a program that decides is rewritten before sending, and the box under the program says how. Open lesson 3: the corrections `if (mx[0] == 1) x bob[0];` become a `cx` from `mx[0]` to `bob[0]`, and `mx[0]` is measured at the end (deferred measurement: the result is the same whether the qubit is measured before the gate or after). When a measured qubit is used again, its value is first copied to a new qubit, which is what the extra qubits pay for. The results are read back into the program's registers as usual.

![Teleportation rewritten for IonQ, with what it costs](docs/img/42-ionq-rewritten.png)

A program that measures in the middle and decides nothing gets its measurements moved to the end too, with one more qubit for each measured qubit that is used again: IonQ's noisy simulator failed with all the programs we sent that measure in the middle. When there are not enough qubits for that, the program is sent as it is, which works on `ideal`, and the dialog says so. **Simulate here first** runs it with noise either way.

**Which lessons go to each provider**, translated for the practice copies (measured on 22 December 2026):

| | IBM (`fake_kingston`) | IonQ (`fake_forte`) |
|---|---|---|
| Before these rewrites | 22 of 26 | 13 of 26 |
| Now | 25 of 26 | 23 of 26 |
| Left out | 6b: 200 qubits, and the device has 156 | 6 and 6b: 60 and 200 qubits, for 36. 11, the vault: its phase estimation decides on 28 measured bits, which written out need 58 qubits |
| Rewritten | 10 (measured at the end), 13 and 14 (loops and `int` written out) | 3, 9, 12, 13, 14, 16 (controlled gates), 5 and 14b (a bit measured twice), 10 (measured at the end) |

The lessons left out say so before you open the dialog: the list and a mark at the top read **simulator only** (6b) or **not on IonQ** (6 and 11), and the lesson's message says why. The marks are for the lesson as written: with `let n = 20;` lesson 6 fits everywhere.

![Lesson 6b, marked as simulator only](docs/img/43-simulator-only.png)

On IBM the limit is a little under the 156 qubits of the chip, because a few do not work on any given day: 151 are left on `fake_kingston`. The dialog says so when a program does not fit.

[docs/DEVICES.md](docs/DEVICES.md) says the same lesson by lesson, and exercise by exercise, and the tests keep it up to date. `cargo test --release -p oxid-qr2d --test lessons_on_devices -- --nocapture` prints this table and checks that every rewritten lesson, simulated without noise, gives the same distribution as the lesson itself.

**Jobs made elsewhere.** In the **Jobs** tab, **Jobs at IBM…** asks IBM for the jobs of this instance, newest first, twenty at a time. Jobs sent from here say *in the list*; the others, made with Qiskit, a script or another computer, have **Bring in**. It reads the job's circuits and results and adds it to the list, without using device time; a job still in the queue is followed like the ones sent from here. A job with several circuits is shown like a sweep, one point per circuit.

![Jobs at IBM, and a job made with Qiskit brought into the list](docs/img/40-ibm-jobs-elsewhere.png)

When the circuits are OpenQASM (what IBM's REST interface and oxid-qr2 send), they are simulated here, so the ideal result, or the exact expectation values, appears next to the device's. Qiskit sends circuits as QPY, a binary format this version does not read: those jobs show the device's results only. Only Sampler and Estimator jobs can be read.

### Which device?

The **Compare** tab translates the program for all of them and shows the result in one table. Nothing is sent.

![The same program on every device, with a recommendation](docs/img/49-compare-devices.png)

The first thing to look at is **Runs without an error**: it counts the two-qubit gates and the readouts with the error rates of each device. A run with an error can still give the right answer, so it serves to order the devices, not to predict the result. The recommendation is the quantum computer with the best figure, or the best of the rest when no quantum computer gives more than noise. Between two that are almost equal, the shorter queue wins. **Use** opens that device, ready to run.

## 21. Quick reference

| Control | What it does |
|---|---|
| `▶` | Run to the end |
| `⏩` | Run to the next breakpoint |
| `⏭` | Step: execute one statement |
| `⏮` | Step back: undo the last statement |
| `⏪` | Go back to the previous breakpoint |
| `■` | Stop whatever is running and go back to the start |
| `⏸` | Pause a run |
| `×1000` | Run many times and count the measurements |
| Click on a qubit | Measure it by hand |
| `Ctrl+Enter` in the editor | Compile now (it also compiles by itself) |
| `Shift+Enter` | Run to the end |
| `F8` / `Shift+F8` | Next / previous breakpoint |
| `F10` / `Shift+F10` | Step / step back |
| `Ctrl+/` / `⌘/` in the editor | Comment or uncomment the selected lines |
| `Ctrl+K` / `⌘K` | Command palette |
| `?` or `F1` | Help, language reference and About |
| `AI`, or `Ctrl+I` / `⌘I` | Open or close the assistant |
| `@` in the message box | Attach the error, the qubits, the circuit, the results… |
| `Devices` | Run the open program on an IBM quantum computer or an IonQ simulator |
| **Learn / Lab** | Essentials only / everything |
| `◐` | Theme: follow the system, light or dark |
| `⚙` | Engine settings: fusion, memory, noise, telemetry |
| **Panels**, at the bottom | Open or close each panel |
| **Menu ▾ → New project… / Save a copy…** | Create a project / copy what is open into one |
| **Menu ▾ → Archive / Delete** | Hide a project / remove it permanently |
| **Menu ▾ → Open file…** | Load a `.qr2` or OpenQASM file (or drop it on the page) |
| **Menu ▾ → Download this file** | Save the visible tab on your disk |
| **Menu ▾ → Export to OpenQASM** | Translate to OpenQASM 3, with the loops, names and comments of the program |
| **Menu ▾ → Convert to .qr2** | With an OpenQASM program open, write it in `.qr2` |
| **Menu ▾ → Export for hardware** | The same circuit gate by gate, for Qiskit's importer and for devices |
| **Menu ▾ → Estimate resources** | Estimate the fault-tolerant machine the program would need |
| `+ form` / `remove form` (editor tabs) | Add / remove an HTML form |

A link of the form `http://localhost:9000/#03_quantum_teleportation` opens the IDE directly on a lesson. The identifier is the file name of the lesson without its extension. For an exercise it is `#e:201_bell`.

For the language itself, see the one-page reference in the [README](README.md#language-reference-in-one-page).
