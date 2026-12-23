// qr2.inc · gates used by the programs that oxid-qr2 exports to OpenQASM 3
//
// Keep this file next to the program that says `include "qr2.inc";`, after
// `include "stdgates.inc";`. Every gate here is made of standard ones.
//
// In all of them the first qubit is the least significant one: the number held by
// q0, q1, q2 is q0 + 2*q1 + 4*q2.
//
//   fourier_n    Fourier transform of n qubits, without its final swaps
//   qft_n        Fourier transform of n qubits
//   add_n        adds a number, in Fourier space
//   cadd_mod_n   the same modulo another number, with one control (ccadd_mod_n: two)
//   cmod_mul_a_15, mod_exp_a_15    multiplications and powers modulo 15, for Shor's algorithm
//   oracle_n     marks one value, for Grover's algorithm
//   diffuser_n   Grover's reflection about the average

// ──── The Fourier transform ─────────────────────────────────────────────────

gate fourier_1 q0 {
  h q0;
}

// Each size is one more qubit on top of the size before.
gate fourier_2 q0, q1 {
  h q1;
  cp(pi/2) q0, q1;
  fourier_1 q0;
}

gate fourier_3 q0, q1, q2 {
  h q2;
  cp(pi/2) q1, q2;
  cp(pi/4) q0, q2;
  fourier_2 q0, q1;
}

gate fourier_4 q0, q1, q2, q3 {
  h q3;
  cp(pi/2) q2, q3;
  cp(pi/4) q1, q3;
  cp(pi/8) q0, q3;
  fourier_3 q0, q1, q2;
}

gate fourier_5 q0, q1, q2, q3, q4 {
  h q4;
  cp(pi/2) q3, q4;
  cp(pi/4) q2, q4;
  cp(pi/8) q1, q4;
  cp(pi/16) q0, q4;
  fourier_4 q0, q1, q2, q3;
}

gate fourier_6 q0, q1, q2, q3, q4, q5 {
  h q5;
  cp(pi/2) q4, q5;
  cp(pi/4) q3, q5;
  cp(pi/8) q2, q5;
  cp(pi/16) q1, q5;
  cp(pi/32) q0, q5;
  fourier_5 q0, q1, q2, q3, q4;
}

gate fourier_7 q0, q1, q2, q3, q4, q5, q6 {
  h q6;
  cp(pi/2) q5, q6;
  cp(pi/4) q4, q6;
  cp(pi/8) q3, q6;
  cp(pi/16) q2, q6;
  cp(pi/32) q1, q6;
  cp(pi/64) q0, q6;
  fourier_6 q0, q1, q2, q3, q4, q5;
}

gate fourier_8 q0, q1, q2, q3, q4, q5, q6, q7 {
  h q7;
  cp(pi/2) q6, q7;
  cp(pi/4) q5, q7;
  cp(pi/8) q4, q7;
  cp(pi/16) q3, q7;
  cp(pi/32) q2, q7;
  cp(pi/64) q1, q7;
  cp(pi/128) q0, q7;
  fourier_7 q0, q1, q2, q3, q4, q5, q6;
}

gate fourier_9 q0, q1, q2, q3, q4, q5, q6, q7, q8 {
  h q8;
  cp(pi/2) q7, q8;
  cp(pi/4) q6, q8;
  cp(pi/8) q5, q8;
  cp(pi/16) q4, q8;
  cp(pi/32) q3, q8;
  cp(pi/64) q2, q8;
  cp(pi/128) q1, q8;
  cp(pi/256) q0, q8;
  fourier_8 q0, q1, q2, q3, q4, q5, q6, q7;
}

gate fourier_10 q0, q1, q2, q3, q4, q5, q6, q7, q8, q9 {
  h q9;
  cp(pi/2) q8, q9;
  cp(pi/4) q7, q9;
  cp(pi/8) q6, q9;
  cp(pi/16) q5, q9;
  cp(pi/32) q4, q9;
  cp(pi/64) q3, q9;
  cp(pi/128) q2, q9;
  cp(pi/256) q1, q9;
  cp(pi/512) q0, q9;
  fourier_9 q0, q1, q2, q3, q4, q5, q6, q7, q8;
}

gate fourier_11 q0, q1, q2, q3, q4, q5, q6, q7, q8, q9, q10 {
  h q10;
  cp(pi/2) q9, q10;
  cp(pi/4) q8, q10;
  cp(pi/8) q7, q10;
  cp(pi/16) q6, q10;
  cp(pi/32) q5, q10;
  cp(pi/64) q4, q10;
  cp(pi/128) q3, q10;
  cp(pi/256) q2, q10;
  cp(pi/512) q1, q10;
  cp(pi/1024) q0, q10;
  fourier_10 q0, q1, q2, q3, q4, q5, q6, q7, q8, q9;
}

gate fourier_12 q0, q1, q2, q3, q4, q5, q6, q7, q8, q9, q10, q11 {
  h q11;
  cp(pi/2) q10, q11;
  cp(pi/4) q9, q11;
  cp(pi/8) q8, q11;
  cp(pi/16) q7, q11;
  cp(pi/32) q6, q11;
  cp(pi/64) q5, q11;
  cp(pi/128) q4, q11;
  cp(pi/256) q3, q11;
  cp(pi/512) q2, q11;
  cp(pi/1024) q1, q11;
  cp(pi/2048) q0, q11;
  fourier_11 q0, q1, q2, q3, q4, q5, q6, q7, q8, q9, q10;
}

