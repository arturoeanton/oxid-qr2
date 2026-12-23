"""Builds a Qiskit circuit from OpenQASM 3 that uses loops, constants and subroutines.

Qiskit's own importer (`qiskit.qasm3.loads`) does not read `const`, `int`, `def`
or an index that is a loop variable, all of which are standard. This module reads
the program with the reference parser of OpenQASM (the `openqasm3` package) and
follows the specification: loops are unrolled, constants computed, gates and
subroutines expanded. Nothing of oxid-qr2 is used, so it checks its export.

    ~/.venvs/qiskit/bin/python tools/qasm3_to_qiskit.py program.qasm

What only exists at run time (`while`, `int` variables that change) is refused.
"""
import math, os, re, sys

import openqasm3
from openqasm3 import ast
from qiskit import ClassicalRegister, QuantumCircuit, QuantumRegister
from qiskit.circuit.library import get_standard_gate_name_mapping

GATES = get_standard_gate_name_mapping()
STANDARD = "p x y z h s sdg t tdg sx rx ry rz cx cy cz cp crx cry crz ch swap ccx cswap id".split()
FUNCTIONS = {"sqrt": math.sqrt, "sin": math.sin, "cos": math.cos, "tan": math.tan, "exp": math.exp, "log": math.log, "floor": lambda x: float(math.floor(x)),
             "ceiling": lambda x: float(math.ceil(x)), "arcsin": math.asin, "arccos": math.acos, "arctan": math.atan, "mod": math.fmod, "pow": pow}


class Unsupported(Exception):
    pass


