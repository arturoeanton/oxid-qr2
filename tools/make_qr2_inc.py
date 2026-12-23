#!/usr/bin/env python3
"""Writes `qr2.inc`, the library of gates that exported OpenQASM programs include.

    python3 tools/make_qr2_inc.py            writes crates/qr2-lang/src/qr2.inc
    python3 tools/make_qr2_inc.py --check    fails if the file is not up to date

A `gate` of OpenQASM has a fixed number of qubits, so there is one of each size.
"""
import os
import sys

FILE = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "crates", "qr2-lang", "src", "qr2.inc")
FOURIER = 12        # largest Fourier transform
ADDER = 9           # largest adder: numbers of up to 8 bits, and one more for the carry
GROVER = 8          # largest oracle and diffuser
MODULUS, BITS = 15, 4

out = []


def names(x, n):
    return [f"{x}{k}" for k in range(n)]


def gate(name, params, qubits, body, *note):
    out.append("")
    out.extend(f"// {line}" for line in note)
    out.append(f"gate {name}{'(' + ', '.join(params) + ')' if params else ''} {', '.join(qubits)} {{")
    out.extend(f"  {line}" for line in body)
    out.append("}")


def title(text):
    out.extend(["", f"// {'─' * 4} {text} {'─' * (70 - len(text))}"])


def controls(n):
    return "ctrl @" if n == 1 else f"ctrl({n}) @"


out.append("""// qr2.inc · gates used by the programs that oxid-qr2 exports to OpenQASM 3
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
//   diffuser_n   Grover's reflection about the average""")

title("The Fourier transform")
for n in range(1, FOURIER + 1):
    q = names("q", n)
    top = n - 1
    body = [f"h q{top};"] + [f"cp(pi/{2 ** (top - j)}) q{j}, q{top};" for j in reversed(range(top))]
    if n > 1:
        body.append(f"fourier_{top} {', '.join(q[:top])};")
    gate(f"fourier_{n}", [], q, body, *(["Each size is one more qubit on top of the size before."] if n == 2 else []))
for n in range(1, FOURIER + 1):
    q = names("q", n)
    gate(f"qft_{n}", [], q, [f"fourier_{n} {', '.join(q)};"] + [f"swap q{k}, q{n - 1 - k};" for k in range(n // 2)])

title("Adding in Fourier space")
for m in range(2, ADDER + 1):
    b = names("b", m)
    note = ["b -> b + x, with v = 2*pi*x/2^n. Before it, `fourier_n`; after it, `inv @ fourier_n`."] if m == 2 else []
    gate(f"add_{m}", ["v"], b, [f"p({'' if j == 0 else f'{2 ** j}*'}v) b{m - 1 - j};" for j in range(m)], *note)

title("Adding modulo a number")
for count in (1, 2):
    for m in range(2, ADDER + 1):
        c, b = names("c", count), names("b", m)
        all_b, top, ctrl, cs = ", ".join(b), f"b{m - 1}", controls(count), ", ".join(c)
        note = ["b -> b + x mod N when its controls are 1, with v = 2*pi*x/2^n and n = 2*pi*N/2^n.",
                "x and b are below N, and the last qubit of b and `flag` start and end in |0>."] if m == 2 and count == 1 else []
        gate(f"{'c' * count}add_mod_{m}", ["v", "n"], c + b + ["flag"], [
            f"{ctrl} add_{m}(v) {cs}, {all_b};",
            f"add_{m}(-n) {all_b};",
            f"inv @ fourier_{m} {all_b};",
            f"cx {top}, flag;  // below zero?",
            f"fourier_{m} {all_b};",
            f"ctrl @ add_{m}(n) flag, {all_b};  // then n is added back",
            f"{ctrl} add_{m}(-v) {cs}, {all_b};",
            f"inv @ fourier_{m} {all_b};",
            f"x {top};",
            f"cx {top}, flag;  // flag is |0> again",
            f"x {top};",
            f"fourier_{m} {all_b};",
            f"{ctrl} add_{m}(v) {cs}, {all_b};",
        ], *note)

title(f"Multiplying modulo {MODULUS}")
w, b = names("w", BITS), names("b", BITS + 1)
all_b, size = ", ".join(b), 2 ** (BITS + 1)
multipliers = [a for a in range(2, MODULUS) if a % 3 and a % 5]
for a in multipliers:
    inverse = pow(a, -1, MODULUS)
    turn = lambda i, k: f"ccadd_mod_{BITS + 1}(2*pi*{k * 2 ** i % MODULUS}/{size}, 2*pi*{MODULUS}/{size}) c, w{i}, {all_b}, flag;"
    note = [f"w -> {a}*w mod {MODULUS}, when c is 1. b and flag start and end in |0>: b becomes {a}*w, they",
            f"are swapped, and the old w is taken away from b with the inverse of {a}, which is {inverse}."]
    gate(f"cmod_mul_{a}_{MODULUS}", [], ["c"] + w + b + ["flag"],
         [f"fourier_{BITS + 1} {all_b};"] + [turn(i, a) for i in range(BITS)]
         + [f"inv @ fourier_{BITS + 1} {all_b};"] + [f"ctrl @ swap c, w{i}, b{i};" for i in range(BITS)]
         + [f"fourier_{BITS + 1} {all_b};"] + [f"inv @ {turn(i, inverse)}" for i in reversed(range(BITS))]
         + [f"inv @ fourier_{BITS + 1} {all_b};"], *note)
for a in multipliers:
    rest = ", ".join(w + b + ["flag"])
    square = a * a % MODULUS
    body = [f"cmod_mul_{a}_{MODULUS} x0, {rest};"] + ([f"cmod_mul_{square}_{MODULUS} x1, {rest};"] if square != 1 else [f"// {a}^2 mod {MODULUS} is 1: x1 changes nothing"])
    gate(f"mod_exp_{a}_{MODULUS}", [], ["x0", "x1"] + w + b + ["flag"], body,
         f"w -> {a}^x * w mod {MODULUS}. {a}^4 mod {MODULUS} is 1, so two bits of x are enough.")

title("Grover's algorithm")
for n in range(2, GROVER + 1):
    q, s = names("q", n), names("s", n)
    note = ["The sign of one value changes. Each sk says bit k of that value: pi if it is 1, 0 if it is 0.",
            "For example `oracle_3(pi, 0, pi) q[0], q[1], q[2];` marks 1 + 4 = 5."] if n == 2 else []
    flip = [f"rx(pi - {s[k]}) {q[k]};" for k in range(n)]
    gate(f"oracle_{n}", s, q, flip + [f"{controls(n - 1)} z {', '.join(q)};"] + [f"rx({s[k]} - pi) {q[k]};" for k in range(n)], *note)
for n in range(2, GROVER + 1):
    q = names("q", n)
    body = [f"{g} {x};" for g in "hx" for x in q] + [f"{controls(n - 1)} z {', '.join(q)};"] + [f"{g} {x};" for g in "xh" for x in q]
    gate(f"diffuser_{n}", [], q, body, *(["Every amplitude is reflected about the average of all of them."] if n == 2 else []))

text = "\n".join(out) + "\n"
if "--check" in sys.argv:
    with open(FILE, encoding="utf-8") as f:
        sys.exit(0 if f.read() == text else "crates/qr2-lang/src/qr2.inc is not what tools/make_qr2_inc.py writes")
with open(FILE, "w", encoding="utf-8") as f:
    f.write(text)
print(f"{len(text.splitlines())} lines")