gate qft_1 q0 {
  fourier_1 q0;
}

gate qft_2 q0, q1 {
  fourier_2 q0, q1;
  swap q0, q1;
}

gate qft_3 q0, q1, q2 {
  fourier_3 q0, q1, q2;
  swap q0, q2;
}

gate qft_4 q0, q1, q2, q3 {
  fourier_4 q0, q1, q2, q3;
  swap q0, q3;
  swap q1, q2;
}

gate qft_5 q0, q1, q2, q3, q4 {
  fourier_5 q0, q1, q2, q3, q4;
  swap q0, q4;
  swap q1, q3;
}

gate qft_6 q0, q1, q2, q3, q4, q5 {
  fourier_6 q0, q1, q2, q3, q4, q5;
  swap q0, q5;
  swap q1, q4;
  swap q2, q3;
}

gate qft_7 q0, q1, q2, q3, q4, q5, q6 {
  fourier_7 q0, q1, q2, q3, q4, q5, q6;
  swap q0, q6;
  swap q1, q5;
  swap q2, q4;
}

gate qft_8 q0, q1, q2, q3, q4, q5, q6, q7 {
  fourier_8 q0, q1, q2, q3, q4, q5, q6, q7;
  swap q0, q7;
  swap q1, q6;
  swap q2, q5;
  swap q3, q4;
}

gate qft_9 q0, q1, q2, q3, q4, q5, q6, q7, q8 {
  fourier_9 q0, q1, q2, q3, q4, q5, q6, q7, q8;
  swap q0, q8;
  swap q1, q7;
  swap q2, q6;
  swap q3, q5;
}

gate qft_10 q0, q1, q2, q3, q4, q5, q6, q7, q8, q9 {
  fourier_10 q0, q1, q2, q3, q4, q5, q6, q7, q8, q9;
  swap q0, q9;
  swap q1, q8;
  swap q2, q7;
  swap q3, q6;
  swap q4, q5;
}

gate qft_11 q0, q1, q2, q3, q4, q5, q6, q7, q8, q9, q10 {
  fourier_11 q0, q1, q2, q3, q4, q5, q6, q7, q8, q9, q10;
  swap q0, q10;
  swap q1, q9;
  swap q2, q8;
  swap q3, q7;
  swap q4, q6;
}

gate qft_12 q0, q1, q2, q3, q4, q5, q6, q7, q8, q9, q10, q11 {
  fourier_12 q0, q1, q2, q3, q4, q5, q6, q7, q8, q9, q10, q11;
  swap q0, q11;
  swap q1, q10;
  swap q2, q9;
  swap q3, q8;
  swap q4, q7;
  swap q5, q6;
}

// ──── Adding in Fourier space ───────────────────────────────────────────────

// b -> b + x, with v = 2*pi*x/2^n. Before it, `fourier_n`; after it, `inv @ fourier_n`.
gate add_2(v) b0, b1 {
  p(v) b1;
  p(2*v) b0;
}

gate add_3(v) b0, b1, b2 {
  p(v) b2;
  p(2*v) b1;
  p(4*v) b0;
}

gate add_4(v) b0, b1, b2, b3 {
  p(v) b3;
  p(2*v) b2;
  p(4*v) b1;
  p(8*v) b0;
}

gate add_5(v) b0, b1, b2, b3, b4 {
  p(v) b4;
  p(2*v) b3;
  p(4*v) b2;
  p(8*v) b1;
  p(16*v) b0;
}

gate add_6(v) b0, b1, b2, b3, b4, b5 {
  p(v) b5;
  p(2*v) b4;
  p(4*v) b3;
  p(8*v) b2;
  p(16*v) b1;
  p(32*v) b0;
}

gate add_7(v) b0, b1, b2, b3, b4, b5, b6 {
  p(v) b6;
  p(2*v) b5;
  p(4*v) b4;
  p(8*v) b3;
  p(16*v) b2;
  p(32*v) b1;
  p(64*v) b0;
}

gate add_8(v) b0, b1, b2, b3, b4, b5, b6, b7 {
  p(v) b7;
  p(2*v) b6;
  p(4*v) b5;
  p(8*v) b4;
  p(16*v) b3;
  p(32*v) b2;
  p(64*v) b1;
  p(128*v) b0;
}

gate add_9(v) b0, b1, b2, b3, b4, b5, b6, b7, b8 {
  p(v) b8;
  p(2*v) b7;
  p(4*v) b6;
  p(8*v) b5;
  p(16*v) b4;
  p(32*v) b3;
  p(64*v) b2;
  p(128*v) b1;
  p(256*v) b0;
}

// ──── Adding modulo a number ────────────────────────────────────────────────

// b -> b + x mod N when its controls are 1, with v = 2*pi*x/2^n and n = 2*pi*N/2^n.
// x and b are below N, and the last qubit of b and `flag` start and end in |0>.
gate cadd_mod_2(v, n) c0, b0, b1, flag {
  ctrl @ add_2(v) c0, b0, b1;
  add_2(-n) b0, b1;
  inv @ fourier_2 b0, b1;
  cx b1, flag;  // below zero?
  fourier_2 b0, b1;
  ctrl @ add_2(n) flag, b0, b1;  // then n is added back
  ctrl @ add_2(-v) c0, b0, b1;
  inv @ fourier_2 b0, b1;
  x b1;
  cx b1, flag;  // flag is |0> again
  x b1;
  fourier_2 b0, b1;
  ctrl @ add_2(v) c0, b0, b1;
}