class Builder:
    def __init__(self, text, inputs=None, folder="."):
        self.circuit, self.folder = QuantumCircuit(), folder
        # The values that the exporter leaves next to each `input`.
        self.inputs = {m[1]: float(m[2]) for m in re.finditer(r"^// @qr2 default (\w+) (\S+)$", text, re.M)}
        self.inputs.update(inputs or {})
        self.names = [{"pi": math.pi, "tau": 2 * math.pi, "euler": math.e}]
        self.gates, self.defs = {}, {}
        self.run(openqasm3.parse(text).statements)

    # ── values ──
    def get(self, name):
        for scope in reversed(self.names):
            if name in scope:
                return scope[name]
        raise Unsupported(f"unknown name {name}")

    def value(self, e):
        if isinstance(e, (ast.IntegerLiteral, ast.FloatLiteral, ast.BooleanLiteral)):
            return e.value
        if isinstance(e, ast.Identifier):
            return self.get(e.name)
        if isinstance(e, ast.UnaryExpression):
            v = self.value(e.expression)
            return {"-": lambda: -v, "!": lambda: not v}[e.op.name]()
        if isinstance(e, ast.Cast):
            v = self.value(e.argument)
            return float(v) if isinstance(e.type, (ast.FloatType, ast.AngleType)) else bool(v) if isinstance(e.type, ast.BoolType) else math.trunc(v)
        if isinstance(e, ast.FunctionCall):
            return FUNCTIONS[e.name.name](*map(self.value, e.arguments))
        if isinstance(e, ast.IndexExpression):
            return self.value(e.collection)[self.value(e.index[0])]
        if isinstance(e, ast.BinaryExpression):
            a, op = self.value(e.lhs), e.op.name
            if op in ("&&", "||"):
                return bool(a) and bool(self.value(e.rhs)) if op == "&&" else bool(a) or bool(self.value(e.rhs))
            b = self.value(e.rhs)
            whole = isinstance(a, int) and isinstance(b, int)
            if op == "/" and whole:
                return math.trunc(a / b)      # the quotient of two integers is an integer
            if op == "%" and whole:
                return int(math.fmod(a, b))   # with the sign of the dividend
            return {"+": lambda: a + b, "-": lambda: a - b, "*": lambda: a * b, "/": lambda: a / b, "**": lambda: a**b, "<<": lambda: a << b, ">>": lambda: a >> b,
                    "&": lambda: a & b, "|": lambda: a | b, "^": lambda: a ^ b, "==": lambda: a == b, "!=": lambda: a != b, "<": lambda: a < b, ">": lambda: a > b,
                    "<=": lambda: a <= b, ">=": lambda: a >= b}[op]()
        raise Unsupported(type(e).__name__)

    def turns(self, r):
        step = self.value(r.step) if r.step is not None else 1
        return range(self.value(r.start), self.value(r.end) + (1 if step > 0 else -1), step)

    def bits(self, e):
        """The qubits or bits of an operand; the flag says if it is a whole group."""
        if isinstance(e, ast.Identifier):
            v = self.get(e.name)
            return (list(v), True) if not isinstance(v, tuple) else ([v[0]], False)
        base = list(self.get((e.name if isinstance(e, ast.IndexedIdentifier) else e.collection).name))
        index = (e.indices[0] if isinstance(e, ast.IndexedIdentifier) else e.index)[0]
        if isinstance(index, ast.RangeDefinition):
            return [base[k] for k in self.turns(index)], True
        k = self.value(index)
        if not -len(base) <= k < len(base):
            raise Unsupported(f"index {k} out of range")
        return [base[k]], False

    # ── statements ──
    def run(self, body):
        for s in body:
            getattr(self, "do_" + type(s).__name__, self.unknown)(s)

    def unknown(self, s):
        raise Unsupported(type(s).__name__)

    def block(self, body, **names):
        self.names.append(dict(names))
        self.run(body)
        self.names.pop()

    def do_Include(self, s):
        if s.filename != "stdgates.inc":
            with open(os.path.join(self.folder, s.filename)) as f:
                self.run(openqasm3.parse(f.read()).statements)

    def do_QubitDeclaration(self, s):
        if s.qubit.name in STANDARD or s.qubit.name in self.gates:
            raise Unsupported(f"{s.qubit.name} is the name of a gate")
        r = QuantumRegister(1 if s.size is None else self.value(s.size), s.qubit.name)
        self.circuit.add_register(r)
        self.names[-1][s.qubit.name] = r if s.size is not None else (r[0],)

    def do_ConstantDeclaration(self, s):
        self.declare(s.identifier.name, s.type, self.value(s.init_expression))

    def declare(self, name, kind, v):
        if name in self.names[-1]:
            raise Unsupported(f"{name} is declared twice")
        self.names[-1][name] = float(v) if isinstance(kind, (ast.FloatType, ast.AngleType)) else bool(v) if isinstance(kind, ast.BoolType) else int(v)

    def do_ClassicalDeclaration(self, s):
        if isinstance(s.type, ast.BitType):
            r = ClassicalRegister(1 if s.type.size is None else self.value(s.type.size), s.identifier.name)
            self.circuit.add_register(r)
            self.names[-1][s.identifier.name] = r
        elif isinstance(s.type, ast.ArrayType):
            self.names[-1][s.identifier.name] = [self.value(v) for v in s.init_expression.values]
        else:
            self.declare(s.identifier.name, s.type, self.value(s.init_expression))

    def do_IODeclaration(self, s):
        self.declare(s.identifier.name, s.type, self.inputs[s.identifier.name])

    def do_ForInLoop(self, s):
        for k in self.turns(s.set_declaration):
            self.block(s.block, **{s.identifier.name: k})

    def do_BranchingStatement(self, s):
        test = self.measured(s.condition)
        if test is None:
            return self.block(s.if_block if self.value(s.condition) else s.else_block)
        outer = self.circuit
        def branch(body):
            self.circuit = QuantumCircuit(outer.qubits, outer.clbits, *outer.qregs, *outer.cregs)
            self.block(body)
            done, self.circuit = self.circuit, outer
            return done
        yes, no = branch(s.if_block), branch(s.else_block)
        if len(yes) or len(no):
            outer.if_else(test, yes, no if len(no) else None, outer.qubits, outer.clbits)

    def measured(self, e):
        """`c == 5`, `uint[3](c) == 5`, `c[0] == true` or `c[0]`, on what has been measured."""
        def target(x):
            if isinstance(x, ast.Cast) and isinstance(x.type, (ast.IntType, ast.UintType)):
                x = x.argument
            if isinstance(x, ast.Identifier) and isinstance(self.get(x.name), ClassicalRegister):
                return self.get(x.name)
            if isinstance(x, ast.IndexExpression) and isinstance(x.collection, ast.Identifier) and isinstance(self.get(x.collection.name), ClassicalRegister):
                return self.bits(x)[0][0]
        if isinstance(e, ast.BinaryExpression) and e.op.name == "==" and target(e.lhs) is not None:
            return target(e.lhs), int(self.value(e.rhs))
        return (target(e), 1) if target(e) is not None else None

    def do_QuantumMeasurementStatement(self, s):
        (q, _), (c, _) = self.bits(s.measure.qubit), self.bits(s.target)
        if len(q) != len(c):
            raise Unsupported("a measurement of different sizes")
        self.circuit.measure(q, c)

    def do_QuantumReset(self, s):
        self.circuit.reset(self.bits(s.qubits)[0])

    def do_QuantumGateDefinition(self, s):
        self.gates[s.name.name] = s

    def do_SubroutineDefinition(self, s):
        self.defs[s.name.name] = s

    def do_ExpressionStatement(self, s):
        call = s.expression
        d = self.defs[call.name.name]
        names = {}
        for formal, actual in zip(d.arguments, call.arguments):
            if isinstance(formal, ast.QuantumArgument):
                qubits, group = self.bits(actual)
                size = None if formal.size is None else self.value(formal.size)
                if (size or 1) != len(qubits) or (size is None and group):
                    raise Unsupported("an argument of another size")
                names[formal.name.name] = qubits if size is not None else (qubits[0],)
            else:
                v = self.value(actual)
                names[formal.name.name] = float(v) if isinstance(formal.type, ast.FloatType) else int(v)
        self.block(d.body, **names)

    def do_QuantumPhase(self, s):
        self.apply("gphase", [self.value(s.argument)], [self.bits(q) for q in s.qubits], s.modifiers)

    def do_QuantumGate(self, s):
        self.apply(s.name.name, [self.value(a) for a in s.arguments], [self.bits(q) for q in s.qubits], s.modifiers)

    def apply(self, name, params, operands, modifiers):
        inverse, controls = False, 0
        for m in modifiers:
            kind = m.modifier.name
            if kind == "inv":
                inverse = not inverse
            elif kind == "ctrl":
                controls += 1 if m.argument is None else self.value(m.argument)
            else:
                raise Unsupported(kind)
        groups = {len(q) for q, group in operands if group}
        if len(groups) > 1:
            raise Unsupported("registers of different sizes in a gate")
        for k in range(groups.pop() if groups else 1):
            qubits = [q[k] if group else q[0] for q, group in operands]
            if len(set(qubits)) != len(qubits):
                raise Unsupported("a qubit twice in the same gate")
            self.one(name, params, qubits, controls, inverse)

    def one(self, name, params, qubits, controls, inverse):
        """A gate on its qubits, with its first `controls` as controls."""
        if name in self.gates:
            d = self.gates[name]
            if len(d.qubits) != len(qubits) - controls or len(d.arguments) != len(params):
                raise Unsupported(f"{name} with other operands")
            # A gate sees the constants, its angles and its qubits. Its controls reach
            # every gate inside, and its inverse goes backwards.
            names = dict(zip((a.name for a in d.arguments), params))
            names.update({q.name: (x,) for q, x in zip(d.qubits, qubits[controls:])})
            self.names.append(names)
            for s in reversed(d.body) if inverse else d.body:
                extra = [([c], False) for c in qubits[:controls]]
                mods = list(s.modifiers)
                if controls:
                    mods.insert(0, ast.QuantumGateModifier(ast.GateModifierName.ctrl, ast.IntegerLiteral(controls)))
                if inverse:
                    mods.append(ast.QuantumGateModifier(ast.GateModifierName.inv, None))
                own = [self.value(s.argument)] if isinstance(s, ast.QuantumPhase) else [self.value(a) for a in s.arguments]
                self.apply("gphase" if isinstance(s, ast.QuantumPhase) else s.name.name, own, extra + [self.bits(q) for q in s.qubits], mods)
            self.names.pop()
            return
        if name == "gphase":
            angle = -params[0] if inverse else params[0]
            if controls:
                self.one("p", [angle], qubits, controls - 1, False)
            else:
                self.circuit.global_phase += angle
            return
        if name != "U" and name not in STANDARD:
            raise Unsupported(f"unknown gate {name}")
        gate = type(GATES["u" if name == "U" else name])(*params)
        gate = gate.inverse() if inverse else gate
        self.circuit.append(gate.control(controls) if controls else gate, qubits)


def load(text, inputs=None, folder="."):
    return Builder(text, inputs, folder).circuit


if __name__ == "__main__":
    path = sys.argv[1]
    print(load(open(path).read(), folder=os.path.dirname(path) or ".").draw(fold=140))
