//! titulo: 12 · OpenQASM: el idioma común
//! backend: exact
//! tarjeta: Este programa NO está escrito en .qr2 sino en OpenQASM 3, el formato que entienden Qiskit, Cirq, Braket y casi todo el ecosistema. El IDE lo corre igual: mismo motor, mismos breakpoints, mismos visores. Al revés también funciona: abrí cualquier lección y usá «Exportar QASM» para llevarla a otra herramienta o a hardware real.
//! sigue: Hasta ahora los circuitos eran una lista fija de compuertas. Los que siguen deciden qué hacer según lo que miden.
// ═══════════════════════════════════════════════════════════════════════
//  LECCIÓN 12 — Teleportación, escrita en OpenQASM 3
// ═══════════════════════════════════════════════════════════════════════
//
// El compilador detecta el idioma por la primera sentencia (`OPENQASM …;`)
// y traduce el programa al mismo árbol que un .qr2. No hay un segundo motor:
// lo que sigue se fusiona, se optimiza y se ejecuta igual que las demás
// lecciones.
//
// Equivalencias con .qr2:
//
//     qubit[3] q;  bit[2] m;        ↔  qreg q[3];  creg m[2];
//     input float theta;            ↔  param theta = …;
//     ctrl @ x a, b;  inv @ g q;    ↔  ctrl(a) x b;  inv g q;
//     m[0] = measure q[0];          ↔  measure q[0] -> m[0];
//     // @qr2 breakpoint "…"        ↔  breakpoint "…";
//
// Las líneas `// @qr2 …` son extensiones de este IDE escritas como
// comentarios: cualquier otra herramienta las saltea, de modo que este mismo
// archivo, sin tocarle nada, se abre en Qiskit (probado con qiskit.qasm3).
OPENQASM 3.0;
include "stdgates.inc";

// Un `input` es un parámetro que se fija al compilar: un formulario (o
// `--param theta=…` por línea de comandos) lo puede cambiar. La directiva le
// da un valor por defecto para poder correrlo tal cual.
// @qr2 default theta 1.0471975511965976
input float theta;

// Compuerta propia: prepara un par de Bell. Se expande donde se la usa.
gate bell a, b {
  h a;
  cx a, b;
}

qubit[3] q;      // q[0]: mensaje · q[1]: mitad de Alice · q[2]: mitad de Bob
bit[2] m;        // lo que mide Alice
bit[1] ok;       // verificación final

// El mensaje: un estado cualquiera, definido por el ángulo theta.
ry(theta) q[0];
// @qr2 breakpoint "MENSAJE — q[0] guarda el estado a teleportar: una aguja inclinada theta radianes.\nBob (q[2]) todavía está en |0>."

// Alice y Bob comparten un par entrelazado.
bell q[1], q[2];
// @qr2 breakpoint "CANAL — q[1] y q[2] forman un par de Bell: pureza 0 en cada uno, halo de entrelazamiento."

// Medición de Bell de Alice: el modificador `inv @` deshace la compuerta
// `bell`, es decir, cambia de la base de Bell a la base computacional.
inv @ bell q[0], q[1];
m[0] = measure q[0];
m[1] = measure q[1];
// @qr2 breakpoint "MEDICIÓN — Alice midió sus dos qubits. Son 2 bits clásicos al azar: no dicen nada del mensaje por sí solos."

// Feed-forward: Bob corrige según los bits que le manda Alice.
if (m[1] == true) x q[2];
if (m[0] == true) z q[2];
// @qr2 breakpoint "CORRECCIÓN — q[2] tiene ahora exactamente el estado original, sea cual sea lo que midió Alice."

// Verificación: si deshacemos la rotación, q[2] tiene que volver a |0>.
ry(-theta) q[2];
ok[0] = measure q[2];
// @qr2 breakpoint "VERIFICACIÓN — ok = 0 siempre. Corré varias veces: m cambia al azar, ok nunca."