gate cadd_mod_3(v, n) c0, b0, b1, b2, flag {
  ctrl @ add_3(v) c0, b0, b1, b2;
  add_3(-n) b0, b1, b2;
  inv @ fourier_3 b0, b1, b2;
  cx b2, flag;  // below zero?
  fourier_3 b0, b1, b2;
  ctrl @ add_3(n) flag, b0, b1, b2;  // then n is added back
  ctrl @ add_3(-v) c0, b0, b1, b2;
  inv @ fourier_3 b0, b1, b2;
  x b2;
  cx b2, flag;  // flag is |0> again
  x b2;
  fourier_3 b0, b1, b2;
  ctrl @ add_3(v) c0, b0, b1, b2;
}

gate cadd_mod_4(v, n) c0, b0, b1, b2, b3, flag {
  ctrl @ add_4(v) c0, b0, b1, b2, b3;
  add_4(-n) b0, b1, b2, b3;
  inv @ fourier_4 b0, b1, b2, b3;
  cx b3, flag;  // below zero?
  fourier_4 b0, b1, b2, b3;
  ctrl @ add_4(n) flag, b0, b1, b2, b3;  // then n is added back
  ctrl @ add_4(-v) c0, b0, b1, b2, b3;
  inv @ fourier_4 b0, b1, b2, b3;
  x b3;
  cx b3, flag;  // flag is |0> again
  x b3;
  fourier_4 b0, b1, b2, b3;
  ctrl @ add_4(v) c0, b0, b1, b2, b3;
}

gate cadd_mod_5(v, n) c0, b0, b1, b2, b3, b4, flag {
  ctrl @ add_5(v) c0, b0, b1, b2, b3, b4;
  add_5(-n) b0, b1, b2, b3, b4;
  inv @ fourier_5 b0, b1, b2, b3, b4;
  cx b4, flag;  // below zero?
  fourier_5 b0, b1, b2, b3, b4;
  ctrl @ add_5(n) flag, b0, b1, b2, b3, b4;  // then n is added back
  ctrl @ add_5(-v) c0, b0, b1, b2, b3, b4;
  inv @ fourier_5 b0, b1, b2, b3, b4;
  x b4;
  cx b4, flag;  // flag is |0> again
  x b4;
  fourier_5 b0, b1, b2, b3, b4;
  ctrl @ add_5(v) c0, b0, b1, b2, b3, b4;
}

gate cadd_mod_6(v, n) c0, b0, b1, b2, b3, b4, b5, flag {
  ctrl @ add_6(v) c0, b0, b1, b2, b3, b4, b5;
  add_6(-n) b0, b1, b2, b3, b4, b5;
  inv @ fourier_6 b0, b1, b2, b3, b4, b5;
  cx b5, flag;  // below zero?
  fourier_6 b0, b1, b2, b3, b4, b5;
  ctrl @ add_6(n) flag, b0, b1, b2, b3, b4, b5;  // then n is added back
  ctrl @ add_6(-v) c0, b0, b1, b2, b3, b4, b5;
  inv @ fourier_6 b0, b1, b2, b3, b4, b5;
  x b5;
  cx b5, flag;  // flag is |0> again
  x b5;
  fourier_6 b0, b1, b2, b3, b4, b5;
  ctrl @ add_6(v) c0, b0, b1, b2, b3, b4, b5;
}

gate cadd_mod_7(v, n) c0, b0, b1, b2, b3, b4, b5, b6, flag {
  ctrl @ add_7(v) c0, b0, b1, b2, b3, b4, b5, b6;
  add_7(-n) b0, b1, b2, b3, b4, b5, b6;
  inv @ fourier_7 b0, b1, b2, b3, b4, b5, b6;
  cx b6, flag;  // below zero?
  fourier_7 b0, b1, b2, b3, b4, b5, b6;
  ctrl @ add_7(n) flag, b0, b1, b2, b3, b4, b5, b6;  // then n is added back
  ctrl @ add_7(-v) c0, b0, b1, b2, b3, b4, b5, b6;
  inv @ fourier_7 b0, b1, b2, b3, b4, b5, b6;
  x b6;
  cx b6, flag;  // flag is |0> again
  x b6;
  fourier_7 b0, b1, b2, b3, b4, b5, b6;
  ctrl @ add_7(v) c0, b0, b1, b2, b3, b4, b5, b6;
}

gate cadd_mod_8(v, n) c0, b0, b1, b2, b3, b4, b5, b6, b7, flag {
  ctrl @ add_8(v) c0, b0, b1, b2, b3, b4, b5, b6, b7;
  add_8(-n) b0, b1, b2, b3, b4, b5, b6, b7;
  inv @ fourier_8 b0, b1, b2, b3, b4, b5, b6, b7;
  cx b7, flag;  // below zero?
  fourier_8 b0, b1, b2, b3, b4, b5, b6, b7;
  ctrl @ add_8(n) flag, b0, b1, b2, b3, b4, b5, b6, b7;  // then n is added back
  ctrl @ add_8(-v) c0, b0, b1, b2, b3, b4, b5, b6, b7;
  inv @ fourier_8 b0, b1, b2, b3, b4, b5, b6, b7;
  x b7;
  cx b7, flag;  // flag is |0> again
  x b7;
  fourier_8 b0, b1, b2, b3, b4, b5, b6, b7;
  ctrl @ add_8(v) c0, b0, b1, b2, b3, b4, b5, b6, b7;
}

