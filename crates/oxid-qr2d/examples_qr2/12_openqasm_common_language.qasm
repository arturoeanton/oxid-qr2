//! title: 12 · OpenQASM: the common language
//! summary: Open a circuit written in OpenQASM, the format shared by Qiskit and real hardware.
//! backend: exact
//! card: This program is NOT written in .qr2 but in OpenQASM 3, the format understood by Qiskit, Cirq, Braket and almost the whole ecosystem. The IDE runs it just the same: same engine, same breakpoints, same viewers. It works the other way round too: open any lesson and use "Export to OpenQASM" to take it to another tool or to real hardware.
//! next: You have read OpenQASM on its own. The next lesson puts one program in both languages, side by side, and goes phrase by phrase.
// ════════════════════════════════════════════════════
//  LESSON 12 — Teleportation, written in OpenQASM 3
// ════════════════════════════════════════════════════
//
// The compiler detects the language from the first statement (`OPENQASM …;`)
// and translates the program into the same tree as a .qr2. There is no
// second engine: what follows is fused, optimised and executed just like
// the other lessons.
//
// Equivalences with .qr2:
//
//     qubit[3] q;  bit[2] m;        ↔  qreg q[3];  creg m[2];
//     input float theta;            ↔  param theta = …;
//     ctrl @ x a, b;  inv @ g q;    ↔  ctrl(a) x b;  inv g q;
//     m[0] = measure q[0];          ↔  measure q[0] -> m[0];
//     // @qr2 breakpoint "…"        ↔  breakpoint "…";
//
// The `// @qr2 …` lines are extensions of this IDE written as comments:
// any other tool skips them, so this very file, untouched, opens in Qiskit
// (tested with qiskit.qasm3).
OPENQASM 3.0;
include "stdgates.inc";

// An `input` is a parameter that is fixed at compile time: a form (or
// `--param theta=…` on the command line) can change it. The directive gives
// it a default value so the program can be run as it is.
// @qr2 default theta 1.0471975511965976
input float theta;

// A gate of our own: it prepares a Bell pair. It is expanded where it is used.
gate bell a, b {
  h a;
  cx a, b;
}

qubit[3] q;      // q[0]: message · q[1]: Alice's half · q[2]: Bob's half
bit[2] m;        // what Alice measures
bit[1] ok;       // final check

// The message: an arbitrary state, defined by the angle theta.
ry(theta) q[0];
// @qr2 breakpoint "MESSAGE — q[0] holds the state to teleport: a needle tilted by theta radians.\nBob (q[2]) is still in |0>."

// Alice and Bob share an entangled pair.
bell q[1], q[2];
// @qr2 breakpoint "CHANNEL — q[1] and q[2] form a Bell pair: purity 0.5 for each, entanglement halo."

// Alice's Bell measurement: the `inv @` modifier undoes the `bell` gate,
// that is, it changes from the Bell basis to the computational basis.
inv @ bell q[0], q[1];
m[0] = measure q[0];
m[1] = measure q[1];
// @qr2 breakpoint "MEASUREMENT — Alice measured her two qubits. They are 2 random classical bits: on their own they say nothing about the message."

// Feed-forward: Bob corrects according to the bits Alice sends him.
if (m[1] == true) x q[2];
if (m[0] == true) z q[2];
// @qr2 breakpoint "CORRECTION — q[2] now has exactly the original state, whatever Alice measured."

// Check: if we undo the rotation, q[2] has to return to |0>.
ry(-theta) q[2];
ok[0] = measure q[2];
// @qr2 breakpoint "CHECK — ok = 0 always. Run it several times: m changes at random, ok never does."
