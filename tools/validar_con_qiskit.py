#!/usr/bin/env python3
"""Contrasta oxid-qr2 contra Qiskit (simulador de referencia, open source).

Dos direcciones:

  1. oxid-qr2 → OpenQASM 3 → Qiskit: lo que exportamos lo entiende otra
     herramienta y da el mismo estado / las mismas estadísticas de medición.
  2. Qiskit → OpenQASM 2 y 3 → oxid-qr2: circuitos aleatorios generados por
     Qiskit dan en nuestro motor el mismo vector de estado.

Uso (desde la raíz del repo, con el binario release ya compilado):

    python3 -m venv .venv && .venv/bin/pip install qiskit qiskit-aer qiskit-qasm3-import
    cargo build --release
    .venv/bin/python tools/validar_con_qiskit.py
"""
import json, math, os, subprocess, sys, tempfile, warnings

warnings.filterwarnings("ignore")
import numpy as np
from qiskit import qasm2, qasm3, transpile
from qiskit.circuit.random import random_circuit
from qiskit.quantum_info import Statevector
from qiskit_aer import AerSimulator

RAIZ = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.environ.get("OXID_QR2D", os.path.join(RAIZ, "target", "release", "oxid-qr2d"))
LECCIONES = os.path.join(RAIZ, "crates", "oxid-qr2d", "examples_qr2")
TMP = tempfile.mkdtemp(prefix="oxid-qr2-")
fallas = 0


def oxid(*args):
    r = subprocess.run([BIN, *args], capture_output=True, text=True)
    if r.returncode != 0:
        raise RuntimeError(r.stderr.strip())
    return r.stdout


def archivo(nombre, texto):
    ruta = os.path.join(TMP, nombre)
    with open(ruta, "w") as f:
        f.write(texto)
    return ruta


def estado_oxid(ruta):
    return np.array([complex(re, im) for re, im in json.loads(oxid("run", ruta, "--amplitudes"))["amplitudes"]])


def fidelidad(a, b):
    return abs(np.vdot(a, b)) ** 2


def informe(ok, titulo, detalle):
    global fallas
    fallas += not ok
    print(f"  {'✔' if ok else '✗'} {titulo}: {detalle}")


# ── 1a. Exportar circuitos unitarios y comparar el estado ────────────────
print("1 · oxid-qr2 → OpenQASM 3 → Qiskit")
UNITARIOS = {
    "qft_y_controles": "qreg q[5]; h q; rz(0.3) q[1]; qft q; ctrl(q[0], q[1], q[2]) x q[3]; aqft(2) q[1..5];"
                       " ctrl(q[4]) swap q[1], q[2]; inv { sx q[3]; u(0.2, 1.4, -0.6) q[2]; } ctrl(q[1]) { u(1.0, 0.3, 0.8) q[2]; gphase(0.7) q[2]; }",
    "grover_3_qubits": "qreg q[3]; h q; for i in 0..2 { ctrl(q[0], q[1]) z q[2]; h q; x q; ctrl(q[0], q[1]) z q[2]; x q; h q; }",
    "aritmetica_modular": "qreg w[4]; qreg c[2]; h c; x w[0]; ctrl(c[0]) mod_mul(7, 15) w; ctrl(c[1]) mod_mul(4, 15) w; iqft c;",
}
for nombre, fuente in UNITARIOS.items():
    ruta = archivo(nombre + ".qr2", fuente)
    texto = oxid("export", ruta)
    circuito = qasm3.loads(texto)
    f = fidelidad(estado_oxid(ruta), Statevector(circuito).data)
    informe(f > 1 - 1e-6, nombre, f"{circuito.num_qubits} qubits, {len(circuito.data)} compuertas, fidelidad {f:.9f}")


# ── 1b. Exportar lecciones con mediciones y comparar histogramas ─────────
def histograma_qiskit(texto, shots):
    circuito = qasm3.loads(texto)
    sim = AerSimulator(method="statevector")
    cuentas = sim.run(transpile(circuito, sim), shots=shots, seed_simulator=7).result().get_counts()
    # Clave de Qiskit: registros separados por espacio, el último declarado a la izquierda.
    regs = list(circuito.cregs)
    salida = {}
    for clave, n in cuentas.items():
        partes = clave.split()[::-1]
        valores = tuple(int(p, 2) for p in partes)
        salida[valores] = salida.get(valores, 0) + n
    return [r.name for r in regs], salida


def histograma_oxid(ruta, shots):
    r = json.loads(oxid("run", ruta, "--shots", str(shots)))
    nombres = [l["name"] for l in r["layout"]]
    salida = {}
    for clave, n in r["counts"].items():
        bits = int(clave)
        valores = tuple((bits >> l["start"]) & ((1 << l["size"]) - 1) for l in r["layout"])
        salida[valores] = salida.get(valores, 0) + n
    return nombres, salida


