# oxid-qr2

> 🇬🇧 [Read in English](README.md)

**oxid-qr2** es un laboratorio de computación cuántica en un solo binario de Rust: un lenguaje de circuitos pequeño, varios backends de simulación y un IDE web que muestra los qubits en vivo mientras corre tu programa. Está pensado para aprender y experimentar: escribís un circuito, lo recorrés paso a paso y ves ocurrir la superposición, el entrelazamiento y la medición.

No hay Node, ni npm, ni bundler: el IDE es HTML, CSS y JavaScript puros embebidos en el ejecutable, y toda la lógica cuántica vive en Rust.

Este proyecto fue hecho con [Claude Code](https://claude.com/claude-code).

## Qué hace

- **Un lenguaje propio, `.qr2`** — registros, compuertas, modificadores `ctrl` / `inv`, bloques `compute … action … uncompute`, bucles resueltos al compilar, parámetros, breakpoints con mensaje y aritmética modular para el algoritmo de Shor.
- **OpenQASM de entrada y de salida** — abre directamente archivos OpenQASM 2.0 y 3.x, y exporta cualquier programa a OpenQASM 3 estándar para llevarlo a Qiskit, Cirq o Braket.
- **Siete backends de simulación** detrás de una misma interfaz, seleccionables en vivo desde el IDE.
- **Un IDE web** con editor, esferas de Bloch en vivo, espectro de amplitudes, histograma de mediciones, bitácora y un panel de ajuste del motor. Los paneles se pueden colapsar, mover, redimensionar y maximizar.
- **Formularios declarados por el programa** — un `.qr2` puede traer su propio panel HTML, que corre aislado en un iframe con sandbox y habla con el IDE por un pequeño puente de mensajes.
- **Tus propios proyectos** — crear, copiar, archivar y eliminar proyectos (un programa más sus formularios) desde el IDE. Se guardan en el navegador.
- **Trece lecciones guiadas**, desde un solo qubit hasta el algoritmo de Shor y la criptografía post-cuántica.

## Inicio rápido

Hace falta un toolchain estable y reciente de [Rust](https://rustup.rs).

```bash
cargo build --release
./target/release/oxid-qr2d
```

Después abrí <http://localhost:9000>. Con `--port N` se elige otro puerto.

Se desarrolla y se prueba en macOS con Apple Silicon. El backend Metal sólo existe en macOS; los demás backends son Rust portable.

## Un primer programa

```
qreg q[2];
creg c[2];

h q[0];                 // superposición
cnot q[0], q[1];        // entrelazamiento: un par de Bell
breakpoint "Los dos qubits ya están correlacionados.";
measure q -> c;
```

El qubit 0 es el bit menos significativo.

## Backends

| Backend | Qué es | Para qué sirve |
|---|---|---|
| CPU SoA (`exact`) | Vector de estado completo, multihilo | El predeterminado; exacto hasta unos 30 qubits |
| Metal (`metal`) | Vector de estado en la GPU, sin copias | Vectores de estado grandes en Apple Silicon |
| Block-FP16 (`fp16`) | Vector de estado comprimido | Cambiar un poco de fidelidad por memoria |
| Hybrid Oracle (`hybrid`) | La multiplicación modular como una sola operación | El algoritmo de Shor sin qubits ancilla |
| MPS (`mps`) | Estado de producto de matrices | Muchos qubits con entrelazamiento limitado |
| CAMPS (`camps`) | MPS que absorbe las compuertas Clifford en un tableau | Circuitos con muchas Clifford y pocas compuertas de otro tipo |
| Clifford (`clifford`) | Tableau de estabilizadores | Cientos de qubits, sólo compuertas Clifford |

El compilador fusiona compuertas en bloques de hasta cuatro qubits y las aplica en tiles del tamaño de la caché. El nivel de fusión, el tamaño del tile, la dimensión de enlace del MPS y un tope de RAM se pueden cambiar desde el IDE mientras trabajás.

## Línea de comandos

```bash
# Ejecutar un programa e imprimir el resultado en JSON
oxid-qr2d run programa.qr2 --shots 1000

# Traducir un programa a OpenQASM 3
oxid-qr2d export programa.qr2 > programa.qasm
```

Los dos comandos aceptan archivos `.qr2` y OpenQASM. Opciones: `--param nombre=valor`, `--backend nombre`, `--seed N`, `--shots K`, `--amplitudes`.

## Compatibilidad con OpenQASM

Soportado al importar: `qubit` / `bit` / `qreg` / `creg`, la biblioteca estándar de compuertas (`stdgates.inc` y `qelib1.inc`), `gate`s definidas por el usuario, los modificadores `ctrl`, `negctrl`, `inv` y `pow`, bucles `for`, `if` sobre bits medidos, `measure`, `reset`, `barrier`, parámetros `input` y expresiones constantes.

Las extensiones del IDE se escriben como comentarios, así que las demás herramientas las saltean:

```
// @qr2 breakpoint "mensaje"
// @qr2 ui nombre "archivo.html"
// @qr2 default theta 1.5
```

Todavía no soportado: `while`, `def`, `defcal`, `delay`, `switch`, arrays y asignación clásica en tiempo de ejecución. Dan un error claro con línea y columna. El motivo es que hoy el circuito entero se resuelve al compilar; ver la hoja de ruta.

La interoperabilidad se comprueba contra Qiskit: los programas exportados dan el mismo estado en Qiskit, y los circuitos generados por Qiskit dan el mismo estado acá. El script es `tools/validar_con_qiskit.py` y necesita `qiskit`, `qiskit-aer` y `qiskit-qasm3-import`.

## Lecciones

1. Superposición y fase
2. Pares de Bell y colapso
3. Teleportación cuántica
4. La búsqueda de Grover
5. La transformada cuántica de Fourier
6. Sesenta qubits con MPS, y doscientos con el backend Clifford
7. El algoritmo de Shor sobre N = 15 con compuertas puras
8. Un primer formulario
9. Un cracker de RSA para claves chicas
10. Criptografía post-cuántica: qué haría falta de verdad para romper RSA-2048
11. La bóveda: factorizar claves RSA de hasta 26 bits
12. OpenQASM como idioma común

Los textos de las lecciones y los comentarios del código fuente están en español. El IDE está en inglés.

## Sobre romper RSA

Las lecciones factorizan claves RSA de hasta 26 bits en un simulador. Es un ejercicio didáctico, no un ataque. RSA-2048 no está roto: las estimaciones publicadas piden aproximadamente entre un millón y veinte millones de qubits físicos con corrección de errores, muy lejos de cualquier máquina que exista. La lección 10 explica los números.

## Estructura del proyecto

| Ruta | Contenido |
|---|---|
| `crates/qr2-lang` | Lexer, parser, elaboración, lowering, fusión de compuertas, importación y exportación de OpenQASM |
| `crates/qr2-engine` | Los backends de simulación y la máquina virtual |
| `crates/qr2-crypto` | Post-procesamiento de Shor, utilidades de RSA y estimaciones de recursos |
| `crates/oxid-qr2d` | El servidor, la línea de comandos y las lecciones |
| `static/` | El IDE web |
| `tools/` | Validación cruzada contra Qiskit |

## Tests

```bash
cargo test --workspace
```

## Hoja de ruta

**Próxima fase — un lenguaje más grande.** Soportar las construcciones que hoy se rechazan: `while`, `def`, `defcal`, `delay`, `switch`, arrays y asignación clásica en tiempo de ejecución. Implica pasar de un circuito resuelto por completo al compilar a uno con control de flujo real en tiempo de ejecución.

**Después — modelos de ruido.** Errores de despolarización, de amortiguamiento de amplitud y de lectura, para que las simulaciones se parezcan a los dispositivos reales.

**Mucho más adelante — hardware real.** Enviar programas a computadoras cuánticas de verdad. Hasta entonces, el puente es la exportación a OpenQASM.

## Licencia

MIT. Ver [LICENSE](LICENSE).