gate cadd_mod_9(v, n) c0, b0, b1, b2, b3, b4, b5, b6, b7, b8, flag {
  ctrl @ add_9(v) c0, b0, b1, b2, b3, b4, b5, b6, b7, b8;
  add_9(-n) b0, b1, b2, b3, b4, b5, b6, b7, b8;
  inv @ fourier_9 b0, b1, b2, b3, b4, b5, b6, b7, b8;
  cx b8, flag;  // below zero?
  fourier_9 b0, b1, b2, b3, b4, b5, b6, b7, b8;
  ctrl @ add_9(n) flag, b0, b1, b2, b3, b4, b5, b6, b7, b8;  // then n is added back
  ctrl @ add_9(-v) c0, b0, b1, b2, b3, b4, b5, b6, b7, b8;
  inv @ fourier_9 b0, b1, b2, b3, b4, b5, b6, b7, b8;
  x b8;
  cx b8, flag;  // flag is |0> again
  x b8;
  fourier_9 b0, b1, b2, b3, b4, b5, b6, b7, b8;
  ctrl @ add_9(v) c0, b0, b1, b2, b3, b4, b5, b6, b7, b8;
}

gate ccadd_mod_2(v, n) c0, c1, b0, b1, flag {
  ctrl(2) @ add_2(v) c0, c1, b0, b1;
  add_2(-n) b0, b1;
  inv @ fourier_2 b0, b1;
  cx b1, flag;  // below zero?
  fourier_2 b0, b1;
  ctrl @ add_2(n) flag, b0, b1;  // then n is added back
  ctrl(2) @ add_2(-v) c0, c1, b0, b1;
  inv @ fourier_2 b0, b1;
  x b1;
  cx b1, flag;  // flag is |0> again
  x b1;
  fourier_2 b0, b1;
  ctrl(2) @ add_2(v) c0, c1, b0, b1;
}

gate ccadd_mod_3(v, n) c0, c1, b0, b1, b2, flag {
  ctrl(2) @ add_3(v) c0, c1, b0, b1, b2;
  add_3(-n) b0, b1, b2;
  inv @ fourier_3 b0, b1, b2;
  cx b2, flag;  // below zero?
  fourier_3 b0, b1, b2;
  ctrl @ add_3(n) flag, b0, b1, b2;  // then n is added back
  ctrl(2) @ add_3(-v) c0, c1, b0, b1, b2;
  inv @ fourier_3 b0, b1, b2;
  x b2;
  cx b2, flag;  // flag is |0> again
  x b2;
  fourier_3 b0, b1, b2;
  ctrl(2) @ add_3(v) c0, c1, b0, b1, b2;
}

gate ccadd_mod_4(v, n) c0, c1, b0, b1, b2, b3, flag {
  ctrl(2) @ add_4(v) c0, c1, b0, b1, b2, b3;
  add_4(-n) b0, b1, b2, b3;
  inv @ fourier_4 b0, b1, b2, b3;
  cx b3, flag;  // below zero?
  fourier_4 b0, b1, b2, b3;
  ctrl @ add_4(n) flag, b0, b1, b2, b3;  // then n is added back
  ctrl(2) @ add_4(-v) c0, c1, b0, b1, b2, b3;
  inv @ fourier_4 b0, b1, b2, b3;
  x b3;
  cx b3, flag;  // flag is |0> again
  x b3;
  fourier_4 b0, b1, b2, b3;
  ctrl(2) @ add_4(v) c0, c1, b0, b1, b2, b3;
}

gate ccadd_mod_5(v, n) c0, c1, b0, b1, b2, b3, b4, flag {
  ctrl(2) @ add_5(v) c0, c1, b0, b1, b2, b3, b4;
  add_5(-n) b0, b1, b2, b3, b4;
  inv @ fourier_5 b0, b1, b2, b3, b4;
  cx b4, flag;  // below zero?
  fourier_5 b0, b1, b2, b3, b4;
  ctrl @ add_5(n) flag, b0, b1, b2, b3, b4;  // then n is added back
  ctrl(2) @ add_5(-v) c0, c1, b0, b1, b2, b3, b4;
  inv @ fourier_5 b0, b1, b2, b3, b4;
  x b4;
  cx b4, flag;  // flag is |0> again
  x b4;
  fourier_5 b0, b1, b2, b3, b4;
  ctrl(2) @ add_5(v) c0, c1, b0, b1, b2, b3, b4;
}

gate ccadd_mod_6(v, n) c0, c1, b0, b1, b2, b3, b4, b5, flag {
  ctrl(2) @ add_6(v) c0, c1, b0, b1, b2, b3, b4, b5;
  add_6(-n) b0, b1, b2, b3, b4, b5;
  inv @ fourier_6 b0, b1, b2, b3, b4, b5;
  cx b5, flag;  // below zero?
  fourier_6 b0, b1, b2, b3, b4, b5;
  ctrl @ add_6(n) flag, b0, b1, b2, b3, b4, b5;  // then n is added back
  ctrl(2) @ add_6(-v) c0, c1, b0, b1, b2, b3, b4, b5;
  inv @ fourier_6 b0, b1, b2, b3, b4, b5;
  x b5;
  cx b5, flag;  // flag is |0> again
  x b5;
  fourier_6 b0, b1, b2, b3, b4, b5;
  ctrl(2) @ add_6(v) c0, c1, b0, b1, b2, b3, b4, b5;
}

