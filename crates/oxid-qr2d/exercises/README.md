# Exercises

Every `.qr2` in this folder is one exercise. The build embeds them all, so adding one means adding a file here; no code changes.

```
//! topic: Several qubits
//! title: A Bell pair
//! task: Entangle two qubits: prepare (|00> + |11>)/√2.
//! hint: Put one qubit in superposition and let the other one follow it.
//! hint: `h` on one qubit, then `cnot` from that one to the other.
//! check: state
//! why: Shown once it is solved.
qreg q[2];

// Your code here.

//! solution
qreg q[2];
h q[0];
cnot q[0], q[1];
```

| Header | Meaning |
|---|---|
| `check: state` | From `\|0…0>`, the answer must leave the same state as the solution |
| `check: unitary` | The answer must do the same as the solution to every basis state and to entangled inputs |
| `check: outputs` | Every `case` must hold, with 16 different measurement seeds |
| `forbid: swap, cswap` | Words the answer cannot use |
| `given: secret` | Parameters the answer cannot use more often than the starting code does. The starting code must stay as it is, too |
| `language: OpenQASM` | The answer must be written in OpenQASM 3 (or in `.qr2`, with `language: .qr2`). The file is called `.qr2` either way |
| `keep: yes` | The starting code must stay as it is; new code goes at the lines that say `Your code here` |
| `case: label \| …` | One situation for `outputs`, with the parts below separated by ` \| ` |

| Part of a case | Meaning |
|---|---|
| `param n=1 m=0` | Values injected in the program's `param`s |
| `start h q[0]; …` | Gates applied before the program starts |
| `expect c=2` | Value of a classical register at the end |
| `moved a[0] -> b[0]` | The state that started in the first place must end in the second one |
| `zero q[0]` | These qubits must end in `\|0>` |

The registers of the solution must be declared first and in the same order in the starting code. `cargo test -p oxid-qr2d` checks that every solution passes and that every starting code does not.

## Credit

The format (small tasks with an automatic check, from one gate up to whole algorithms) and part of the choice of topics follow Microsoft's [Quantum Katas](https://github.com/microsoft/QuantumKatas) and its successor in the [Microsoft Quantum Development Kit](https://github.com/microsoft/qdk), Copyright (c) Microsoft Corporation, published under the MIT license. The texts, the solutions and the grader here were written for this project, and no code was copied.
