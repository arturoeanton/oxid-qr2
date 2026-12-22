# oxid-qr2

[![CI](https://github.com/arturoeanton/oxid-qr2/actions/workflows/ci.yml/badge.svg)](https://github.com/arturoeanton/oxid-qr2/actions/workflows/ci.yml)

> 🇬🇧 [Read in English](README.md) · 📘 [Tutorial del IDE paso a paso (en inglés)](TUTORIAL.md)

![El IDE de oxid-qr2 en pausa en medio de la lección de teleportación](docs/img/03-step-back.png)

**oxid-qr2** es un laboratorio de computación cuántica en un solo binario de Rust: un lenguaje de circuitos pequeño, varios backends de simulación y un IDE web que muestra los qubits en vivo mientras corre tu programa. Está pensado para aprender y experimentar: escribís un circuito, lo recorrés paso a paso y ves ocurrir la superposición, el entrelazamiento y la medición.

No hay Node, ni npm, ni bundler: el IDE es HTML, CSS y JavaScript puros embebidos en el ejecutable, y toda la lógica cuántica vive en Rust.

Este proyecto fue hecho con [Claude Code](https://claude.com/claude-code).

## Qué hace

- **Un lenguaje propio, `.qr2`** — registros, compuertas, modificadores `ctrl` / `inv`, bloques `compute … action … uncompute`, parámetros, breakpoints con mensaje y aritmética modular para el algoritmo de Shor.
- **Control de flujo en ejecución** — `while`, `if / else` y `switch` que dependen del resultado de las mediciones, variables enteras y arreglos, asignación y subrutinas `def`.
- **OpenQASM de entrada y de salida** — abre directamente archivos OpenQASM 2.0 y 3.x, y exporta cualquier programa a OpenQASM 3 estándar para llevarlo a Qiskit, Cirq o Braket.
- **Siete backends de simulación** detrás de una misma interfaz, seleccionables en vivo desde el IDE.
- **Un IDE web** con editor, esferas de Bloch en vivo, un diagrama del circuito que sigue la ejecución, espectro de amplitudes, histograma de mediciones y bitácora. La vista Learn muestra sólo lo esencial y la vista Lab muestra todo; los ajustes del motor están en un cajón lateral, una paleta de comandos (Ctrl+K) llega a cualquier acción, y una ayuda integrada (F1) explica los controles y el lenguaje. Los paneles se pueden colapsar, mover, redimensionar y maximizar.
- **Se puede usar con el teclado y con lector de pantalla** — cada control tiene nombre, los diálogos retienen el foco y lo devuelven, los dibujos de los qubits y del circuito llevan una descripción en texto que sigue al programa, los errores de compilación se anuncian, y el texto cumple el contraste AA de WCAG.
- **Se adapta a la ventana que tengas** — de un monitor ancho a una laptop de 1024 píxeles sin desplazarse, y en una tablet o un teléfono como una sola columna con los qubits primero y los controles de ejecución siempre a la vista.
- **Siempre dice qué está pasando** — marcadores mientras algo carga, una explicación y un próximo paso cuando una lista está vacía o un pedido falla, una línea de progreso durante una corrida larga, y un aviso (con reconexión automática) si el simulador se detiene.
- **Un depurador que va hacia atrás** — deshacer una sentencia o volver al breakpoint anterior, en todos los backends. Las mediciones conservan el resultado que tuvieron.
- **Un modelo de ruido** — errores de despolarización después de las compuertas y errores de lectura, sorteados corrida por corrida, para ver por qué hace falta la corrección de errores.
- **Un estimador de recursos** — cuántas compuertas T tiene un programa y, a grandes rasgos, qué máquina tolerante a fallos necesitaría.
- **Formularios declarados por el programa** — un `.qr2` puede traer su propio panel HTML, que corre aislado en un iframe con sandbox y habla con el IDE por un pequeño puente de mensajes.
- **Tus propios proyectos** — crear, copiar, archivar y eliminar proyectos (un programa más sus formularios) desde el IDE. Se guardan en el navegador.
- **Veinticuatro lecciones guiadas**, desde un solo qubit hasta el algoritmo de Shor, corrección de errores, química (VQE), optimización (QAOA), distribución cuántica de claves y criptografía post-cuántica (LWE, ML-KEM, firmas con hash).
- **Hardware real.** Conectá una cuenta de IBM Quantum Platform desde el IDE, enviá el programa abierto a una computadora cuántica de verdad y compará su respuesta con la simulación ideal.
- **Muchas corridas al precio de una.** Si todas las mediciones están al final, miles de corridas se muestrean de una sola simulación. Los circuitos de Clifford con ruido, como los códigos de corrección de errores, corren un millón de veces en unas decenas de milisegundos con marcos de Pauli. El resto se reparte entre todos los núcleos.

## Inicio rápido

Hace falta un toolchain estable y reciente de [Rust](https://rustup.rs).

```bash
cargo build --release
./target/release/oxid-qr2d
```

Después abrí <http://localhost:9000>. Con `--port N` se elige otro puerto.

¿Primera vez en el IDE? El [tutorial](TUTORIAL.md) lo recorre con capturas de pantalla (está en inglés).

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

Un programa también puede decidir qué hacer mientras corre. Éste repite hasta que una medición da 1 y cuenta los intentos:

```
qreg q[1];
creg c[1];
int attempts = 0;

while (c[0] == 0) {
  h q[0];
  measure_reset q[0] -> c[0];
  attempts = attempts + 1;
}
```

## Backends

| Backend | Qué es | Para qué sirve |
|---|---|---|
| CPU SoA (`exact`) | Vector de estado completo, multihilo | El predeterminado; exacto hasta unos 30 qubits |
| Metal (`metal`) | Vector de estado en la GPU, sin copias | Experimental. En la máquina que medimos es más lento que CPU SoA en todos los tamaños de 12 a 28 qubits (ver [BENCHMARKS.md](BENCHMARKS.md)); se mantiene para comparar y para seguir mejorándolo |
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

# Ejecutarlo con ruido: 1 % por compuerta de un qubit, 2 % por compuerta de dos qubits, 0,5 % de lectura
oxid-qr2d run programa.qr2 --shots 1000 --noise 0.01,0.02,0.005

# 100.000 corridas cuestan una simulación si todas las mediciones están al final;
# con ruido o mediciones intermedias se reparten entre todos los núcleos
oxid-qr2d run programa.qr2 --shots 100000

# Traducir un programa a OpenQASM 3
oxid-qr2d export programa.qr2 > programa.qasm

# Estimar la máquina tolerante a fallos que necesitaría el programa
oxid-qr2d estimate programa.qr2 --error-rate 1e-3 --budget 1e-2
```

Todos los comandos aceptan archivos `.qr2` y OpenQASM. Opciones: `--param nombre=valor`, `--backend nombre`, `--seed N`, `--shots K`, `--amplitudes`, `--noise P1,P2,LECTURA`, `--timing`, `--fusion off|1q|2q|4q`, `--threads N`, `--error-rate P`, `--budget E`.

## Referencia del lenguaje en una página

| Construcción | Ejemplo |
|---|---|
| Registros | `qreg q[3];` `creg c[3];` |
| Compuertas | `h q[0];` `rx(pi/4) q[1];` `cnot q[0], q[1];` `id q[0];` |
| Modificadores | `ctrl(q[0]) x q[1];` `inv { … }` `compute { … } action { … } uncompute;` |
| Medición | `measure q -> c;` `measure_reset q[0] -> c[0];` |
| Constantes y parámetros | `let n = 4;` `let xs = [1, 2, 3];` `param theta = 0.5;` |
| Bucle resuelto al compilar | `for i in 0..n { h q[i]; }` |
| Variables de ejecución | `int k = 0;` `int a[4];` `k = k + 1;` `a[k] = c;` |
| Control de flujo en ejecución | `while (cond) { … }` `if (cond) { … } else { … }` `switch (x) { case 0, 1 { … } default { … } }` |
| Subrutinas | `def pair(theta) a, b { ry(theta) a; cnot a, b; }` y después `pair(0.3) q[0], q[1];` |
| Depuración | `breakpoint "mensaje";` |
| Formularios | `ui panel = html "panel.html";` |

Una condición que se conoce al compilar se resuelve al compilar. Una condición que depende de una medición o de un `int` se convierte en un salto en ejecución. Las variables de ejecución son enteros de 64 bits. Las subrutinas se expanden donde se las llama, así que no pueden ser recursivas ni devuelven valores. El control de flujo en ejecución no puede aparecer dentro de `ctrl`, `inv` ni `compute`.

Un nombre mal escrito recibe una sugerencia: `cnto` → «¿quisiste decir `cnot`?». Vale para compuertas, sentencias, funciones, registros, constantes y tus propias subrutinas, y conoce los nombres que la gente trae de otras herramientas (`hadamard` → `h`, `not` → `x`, `u3` → `u`). Los mensajes del compilador están en español por ahora.

## Depurar, también hacia atrás

`⏭` ejecuta una sentencia y `⏩` corre hasta el próximo breakpoint. `⏮` deshace la última sentencia y `⏪` vuelve al breakpoint anterior. Ir hacia atrás funciona repitiendo la corrida desde el comienzo con los mismos resultados de medición, así que es exacto en todos los backends, incluidos los aproximados, y no cuesta memoria. Un click sobre un qubit lo mide a mano; ese colapso también se recuerda.

## Ruido

El recuadro `Noise model` de los ajustes del motor (el botón `⚙`) tiene tres números: la probabilidad de error después de una compuerta de un qubit, después de una compuerta de dos o más qubits, y al leer una medición. Un error de compuerta aplica un X, Y o Z al azar sobre el qubit (ruido de despolarización). El simulador no guarda una matriz de densidad: sortea los errores, un conjunto distinto en cada corrida, así que los resultados tienen sentido como promedio de muchas corridas. Cada compuerta que escribiste sigue siendo un lugar donde puede ocurrir un error, así que el compilador no fusiona compuertas mientras hay ruido. El motor igual las ejecuta por lotes: sortea los errores compuerta por compuerta y sólo corta un lote en la compuerta a la que le tocó uno, lo que da exactamente la misma corrida que ir de a una (un test lo verifica con 200 semillas). En un circuito de 20 qubits eso hizo las corridas con ruido alrededor de 1,5× más rápidas; fusionar en matrices de dos qubits con ruido todavía no se hace. El amortiguamiento de amplitud todavía no se modela.

## Muchas corridas

Un formulario puede pedir miles de corridas con `qr2.shots(n)`, y la línea de comandos con `--shots n`. Hay tres estrategias, que se eligen solas:

- **Muestreo.** Si el programa no tiene ruido y todas sus mediciones están al final, se simula una vez y los resultados se sortean del estado final.
- **Marcos de Pauli.** Con el backend `clifford`, si el programa no toma decisiones en ejecución, se simula una vez sobre el tableau como referencia. Con ruido de Pauli, cualquier otra corrida difiere de ésa en un operador de Pauli, que necesita sólo dos bits por qubit. Así entran 64 corridas en una palabra de máquina y cada compuerta cuesta un XOR por palabra. Se permiten mediciones intermedias, `measure_reset` y correcciones de Pauli como `if (c == 1) x q;`; `while`, `switch` y asignaciones, no.
- **Trayectorias.** Si no, cada corrida es distinta de verdad (ruido, mediciones intermedias, decisiones en ejecución), y las corridas se reparten entre todos los núcleos del procesador.

Las tres dan la misma estadística que repetir el programa de a una corrida. Los tests comparan los marcos de Pauli con el simulador de vector de estado en 24 circuitos al azar con ruido, mediciones intermedias y correcciones, y con la fórmula exacta de errores de despolarización repetidos. En un Apple M4, un código de repetición de distancia 9 (17 qubits, tres rondas de medición del síndrome, ruido en cada compuerta y en la lectura) corrió 100.000 veces en 3 ms con marcos de Pauli, contra 672 ms con un tableau por corrida y unos ocho minutos sobre el vector de estado. Un millón de corridas tardó 21 ms.

## Correr en una computadora cuántica de verdad

El botón `IBM` abre un diálogo que conecta el IDE con [IBM Quantum Platform](https://quantum.cloud.ibm.com). Pegás una clave de API y el CRN de tu instancia, elegís un dispositivo y apretás **Run**. Cuando el trabajo termina, el diálogo muestra los resultados del dispositivo al lado de la simulación ideal del mismo programa, con un número que dice cuánto coinciden.

Antes de enviar, el programa se traduce a lo que el dispositivo sabe hacer de verdad: `rz`, `sx`, `x` y `cz` entre qubits vecinos. El traductor ubica los qubits sobre una fila de qubits físicos conectados y agrega swaps cuando dos qubits lejanos tienen que interactuar. La fila se elige con la última calibración del dispositivo: entre todas las filas del largo necesario toma la de menor error total de dos qubits y de lectura, y nunca usa un acoplamiento o un qubit que la calibración informa como roto. El diálogo muestra cómo quedan los qubits elegidos frente a la mediana del chip. Mantiene baja la cuenta de compuertas de dos qubits con unas pocas reglas baratas: los qubits que interactúan se sientan juntos, un `swap` no cuesta nada (los dos qubits sólo intercambian nombre), las compuertas de un qubit seguidas se vuelven una sola secuencia de pulsos, y dos `cz` iguales seguidas se anulan. Sigue siendo mucho más simple que un transpilador de producción, así que los circuitos profundos vuelven con más ruido que con uno. El diálogo muestra el costo (compuertas de dos qubits, capas, swaps) y el circuito nativo antes de confirmar. Los tests comparan la traducción contra el simulador en programas fijos y en 60 circuitos al azar (mismo estado final), y en chips de formas incómodas: anillos, estrellas, grillas, islas separadas, acoplamientos repetidos o mal formados.

**Simulate here first** corre ese mismo circuito nativo en tu computadora con las tasas de error que publica el dispositivo, sin gastar tiempo de IBM. Cada trabajo enviado al dispositivo lleva también esta predicción local, así que los resultados muestran tres series por cada salida: el dispositivo real, tu computadora con el ruido del dispositivo, y la simulación ideal. El modelo local se arma con la calibración de los qubits exactos que va a usar el circuito: el error de cada `cz` y de cada pulso, las dos probabilidades de error de lectura de cada qubit, y la pérdida de estado (T1, T2) mientras un qubit espera otra compuerta o la medición. Deja afuera la interferencia entre vecinos y trata todo error como un volteo al azar, así que sigue siendo algo optimista: en nuestras pruebas sobre un dispositivo Heron predijo 99,1 % de coincidencia para un par de Bell que volvió con 97,5 %, y 94,9 % para un estado GHZ de cinco qubits que volvió con 88,8 %.

Para tener en cuenta:

- **La clave de API queda en tu computadora.** Se verifica con IBM y se guarda en `~/.config/oxid-qr2/ibm.json`, legible sólo por tu usuario. Nunca se escribe en la carpeta del proyecto, nunca queda en el navegador y nunca se vuelve a mostrar. **Disconnect** borra el archivo.
- **Las corridas gastan tu tiempo de cómputo de IBM.** El plan gratuito da diez minutos por mes; el diálogo muestra cuánto se usó.
- **Sólo IBM recibe datos:** el circuito traducido y la cantidad de corridas. Ni el código fuente ni los comentarios.
- **Los errores se explican.** Cuando IBM rechaza un trabajo o falla, el diálogo dice qué pasó y qué hacer (sin tiempo de dispositivo, dispositivo reservado, clave revocada, demasiados pedidos…) en vez de un código crudo. Lo que no reconoce se muestra con el código de IBM.
- **Límites por ahora:** dispositivos cuyas compuertas nativas incluyen `cz` (la familia Heron), programas sin decisiones en ejecución (`if` / `while` sobre bits medidos), y hasta 64 bits clásicos.

## Rendimiento

[BENCHMARKS.md](BENCHMARKS.md) compara el backend de CPU con Qiskit Aer en circuitos QFT, aleatorios, QAOA y GHZ de 12 a 28 qubits, en una máquina Apple Silicon, con el script para reproducirlo. Leé las notas de ese archivo antes de citar un número: es una sola máquina y cuatro familias de circuitos. El script anota la versión y el commit que midió, y se niega a arrancar si la máquina está ocupada.

La cantidad de hilos sigue al tamaño del estado: dos hasta 16 qubits, cuatro hasta 19, todos los núcleos de 20 en adelante. Los estados chicos entran en la caché de un núcleo y cada compuerta dura microsegundos, así que despertar a todos los núcleos (y esperar a los de eficiencia) cuesta más que el trabajo. `--threads N` lo cambia.

## Estimación de recursos

`estimate` (o `Project ▾ → Estimate resources` en el IDE) cuenta exactamente lo que contiene el programa una vez bajado a compuertas elementales: qubits lógicos, compuertas Clifford, compuertas T, Toffolis, rotaciones arbitrarias y mediciones. A partir de ese conteo deriva una estimación aproximada de código de superficie: distancia del código, qubits físicos y tiempo de ejecución. La segunda parte es un modelo de libro de texto con supuestos fijos, útil para órdenes de magnitud y no para ingeniería. En un programa con bucles en ejecución, el cuerpo de cada bucle se cuenta una sola vez.

## Compatibilidad con OpenQASM

Soportado al importar: `qubit` / `bit` / `qreg` / `creg`, la biblioteca estándar de compuertas (`stdgates.inc` y `qelib1.inc`), `gate`s definidas por el usuario, los modificadores `ctrl`, `negctrl`, `inv` y `pow`, bucles `for`, `while`, `if / else`, `switch`, subrutinas `def` con argumentos de qubits y clásicos, variables enteras, `array`s de una dimensión, asignación (`=`, `+=`, `-=`, `*=`, `/=`, `++`), `measure`, `reset`, `barrier`, parámetros `input` y expresiones constantes.

Las sentencias de tiempos y calibración (`delay`, `duration`, `stretch`, `defcal`, `cal`, `defcalgrammar`) se aceptan y se saltean, porque no cambian el estado en este simulador; un `box` ejecuta su contenido.

Las extensiones del IDE se escriben como comentarios, así que las demás herramientas las saltean:

```
// @qr2 breakpoint "mensaje"
// @qr2 ui nombre "archivo.html"
// @qr2 default theta 1.5
```

No soportado: subrutinas que devuelven un valor (`def … -> tipo`, `return`, `extern`), `break`, `continue`, `end`, variables `float` o `angle` en ejecución, arreglos de más de una dimensión y números complejos. Dan un error claro con línea y columna.

La interoperabilidad se comprueba contra Qiskit para los circuitos sin control de flujo en ejecución: los programas exportados dan el mismo estado en Qiskit, y los circuitos generados por Qiskit dan el mismo estado acá. El script es `tools/validar_con_qiskit.py` y necesita `qiskit`, `qiskit-aer` y `qiskit-qasm3-import`.

## Lecciones

Cada lección existe una vez por idioma, español e inglés, con el mismo código y distinto texto; el selector `EN` / `ES` junto a la lista de lecciones elige, y la elección se recuerda. Una lección todavía sin traducir se abre en español. Las lecciones son un recorrido, no una lista. Cuando una lección termina, una línea dice qué acabás de aprender y por qué sigue la próxima, con un botón para ir; las lecciones terminadas quedan tildadas en el selector.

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
13. Decidir sobre la marcha: `while`, `if / else`, `switch`, `def` e `int`
14. Ruido y corrección de errores con un código de tres qubits
15. Estimación de fase: leer una fase como un número
16. BB84: repartir una clave que no se puede espiar
17. Simular un material: una cadena de espines, paso a paso (Trotter)
18. Optimización: QAOA sobre MaxCut
19. Química: la energía de la molécula de hidrógeno (VQE)
20. Post-cuántica: retículos y el problema LWE
21. Post-cuántica: ML-KEM (Kyber) en miniatura
22. Post-cuántica: firmas que sólo necesitan un hash (Lamport, Merkle)
23. Post-cuántica: Grover contra AES, y cuándo migrar

La criptografía de las lecciones 20 a 22 usa parámetros de juguete para que todos los números entren en pantalla. Muestra cómo funcionan los esquemas y no debe usarse para proteger nada.

Las lecciones están en español y en inglés. Los comentarios del código fuente en Rust y los mensajes del compilador están en español. El IDE está en inglés.

**De dónde salen los números.** Las cifras que citan las lecciones se verificaron contra sus fuentes: los coeficientes de H₂ de la lección 19 contra la tabla I de O'Malley y otros, *Phys. Rev. X* 6, 031007 (2016); los tamaños de clave y la tasa de fallo de ML-KEM (lecciones 10 y 21) contra las tablas 1 y 3 de FIPS 203; el costo de romper RSA-2048 y P-256 (lección 10) contra los resúmenes de Gidney y Ekerå (2019), Gidney (2025) y Roetteler y otros (2017).

## Sobre romper RSA

Las lecciones factorizan claves RSA de hasta 26 bits en un simulador. Es un ejercicio didáctico, no un ataque. RSA-2048 no está roto: las estimaciones publicadas piden aproximadamente entre un millón y veinte millones de qubits físicos con corrección de errores, muy lejos de cualquier máquina que exista. La lección 10 explica los números.

## Estructura del proyecto

| Ruta | Contenido |
|---|---|
| `crates/qr2-lang` | Lexer, parser, elaboración, lowering, fusión de compuertas, censo de recursos, importación y exportación de OpenQASM |
| `crates/qr2-engine` | Los backends de simulación y la máquina virtual (control de flujo, ruido, viaje en el tiempo) |
| `crates/qr2-crypto` | Post-procesamiento de Shor, utilidades de RSA y estimaciones de recursos |
| `crates/oxid-qr2d` | El servidor, la línea de comandos y las lecciones |
| `static/` | El IDE web: `app.js` lo conecta todo, `js/` tiene un módulo por parte (sesión, editor, visor de qubits, circuito, espectro, paneles, proyectos…) |
| `tools/` | Validación cruzada contra Qiskit, el script de benchmarks, y los tests del IDE (`tools/ui/`) |
| `docs/img/` | Capturas de pantalla que usa el tutorial |

## Tests

```bash
cargo test --workspace

# Coincidencia con Qiskit (necesita Python con qiskit, qiskit-aer y qiskit-qasm3-import)
cargo build --release
python tools/validar_con_qiskit.py

# El IDE mismo, manejado en un navegador sin ventana (necesita Chrome, Chromium, Edge o Brave)
python3 tools/ui/test_ui.py

# Volver a tomar todas las capturas del tutorial (mismos requisitos)
python3 tools/ui/screenshots.py

# Todo junto, cortando en la primera falla (lo que conviene correr antes de un commit)
tools/check.sh
```

Las tres cosas corren en cada push y pull request (ver `.github/workflows/ci.yml`): los tests unitarios y de punta a punta, la comparación de vectores de estado y estadísticas de medición contra Qiskit, y los tests del IDE.

Los tests del IDE abren cada lección, corren, avanzan y retroceden paso a paso, rompen y arreglan un programa, usan Help, la paleta de comandos y el cajón del motor, corren el panel de una lección, y recorren todo el diálogo de IBM Quantum. Levantan su propio servidor en un puerto libre con una carpeta de configuración vacía y responden cada pedido a IBM dentro de la página, así que nunca ven una clave guardada y no pueden enviar un trabajo a un dispositivo real.

## Hoja de ruta

**Hecho.** Control de flujo en ejecución (`while`, `if / else`, `switch`, `def`, arreglos, asignación), un primer modelo de ruido, el diagrama del circuito, el depurador hacia atrás, el estimador de recursos, muchas corridas baratas, marcos de Pauli para circuitos de Clifford con ruido, kernels en precisión simple con un benchmark contra Qiskit Aer, y lecciones de algoritmos y criptografía post-cuántica. Un puente con IBM Quantum Platform: un traductor a las compuertas nativas del dispositivo que elige sus qubits según la última calibración, una predicción local con el ruido propio del dispositivo (errores por qubit, T1 y T2) y errores explicados en palabras simples. Un IDE que se usa con el teclado y con lector de pantalla, y un compilador que sugiere el nombre válido más parecido ante un error de tipeo.

**Próximo — una lección de código de superficie.** Los marcos de Pauli ya muestrean circuitos de Clifford con ruido un millón de veces en milisegundos; la lección los va a usar para mostrar el umbral de un código de superficie.

**Luego — ruido más realista en el simulador.** La predicción de IBM ya modela errores por qubit y T1 / T2; el modelo de ruido de la configuración del motor todavía aplica el mismo error aleatorio a todos los qubits. Falta ahí: amortiguamiento de amplitud y desfasaje, ruido por qubit y por compuerta, y perfiles de dispositivos que se puedan elegir sin cuenta de IBM.

**Después — un lenguaje más rico.** Subrutinas que devuelven valores, `break` y `continue`, y variables `float` en ejecución.

**Más adelante — más del hardware real.** Un transpilador que use todo el chip en vez de una fila de qubits, decisiones en ejecución en el dispositivo, y otros proveedores.

## Licencia

MIT. Ver [LICENSE](LICENSE).