gate ccadd_mod_7(v, n) c0, c1, b0, b1, b2, b3, b4, b5, b6, flag {
  ctrl(2) @ add_7(v) c0, c1, b0, b1, b2, b3, b4, b5, b6;
  add_7(-n) b0, b1, b2, b3, b4, b5, b6;
  inv @ fourier_7 b0, b1, b2, b3, b4, b5, b6;
  cx b6, flag;  // below zero?
  fourier_7 b0, b1, b2, b3, b4, b5, b6;
  ctrl @ add_7(n) flag, b0, b1, b2, b3, b4, b5, b6;  // then n is added back
  ctrl(2) @ add_7(-v) c0, c1, b0, b1, b2, b3, b4, b5, b6;
  inv @ fourier_7 b0, b1, b2, b3, b4, b5, b6;
  x b6;
  cx b6, flag;  // flag is |0> again
  x b6;
  fourier_7 b0, b1, b2, b3, b4, b5, b6;
  ctrl(2) @ add_7(v) c0, c1, b0, b1, b2, b3, b4, b5, b6;
}

gate ccadd_mod_8(v, n) c0, c1, b0, b1, b2, b3, b4, b5, b6, b7, flag {
  ctrl(2) @ add_8(v) c0, c1, b0, b1, b2, b3, b4, b5, b6, b7;
  add_8(-n) b0, b1, b2, b3, b4, b5, b6, b7;
  inv @ fourier_8 b0, b1, b2, b3, b4, b5, b6, b7;
  cx b7, flag;  // below zero?
  fourier_8 b0, b1, b2, b3, b4, b5, b6, b7;
  ctrl @ add_8(n) flag, b0, b1, b2, b3, b4, b5, b6, b7;  // then n is added back
  ctrl(2) @ add_8(-v) c0, c1, b0, b1, b2, b3, b4, b5, b6, b7;
  inv @ fourier_8 b0, b1, b2, b3, b4, b5, b6, b7;
  x b7;
  cx b7, flag;  // flag is |0> again
  x b7;
  fourier_8 b0, b1, b2, b3, b4, b5, b6, b7;
  ctrl(2) @ add_8(v) c0, c1, b0, b1, b2, b3, b4, b5, b6, b7;
}

gate ccadd_mod_9(v, n) c0, c1, b0, b1, b2, b3, b4, b5, b6, b7, b8, flag {
  ctrl(2) @ add_9(v) c0, c1, b0, b1, b2, b3, b4, b5, b6, b7, b8;
  add_9(-n) b0, b1, b2, b3, b4, b5, b6, b7, b8;
  inv @ fourier_9 b0, b1, b2, b3, b4, b5, b6, b7, b8;
  cx b8, flag;  // below zero?
  fourier_9 b0, b1, b2, b3, b4, b5, b6, b7, b8;
  ctrl @ add_9(n) flag, b0, b1, b2, b3, b4, b5, b6, b7, b8;  // then n is added back
  ctrl(2) @ add_9(-v) c0, c1, b0, b1, b2, b3, b4, b5, b6, b7, b8;
  inv @ fourier_9 b0, b1, b2, b3, b4, b5, b6, b7, b8;
  x b8;
  cx b8, flag;  // flag is |0> again
  x b8;
  fourier_9 b0, b1, b2, b3, b4, b5, b6, b7, b8;
  ctrl(2) @ add_9(v) c0, c1, b0, b1, b2, b3, b4, b5, b6, b7, b8;
}

// ──── Multiplying modulo 15 ─────────────────────────────────────────────────

// w -> 2*w mod 15, when c is 1. b and flag start and end in |0>: b becomes 2*w, they
// are swapped, and the old w is taken away from b with the inverse of 2, which is 8.
gate cmod_mul_2_15 c, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag {
  fourier_5 b0, b1, b2, b3, b4;
  ccadd_mod_5(2*pi*2/32, 2*pi*15/32) c, w0, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*4/32, 2*pi*15/32) c, w1, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*8/32, 2*pi*15/32) c, w2, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*1/32, 2*pi*15/32) c, w3, b0, b1, b2, b3, b4, flag;
  inv @ fourier_5 b0, b1, b2, b3, b4;
  ctrl @ swap c, w0, b0;
  ctrl @ swap c, w1, b1;
  ctrl @ swap c, w2, b2;
  ctrl @ swap c, w3, b3;
  fourier_5 b0, b1, b2, b3, b4;
  inv @ ccadd_mod_5(2*pi*4/32, 2*pi*15/32) c, w3, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*2/32, 2*pi*15/32) c, w2, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*1/32, 2*pi*15/32) c, w1, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*8/32, 2*pi*15/32) c, w0, b0, b1, b2, b3, b4, flag;
  inv @ fourier_5 b0, b1, b2, b3, b4;
}