for leccion, SHOTS in [("02_bell_y_colapso_fantasmal", 4000), ("03_teleportacion_cuantica", 4000), ("04_grover_busqueda_oraculo", 4000), ("07_shor_n15_compuertas_puras", 600)]:
    ruta = os.path.join(LECCIONES, leccion + ".es.qr2")
    # Los breakpoints viajan como comentarios `// @qr2 …`: Qiskit los saltea solo.
    texto = oxid("export", ruta)
    exportado = archivo(leccion + ".qasm", texto)
    try:
        nq, hq = histograma_qiskit(texto, SHOTS)
        no, ho = histograma_oxid(exportado, SHOTS)
        assert nq == no, (nq, no)
        distancia = 0.5 * sum(abs(hq.get(k, 0) - ho.get(k, 0)) for k in set(hq) | set(ho)) / SHOTS
        # Ruido estadístico esperado ~ sqrt(resultados / shots).
        tolerancia = 2.5 * math.sqrt(max(len(hq), len(ho)) / SHOTS)
        informe(distancia < tolerancia, leccion, f"{len(ho)} resultados distintos, distancia de variación total {distancia:.3f} (tolerancia {tolerancia:.3f})")
    except Exception as e:
        informe(False, leccion, f"{type(e).__name__}: {e}")

# ── 1c. Una lección escrita en OpenQASM, cargada por Qiskit SIN tocarla ───
try:
    fuente = open(os.path.join(LECCIONES, "12_openqasm_idioma_comun.es.qasm")).read()
    c = qasm3.loads(fuente)
    c = c.assign_parameters({c.parameters[0]: 1.2})
    sim = AerSimulator()
    cuentas = sim.run(transpile(c, sim), shots=1000, seed_simulator=3).result().get_counts()
    ok_siempre_cero = all(clave.split()[0] == "0" for clave in cuentas)
    informe(ok_siempre_cero, "12_openqasm_idioma_comun.qasm tal cual", f"Qiskit la carga con sus directivas `// @qr2`; ok = 0 en las 1000 corridas ({len(cuentas)} valores de m)")
except Exception as e:
    informe(False, "12_openqasm_idioma_comun.qasm tal cual", f"{type(e).__name__}: {e}")

# ── 2a. Todas las compuertas de qelib1.inc, una por una ───────────────────
print("2 · Qiskit → OpenQASM → oxid-qr2")
QELIB1 = """OPENQASM 2.0;
include "qelib1.inc";
qreg q[5];
h q; u3(0.3,0.7,-1.1) q[0]; u2(0.4,0.9) q[1]; u1(0.25) q[2]; u(0.5,0.1,0.2) q[3]; p(0.6) q[4]; id q[0];
x q[1]; y q[2]; z q[3]; s q[4]; sdg q[0]; t q[1]; tdg q[2]; rx(0.3) q[3]; ry(0.4) q[4]; rz(0.5) q[0]; sx q[1]; sxdg q[2];
cx q[0],q[1]; cz q[1],q[2]; cy q[2],q[3]; swap q[3],q[4]; ch q[4],q[0]; ccx q[0],q[1],q[2]; cswap q[2],q[3],q[4];
crx(0.7) q[0],q[2]; cry(0.8) q[1],q[3]; crz(0.9) q[2],q[4]; cu1(1.0) q[3],q[0]; cp(1.1) q[4],q[1]; cu3(1.2,0.3,0.4) q[0],q[3];
csx q[1],q[4]; cu(0.5,0.6,0.7,0.8) q[2],q[0]; rxx(0.35) q[3],q[1]; rzz(0.45) q[4],q[2];
rccx q[0],q[1],q[2]; rc3x q[1],q[2],q[3],q[4]; c3x q[2],q[3],q[4],q[0]; c3sqrtx q[3],q[4],q[0],q[1]; c4x q[4],q[0],q[1],q[2],q[3];
"""
f = fidelidad(estado_oxid(archivo("qelib1.qasm", QELIB1)), Statevector(qasm2.loads(QELIB1, include_path=qasm2.LEGACY_INCLUDE_PATH, custom_instructions=qasm2.LEGACY_CUSTOM_INSTRUCTIONS)).data)
informe(f > 1 - 1e-6, "qelib1.inc completa (42 compuertas)", f"fidelidad {f:.9f}")

# ── 2b. Circuitos aleatorios de Qiskit, importados por nosotros ───────────
for formato, volcar in [("OpenQASM 2", qasm2.dumps), ("OpenQASM 3", qasm3.dumps)]:
    peor, total, errores = 1.0, 0, []
    for semilla in range(40):
        circuito = random_circuit(2 + semilla % 5, 3 + semilla % 6, max_operands=3, seed=semilla)
        try:
            texto = volcar(circuito)
            ruta = archivo(f"aleatorio_{semilla}.qasm", texto)
            peor = min(peor, fidelidad(estado_oxid(ruta), Statevector(circuito).data))
            total += 1
        except Exception as e:
            errores.append(f"semilla {semilla}: {str(e).splitlines()[-1][:150]}")
    informe(not errores and peor > 1 - 1e-6, formato, f"{total}/40 circuitos aleatorios, peor fidelidad {peor:.9f}")
    for e in errores[:6]:
        print("      ", e)

print("\nTodo coincide con Qiskit." if not fallas else f"\n{fallas} comprobación(es) fallaron.")
sys.exit(1 if fallas else 0)