// w -> 4*w mod 15, when c is 1. b and flag start and end in |0>: b becomes 4*w, they
// are swapped, and the old w is taken away from b with the inverse of 4, which is 4.
gate cmod_mul_4_15 c, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag {
  fourier_5 b0, b1, b2, b3, b4;
  ccadd_mod_5(2*pi*4/32, 2*pi*15/32) c, w0, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*8/32, 2*pi*15/32) c, w1, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*1/32, 2*pi*15/32) c, w2, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*2/32, 2*pi*15/32) c, w3, b0, b1, b2, b3, b4, flag;
  inv @ fourier_5 b0, b1, b2, b3, b4;
  ctrl @ swap c, w0, b0;
  ctrl @ swap c, w1, b1;
  ctrl @ swap c, w2, b2;
  ctrl @ swap c, w3, b3;
  fourier_5 b0, b1, b2, b3, b4;
  inv @ ccadd_mod_5(2*pi*2/32, 2*pi*15/32) c, w3, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*1/32, 2*pi*15/32) c, w2, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*8/32, 2*pi*15/32) c, w1, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*4/32, 2*pi*15/32) c, w0, b0, b1, b2, b3, b4, flag;
  inv @ fourier_5 b0, b1, b2, b3, b4;
}

// w -> 7*w mod 15, when c is 1. b and flag start and end in |0>: b becomes 7*w, they
// are swapped, and the old w is taken away from b with the inverse of 7, which is 13.
gate cmod_mul_7_15 c, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag {
  fourier_5 b0, b1, b2, b3, b4;
  ccadd_mod_5(2*pi*7/32, 2*pi*15/32) c, w0, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*14/32, 2*pi*15/32) c, w1, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*13/32, 2*pi*15/32) c, w2, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*11/32, 2*pi*15/32) c, w3, b0, b1, b2, b3, b4, flag;
  inv @ fourier_5 b0, b1, b2, b3, b4;
  ctrl @ swap c, w0, b0;
  ctrl @ swap c, w1, b1;
  ctrl @ swap c, w2, b2;
  ctrl @ swap c, w3, b3;
  fourier_5 b0, b1, b2, b3, b4;
  inv @ ccadd_mod_5(2*pi*14/32, 2*pi*15/32) c, w3, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*7/32, 2*pi*15/32) c, w2, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*11/32, 2*pi*15/32) c, w1, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*13/32, 2*pi*15/32) c, w0, b0, b1, b2, b3, b4, flag;
  inv @ fourier_5 b0, b1, b2, b3, b4;
}

// w -> 8*w mod 15, when c is 1. b and flag start and end in |0>: b becomes 8*w, they
// are swapped, and the old w is taken away from b with the inverse of 8, which is 2.
gate cmod_mul_8_15 c, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag {
  fourier_5 b0, b1, b2, b3, b4;
  ccadd_mod_5(2*pi*8/32, 2*pi*15/32) c, w0, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*1/32, 2*pi*15/32) c, w1, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*2/32, 2*pi*15/32) c, w2, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*4/32, 2*pi*15/32) c, w3, b0, b1, b2, b3, b4, flag;
  inv @ fourier_5 b0, b1, b2, b3, b4;
  ctrl @ swap c, w0, b0;
  ctrl @ swap c, w1, b1;
  ctrl @ swap c, w2, b2;
  ctrl @ swap c, w3, b3;
  fourier_5 b0, b1, b2, b3, b4;
  inv @ ccadd_mod_5(2*pi*1/32, 2*pi*15/32) c, w3, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*8/32, 2*pi*15/32) c, w2, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*4/32, 2*pi*15/32) c, w1, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*2/32, 2*pi*15/32) c, w0, b0, b1, b2, b3, b4, flag;
  inv @ fourier_5 b0, b1, b2, b3, b4;
}

// w -> 11*w mod 15, when c is 1. b and flag start and end in |0>: b becomes 11*w, they
// are swapped, and the old w is taken away from b with the inverse of 11, which is 11.
gate cmod_mul_11_15 c, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag {
  fourier_5 b0, b1, b2, b3, b4;
  ccadd_mod_5(2*pi*11/32, 2*pi*15/32) c, w0, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*7/32, 2*pi*15/32) c, w1, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*14/32, 2*pi*15/32) c, w2, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*13/32, 2*pi*15/32) c, w3, b0, b1, b2, b3, b4, flag;
  inv @ fourier_5 b0, b1, b2, b3, b4;
  ctrl @ swap c, w0, b0;
  ctrl @ swap c, w1, b1;
  ctrl @ swap c, w2, b2;
  ctrl @ swap c, w3, b3;
  fourier_5 b0, b1, b2, b3, b4;
  inv @ ccadd_mod_5(2*pi*13/32, 2*pi*15/32) c, w3, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*14/32, 2*pi*15/32) c, w2, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*7/32, 2*pi*15/32) c, w1, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*11/32, 2*pi*15/32) c, w0, b0, b1, b2, b3, b4, flag;
  inv @ fourier_5 b0, b1, b2, b3, b4;
}

// w -> 13*w mod 15, when c is 1. b and flag start and end in |0>: b becomes 13*w, they
// are swapped, and the old w is taken away from b with the inverse of 13, which is 7.
gate cmod_mul_13_15 c, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag {
  fourier_5 b0, b1, b2, b3, b4;
  ccadd_mod_5(2*pi*13/32, 2*pi*15/32) c, w0, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*11/32, 2*pi*15/32) c, w1, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*7/32, 2*pi*15/32) c, w2, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*14/32, 2*pi*15/32) c, w3, b0, b1, b2, b3, b4, flag;
  inv @ fourier_5 b0, b1, b2, b3, b4;
  ctrl @ swap c, w0, b0;
  ctrl @ swap c, w1, b1;
  ctrl @ swap c, w2, b2;
  ctrl @ swap c, w3, b3;
  fourier_5 b0, b1, b2, b3, b4;
  inv @ ccadd_mod_5(2*pi*11/32, 2*pi*15/32) c, w3, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*13/32, 2*pi*15/32) c, w2, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*14/32, 2*pi*15/32) c, w1, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*7/32, 2*pi*15/32) c, w0, b0, b1, b2, b3, b4, flag;
  inv @ fourier_5 b0, b1, b2, b3, b4;
}

// w -> 14*w mod 15, when c is 1. b and flag start and end in |0>: b becomes 14*w, they
// are swapped, and the old w is taken away from b with the inverse of 14, which is 14.
gate cmod_mul_14_15 c, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag {
  fourier_5 b0, b1, b2, b3, b4;
  ccadd_mod_5(2*pi*14/32, 2*pi*15/32) c, w0, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*13/32, 2*pi*15/32) c, w1, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*11/32, 2*pi*15/32) c, w2, b0, b1, b2, b3, b4, flag;
  ccadd_mod_5(2*pi*7/32, 2*pi*15/32) c, w3, b0, b1, b2, b3, b4, flag;
  inv @ fourier_5 b0, b1, b2, b3, b4;
  ctrl @ swap c, w0, b0;
  ctrl @ swap c, w1, b1;
  ctrl @ swap c, w2, b2;
  ctrl @ swap c, w3, b3;
  fourier_5 b0, b1, b2, b3, b4;
  inv @ ccadd_mod_5(2*pi*7/32, 2*pi*15/32) c, w3, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*11/32, 2*pi*15/32) c, w2, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*13/32, 2*pi*15/32) c, w1, b0, b1, b2, b3, b4, flag;
  inv @ ccadd_mod_5(2*pi*14/32, 2*pi*15/32) c, w0, b0, b1, b2, b3, b4, flag;
  inv @ fourier_5 b0, b1, b2, b3, b4;
}

// w -> 2^x * w mod 15. 2^4 mod 15 is 1, so two bits of x are enough.
gate mod_exp_2_15 x0, x1, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag {
  cmod_mul_2_15 x0, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag;
  cmod_mul_4_15 x1, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag;
}

// w -> 4^x * w mod 15. 4^4 mod 15 is 1, so two bits of x are enough.
gate mod_exp_4_15 x0, x1, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag {
  cmod_mul_4_15 x0, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag;
  // 4^2 mod 15 is 1: x1 changes nothing
}

// w -> 7^x * w mod 15. 7^4 mod 15 is 1, so two bits of x are enough.
gate mod_exp_7_15 x0, x1, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag {
  cmod_mul_7_15 x0, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag;
  cmod_mul_4_15 x1, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag;
}

// w -> 8^x * w mod 15. 8^4 mod 15 is 1, so two bits of x are enough.
gate mod_exp_8_15 x0, x1, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag {
  cmod_mul_8_15 x0, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag;
  cmod_mul_4_15 x1, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag;
}

// w -> 11^x * w mod 15. 11^4 mod 15 is 1, so two bits of x are enough.
gate mod_exp_11_15 x0, x1, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag {
  cmod_mul_11_15 x0, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag;
  // 11^2 mod 15 is 1: x1 changes nothing
}

// w -> 13^x * w mod 15. 13^4 mod 15 is 1, so two bits of x are enough.
gate mod_exp_13_15 x0, x1, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag {
  cmod_mul_13_15 x0, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag;
  cmod_mul_4_15 x1, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag;
}

// w -> 14^x * w mod 15. 14^4 mod 15 is 1, so two bits of x are enough.
gate mod_exp_14_15 x0, x1, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag {
  cmod_mul_14_15 x0, w0, w1, w2, w3, b0, b1, b2, b3, b4, flag;
  // 14^2 mod 15 is 1: x1 changes nothing
}

// ──── Grover's algorithm ────────────────────────────────────────────────────

// The sign of one value changes. Each sk says bit k of that value: pi if it is 1, 0 if it is 0.
// For example `oracle_3(pi, 0, pi) q[0], q[1], q[2];` marks 1 + 4 = 5.
gate oracle_2(s0, s1) q0, q1 {
  rx(pi - s0) q0;
  rx(pi - s1) q1;
  ctrl @ z q0, q1;
  rx(s0 - pi) q0;
  rx(s1 - pi) q1;
}

gate oracle_3(s0, s1, s2) q0, q1, q2 {
  rx(pi - s0) q0;
  rx(pi - s1) q1;
  rx(pi - s2) q2;
  ctrl(2) @ z q0, q1, q2;
  rx(s0 - pi) q0;
  rx(s1 - pi) q1;
  rx(s2 - pi) q2;
}

gate oracle_4(s0, s1, s2, s3) q0, q1, q2, q3 {
  rx(pi - s0) q0;
  rx(pi - s1) q1;
  rx(pi - s2) q2;
  rx(pi - s3) q3;
  ctrl(3) @ z q0, q1, q2, q3;
  rx(s0 - pi) q0;
  rx(s1 - pi) q1;
  rx(s2 - pi) q2;
  rx(s3 - pi) q3;
}

gate oracle_5(s0, s1, s2, s3, s4) q0, q1, q2, q3, q4 {
  rx(pi - s0) q0;
  rx(pi - s1) q1;
  rx(pi - s2) q2;
  rx(pi - s3) q3;
  rx(pi - s4) q4;
  ctrl(4) @ z q0, q1, q2, q3, q4;
  rx(s0 - pi) q0;
  rx(s1 - pi) q1;
  rx(s2 - pi) q2;
  rx(s3 - pi) q3;
  rx(s4 - pi) q4;
}

gate oracle_6(s0, s1, s2, s3, s4, s5) q0, q1, q2, q3, q4, q5 {
  rx(pi - s0) q0;
  rx(pi - s1) q1;
  rx(pi - s2) q2;
  rx(pi - s3) q3;
  rx(pi - s4) q4;
  rx(pi - s5) q5;
  ctrl(5) @ z q0, q1, q2, q3, q4, q5;
  rx(s0 - pi) q0;
  rx(s1 - pi) q1;
  rx(s2 - pi) q2;
  rx(s3 - pi) q3;
  rx(s4 - pi) q4;
  rx(s5 - pi) q5;
}

gate oracle_7(s0, s1, s2, s3, s4, s5, s6) q0, q1, q2, q3, q4, q5, q6 {
  rx(pi - s0) q0;
  rx(pi - s1) q1;
  rx(pi - s2) q2;
  rx(pi - s3) q3;
  rx(pi - s4) q4;
  rx(pi - s5) q5;
  rx(pi - s6) q6;
  ctrl(6) @ z q0, q1, q2, q3, q4, q5, q6;
  rx(s0 - pi) q0;
  rx(s1 - pi) q1;
  rx(s2 - pi) q2;
  rx(s3 - pi) q3;
  rx(s4 - pi) q4;
  rx(s5 - pi) q5;
  rx(s6 - pi) q6;
}

gate oracle_8(s0, s1, s2, s3, s4, s5, s6, s7) q0, q1, q2, q3, q4, q5, q6, q7 {
  rx(pi - s0) q0;
  rx(pi - s1) q1;
  rx(pi - s2) q2;
  rx(pi - s3) q3;
  rx(pi - s4) q4;
  rx(pi - s5) q5;
  rx(pi - s6) q6;
  rx(pi - s7) q7;
  ctrl(7) @ z q0, q1, q2, q3, q4, q5, q6, q7;
  rx(s0 - pi) q0;
  rx(s1 - pi) q1;
  rx(s2 - pi) q2;
  rx(s3 - pi) q3;
  rx(s4 - pi) q4;
  rx(s5 - pi) q5;
  rx(s6 - pi) q6;
  rx(s7 - pi) q7;
}

// Every amplitude is reflected about the average of all of them.
gate diffuser_2 q0, q1 {
  h q0;
  h q1;
  x q0;
  x q1;
  ctrl @ z q0, q1;
  x q0;
  x q1;
  h q0;
  h q1;
}

gate diffuser_3 q0, q1, q2 {
  h q0;
  h q1;
  h q2;
  x q0;
  x q1;
  x q2;
  ctrl(2) @ z q0, q1, q2;
  x q0;
  x q1;
  x q2;
  h q0;
  h q1;
  h q2;
}

gate diffuser_4 q0, q1, q2, q3 {
  h q0;
  h q1;
  h q2;
  h q3;
  x q0;
  x q1;
  x q2;
  x q3;
  ctrl(3) @ z q0, q1, q2, q3;
  x q0;
  x q1;
  x q2;
  x q3;
  h q0;
  h q1;
  h q2;
  h q3;
}

gate diffuser_5 q0, q1, q2, q3, q4 {
  h q0;
  h q1;
  h q2;
  h q3;
  h q4;
  x q0;
  x q1;
  x q2;
  x q3;
  x q4;
  ctrl(4) @ z q0, q1, q2, q3, q4;
  x q0;
  x q1;
  x q2;
  x q3;
  x q4;
  h q0;
  h q1;
  h q2;
  h q3;
  h q4;
}

gate diffuser_6 q0, q1, q2, q3, q4, q5 {
  h q0;
  h q1;
  h q2;
  h q3;
  h q4;
  h q5;
  x q0;
  x q1;
  x q2;
  x q3;
  x q4;
  x q5;
  ctrl(5) @ z q0, q1, q2, q3, q4, q5;
  x q0;
  x q1;
  x q2;
  x q3;
  x q4;
  x q5;
  h q0;
  h q1;
  h q2;
  h q3;
  h q4;
  h q5;
}

gate diffuser_7 q0, q1, q2, q3, q4, q5, q6 {
  h q0;
  h q1;
  h q2;
  h q3;
  h q4;
  h q5;
  h q6;
  x q0;
  x q1;
  x q2;
  x q3;
  x q4;
  x q5;
  x q6;
  ctrl(6) @ z q0, q1, q2, q3, q4, q5, q6;
  x q0;
  x q1;
  x q2;
  x q3;
  x q4;
  x q5;
  x q6;
  h q0;
  h q1;
  h q2;
  h q3;
  h q4;
  h q5;
  h q6;
}

gate diffuser_8 q0, q1, q2, q3, q4, q5, q6, q7 {
  h q0;
  h q1;
  h q2;
  h q3;
  h q4;
  h q5;
  h q6;
  h q7;
  x q0;
  x q1;
  x q2;
  x q3;
  x q4;
  x q5;
  x q6;
  x q7;
  ctrl(7) @ z q0, q1, q2, q3, q4, q5, q6, q7;
  x q0;
  x q1;
  x q2;
  x q3;
  x q4;
  x q5;
  x q6;
  x q7;
  h q0;
  h q1;
  h q2;
  h q3;
  h q4;
  h q5;
  h q6;
  h q7;
}
