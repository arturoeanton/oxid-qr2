//! # qr2-lang — el compilador del lenguaje cuántico `.qr2`
//!
//! Pipeline completo (cada etapa es un módulo):
//!
//! | Etapa | Módulo | Qué hace |
//! |-------|--------|----------|
//! | Lexer | [`lexer`] | texto → tokens con línea/columna |
//! | Parser | [`parser`] | tokens → AST (recursivo descendente, a mano) |
//! | Elaboración + typechecker | [`elab`] | constantes, `for`, `ctrl`/`inv`/`compute`, no-aliasing → HIR |
//! | Lowering | [`lower`] | `qft`, `mod_mul` → compuertas elementales (según backend) |
//! | DAG + Gate Fusion | [`dag`] | fusión de matrices 2×2 y 4×4 en `f64` |
//! | QBC | [`ir`] | bytecode lineal que ejecutan los backends |

pub mod dag;
pub mod elab;
pub mod ir;
pub mod isa;
pub mod lexer;
pub mod lower;
pub mod math;
pub mod parser;
pub mod qasm;
pub mod resources;

pub use dag::Fusion;
pub use ir::{CExpr, Cond, Dest, Flow, Op, OpKind, Param, Program, Reg, Stats, UiPanel, Var};
pub use lower::ModMulMode;

/// Diagnóstico de compilación con posición en el fuente (1-based).
#[derive(Clone, Debug, PartialEq)]
pub struct Diag {
    pub line: u32,
    pub col: u32,
    pub msg: String,
}

impl Diag {
    pub fn new(pos: lexer::Pos, msg: impl Into<String>) -> Self {
        Diag { line: pos.line, col: pos.col, msg: msg.into() }
    }
}

impl std::fmt::Display for Diag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "línea {}, columna {}: {}", self.line, self.col, self.msg)
    }
}
impl std::error::Error for Diag {}

#[derive(Clone, Copy, Debug)]
pub struct CompileOptions {
    pub modmul: ModMulMode,
    /// Reducir todo a compuertas de ≤ 2 qubits (necesario para MPS).
    pub arity2: bool,
    pub fusion: Fusion,
    /// Tamaño máximo (en qubits) de un bloque fusionado: 1 = sólo 2×2,
    /// 2 = hasta 4×4, 3–4 = conos de 8×8 / 16×16.
    pub fuse_max_qubits: usize,
    /// Tope de qubits (incluyendo ancillas del compilador) que acepta el backend destino.
    pub max_qubits: usize,
}

impl CompileOptions {
    /// Statevector exacto 100% compuertas elementales.
    pub fn exact() -> Self {
        CompileOptions { modmul: ModMulMode::Gates, arity2: false, fusion: Fusion::PerStatement, fuse_max_qubits: 1, max_qubits: 30 }
    }
    /// Statevector + `mod_mul` como oráculo reversible.
    pub fn hybrid() -> Self {
        CompileOptions { modmul: ModMulMode::Oracle, ..Self::exact() }
    }
    /// Matrix Product State: sólo compuertas de ≤ 2 qubits, y cada fusión 4×4 ahorra un SVD.
    pub fn mps() -> Self {
        CompileOptions { modmul: ModMulMode::Gates, arity2: true, fusion: Fusion::PerStatement, fuse_max_qubits: 2, max_qubits: 4096 }
    }
    /// Tableau de estabilizadores: sin fusión, para que cada compuerta siga
    /// siendo reconocible como Clifford (un bloque fusionado es una matriz anónima).
    pub fn clifford() -> Self {
        CompileOptions { fusion: Fusion::Off, fuse_max_qubits: 0, max_qubits: 4096, ..Self::exact() }
    }
    /// CAMPS: compuertas de ≤ 2 qubits y sin fusión, así los Cliffords se
    /// absorben gratis y sólo las no-Clifford llegan al MPS.
    pub fn camps() -> Self {
        CompileOptions { fusion: Fusion::Off, fuse_max_qubits: 0, ..Self::mps() }
    }
}

/// Lo que el *anfitrión* (IDE, test, CLI) le aporta a una compilación.
#[derive(Clone, Copy, Default)]
pub struct CompileEnv<'a> {
    /// Valores que sobreescriben los `param` del programa (los inyecta un formulario).
    pub params: &'a [(String, f64)],
    /// Resuelve `ui x = html "ruta.html";` → contenido. `None` = sin acceso a archivos.
    pub assets: Option<&'a dyn Fn(&str) -> Option<String>>,
}

/// Compila código fuente `.qr2` a un [`Program`] ejecutable.
pub fn compile(src: &str, opts: &CompileOptions) -> Result<Program, Diag> {
    compile_with(src, opts, CompileEnv::default())
}

/// Exporta un programa (`.qr2` u OpenQASM) como **OpenQASM 3** estándar.
///
/// Se compila aparte, sin fusión y con `qft` / `mod_mul` bajados a compuertas
/// elementales: es lo único que otra herramienta (o un chip real) entiende.
pub fn export_qasm(src: &str, env: CompileEnv) -> Result<String, Diag> {
    let opts = CompileOptions { modmul: ModMulMode::Gates, arity2: false, fusion: Fusion::Off, fuse_max_qubits: 0, max_qubits: 4096 };
    let program = compile_with(src, &opts, env)?;
    qasm::export(&program).map_err(|msg| Diag { line: 1, col: 1, msg })
}

/// Estima qué computadora tolerante a fallos haría falta para el programa
/// (ver [`resources`]). Igual que al exportar, se compila aparte: bajado a
/// compuertas elementales y sin fusión, que es lo que se puede contar.
pub fn estimate_resources(src: &str, env: CompileEnv, assumptions: resources::Assumptions) -> Result<resources::Estimate, Diag> {
    let opts = CompileOptions { modmul: ModMulMode::Gates, arity2: false, fusion: Fusion::Off, fuse_max_qubits: 0, max_qubits: 4096 };
    let program = compile_with(src, &opts, env)?;
    let census = resources::census(&program).map_err(|msg| Diag { line: 1, col: 1, msg })?;
    Ok(resources::estimate(census, assumptions))
}

/// Como [`compile`], con parámetros inyectados y acceso a archivos de panel.
pub fn compile_with(src: &str, opts: &CompileOptions, env: CompileEnv) -> Result<Program, Diag> {
    // Dos idiomas de entrada, un solo pipeline: OpenQASM se traduce al mismo AST.
    let ast = if qasm::is_qasm(src) { qasm::parse(src)? } else { parser::Parser::new(lexer::lex(src)?).program()? };
    let mut el = elab::Elab::new(env);
    let hir = el.program(&ast)?;
    if el.nq == 0 {
        return Err(Diag { line: 1, col: 1, msg: "el programa no declara ningún `qreg`".into() });
    }
    let hir_ops = hir.len();
    let circuit = ir::circuit_of(&hir, &el.cregs, &el.vars);

    let lowered = lower::lower(hir, opts.modmul, opts.arity2, el.nq)?;
    let mut qregs = el.qregs;
    let mut n_qubits = el.nq as usize;
    if let Some(anc) = lowered.ancilla {
        n_qubits += anc.size as usize;
        qregs.push(anc);
    }
    if n_qubits > opts.max_qubits {
        return Err(Diag {
            line: 1,
            col: 1,
            msg: format!(
                "el circuito necesita {n_qubits} qubits (incluyendo ancillas del compilador) y este backend admite hasta {}. \
                 Probá el backend híbrido (mod_mul como oráculo) o MPS.",
                opts.max_qubits
            ),
        });
    }
    let lowered_ops = lowered.ops.len();

    let dag = dag::Dag::build(lowered.ops, n_qubits, el.nc as usize, opts.fusion, opts.fuse_max_qubits);
    let stats = Stats {
        hir_ops,
        lowered_ops,
        fused_1q: dag.fused_1q,
        fused_2q: dag.fused_2q,
        cancelled: dag.cancelled,
        fused_inputs: dag.fused_inputs,
        fused_blocks: dag.fused_blocks,
        depth: dag.depth(),
        final_ops: dag.nodes.len(),
    };
    let mut ops = dag.into_ops();
    ir::resolve_flow(&mut ops);
    Ok(Program { circuit, n_qubits, n_clbits: el.nc as usize, qregs, cregs: el.cregs, ops, stats, params: el.params, ui: el.ui, vars: el.vars, n_slots: el.n_slots as usize })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(src: &str) -> Program {
        compile(src, &CompileOptions::exact()).unwrap_or_else(|e| panic!("no compila: {e}"))
    }
    fn err(src: &str) -> Diag {
        compile(src, &CompileOptions::exact()).expect_err("debía fallar")
    }

    #[test]
    fn programa_basico() {
        let p = ok("qreg q[2]; creg c[2];\n h q[0];\n cnot q[0], q[1];\n measure q -> c;");
        assert_eq!(p.n_qubits, 2);
        assert_eq!(p.ops.len(), 4);
        assert_eq!(p.qubit_labels(), vec!["q[0]", "q[1]"]);
        assert_eq!(p.ops[1].line, 3);
    }

    #[test]
    fn constantes_y_for_desenrollado() {
        let p = ok("let n = 4; qreg q[n];\n for i in 0..n-1 { cnot q[i], q[i+1]; }\n rz(pi / 2**3) q[0];");
        assert_eq!(p.ops.len(), 4);
        // let dentro de un for con sombra de alcance
        let p = ok("qreg q[3]; for i in 0..3 { let t = 2 - i; x q[t]; }");
        assert_eq!(p.ops.len(), 3);
        assert!(matches!(p.ops[0].kind, OpKind::Gate { target: 2, .. }));
    }

    #[test]
    fn if_estatico_y_funciones() {
        let p = ok("let s = 5; qreg q[3]; for i in 0..3 { if ((s >> i) % 2 == 1) { x q[i]; } }");
        assert_eq!(p.ops.len(), 2);
        let p = compile("qreg w[4]; ctrl(w[0]) mod_mul(pow_mod(7, 2, 15), 15) w[1..4];", &CompileOptions::hybrid());
        assert!(p.is_err(), "15 no entra en 3 qubits");
    }

    #[test]
    fn rechaza_aliasing_control_target() {
        let e = err("qreg q[2];\nctrl(q[0]) x q[0];");
        assert_eq!(e.line, 2);
        assert!(e.msg.contains("aliasing"), "{}", e.msg);
        assert!(err("qreg q[2]; cnot q[1], q[1];").msg.contains("aliasing"));
        assert!(err("qreg q[2]; swap q[0], q[0];").msg.contains("aliasing"));
        assert!(err("qreg q[3]; ccx q[0], q[1], q[0];").msg.contains("aliasing"));
    }

    #[test]
    fn rechaza_slice_solapado_como_control_y_target() {
        // q[0..3] (control) se solapa con q[2..4] (target) en q[2].
        let e = err("qreg q[4];\n\nctrl(q[0..3]) x q[2..4];");
        assert_eq!(e.line, 3);
        assert!(e.msg.contains("q[2]"), "{}", e.msg);
        // mod_mul controlado por un qubit de su propio registro: clonación ilegal.
        let e = compile("qreg w[4]; ctrl(w[1]) mod_mul(7, 15) w;", &CompileOptions::hybrid()).unwrap_err();
        assert!(e.msg.contains("aliasing"));
        // control duplicado
        assert!(err("qreg q[3]; ctrl(q[0], q[0]) x q[2];").msg.contains("repetido"));
    }

    #[test]
    fn errores_con_linea_y_columna() {
        let e = err("qreg q[2];\n  hadamard q[0];");
        assert_eq!((e.line, e.col), (2, 3));
        let e = err("qreg q[2];\nh q[5];");
        assert!(e.msg.contains("fuera de rango"));
        let e = err("qreg q[2];\nh q[0]");
        assert!(e.msg.contains("`;`"), "{}", e.msg);
        let e = err("qreg q[2];\nrx(theta) q[0];");
        assert!(e.msg.contains("theta"));
        assert!(err("qreg q[1]; creg c[1]; ctrl(q[0]) { measure q[0] -> c[0]; }").msg.contains("medición"));
        assert!(err("qreg q[1]; creg c[1]; inv { measure q[0] -> c[0]; }").msg.contains("irreversible"));
        assert!(compile("qreg w[4]; mod_mul(5, 15) w;", &CompileOptions::hybrid()).unwrap_err().msg.contains("reversible"));
    }

    #[test]
    fn inv_y_compute_uncompute() {
        // inv { s; t } = tdg; sdg
        let p = compile("qreg q[1]; inv { s q[0]; t q[0]; }", &CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() }).unwrap();
        let names: Vec<_> = p.ops.iter().map(|o| if let OpKind::Gate { name, .. } = o.kind { name } else { "?" }).collect();
        assert_eq!(names, vec!["tdg", "sdg"]);

        // ctrl sobre compute/action/uncompute sólo controla la acción.
        let src = "qreg q[3]; ctrl(q[0]) { compute { h q[1]; } action { z q[2]; } uncompute; }";
        let p = compile(src, &CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() }).unwrap();
        let nctrl: Vec<usize> =
            p.ops.iter().map(|o| if let OpKind::Gate { controls, .. } = &o.kind { controls.len() } else { 99 }).collect();
        assert_eq!(nctrl, vec![0, 1, 0]);
    }

    #[test]
    fn condicion_clasica() {
        let p = ok("qreg q[1]; creg c[3]; measure q[0] -> c[1]; if (c[1] == 1) x q[0]; if (c == 5) z q[0];");
        assert_eq!(p.ops[1].cond, Some(Cond { bits: vec![1], value: 1 }));
        assert_eq!(p.ops[2].cond, Some(Cond { bits: vec![0, 1, 2], value: 5 }));
    }

    #[test]
    fn gate_fusion_1q_y_cancelacion() {
        let o = |f| CompileOptions { fusion: f, ..CompileOptions::exact() };
        // H·H = I se cancela por completo con fusión global.
        let p = compile("qreg q[1]; h q[0]; h q[0];", &o(Fusion::Global)).unwrap();
        assert_eq!(p.ops.len(), 0);
        assert_eq!(p.stats.cancelled, 1);
        // Por sentencia: no cruza líneas distintas.
        let p = compile("qreg q[1]; h q[0]; t q[0]; h q[0];", &o(Fusion::PerStatement)).unwrap();
        assert_eq!(p.ops.len(), 3);
        let p = compile("qreg q[1]; h q[0]; t q[0]; h q[0];", &o(Fusion::Global)).unwrap();
        assert_eq!(p.ops.len(), 1);
        assert_eq!(p.stats.fused_1q, 2);
        // Un breakpoint es barrera.
        let p = compile("qreg q[1]; h q[0]; breakpoint \"x\"; h q[0];", &o(Fusion::Global)).unwrap();
        assert_eq!(p.ops.len(), 3);
    }

    #[test]
    fn gate_fusion_2q() {
        let o = CompileOptions { fusion: Fusion::Global, fuse_max_qubits: 2, ..CompileOptions::exact() };
        // H + CNOT + CNOT·… sobre el mismo par colapsan a una única 4×4.
        let p = compile("qreg q[2]; h q[0]; cnot q[0], q[1]; rz(0.3) q[1]; cnot q[1], q[0];", &o).unwrap();
        assert_eq!(p.ops.len(), 1);
        assert!(matches!(p.ops[0].kind, OpKind::Gate2 { .. }));
    }

    #[test]
    fn gate_fusion_multi_qubit() {
        // Un cono conexo sobre 3 qubits colapsa a una única matriz 8×8.
        let src = "qreg q[4]; h q[0]; cnot q[0], q[1]; t q[1]; cnot q[1], q[2]; ccx q[0], q[1], q[2]; rz(0.2) q[2]; x q[3];";
        let o = |k| CompileOptions { fusion: Fusion::Global, fuse_max_qubits: k, ..CompileOptions::exact() };
        let p = compile(src, &o(3)).unwrap();
        assert_eq!(p.ops.len(), 2, "un bloque de 3 qubits + la X suelta");
        assert!(matches!(&p.ops[0].kind, OpKind::GateK { qubits, m } if qubits.len() == 3 && m.len() == 64));
        assert_eq!((p.stats.fused_inputs, p.stats.fused_blocks), (6, 1));
        // Con k = 4 también entra la X sobre q[3]… pero no es conexa con el cono: queda aparte.
        assert_eq!(compile(src, &o(4)).unwrap().ops.len(), 2);
        // Con k = 2 el Toffoli (3 qubits) corta el cono.
        assert!(compile(src, &o(2)).unwrap().ops.len() > 2);
    }

    #[test]
    fn lowering_mod_mul_crea_ancillas() {
        let src = "qreg c[1]; qreg w[4]; ctrl(c[0]) mod_mul(7, 15) w;";
        let h = compile(src, &CompileOptions::hybrid()).unwrap();
        assert_eq!(h.n_qubits, 5);
        assert_eq!(h.ops.len(), 1);
        let g = compile(src, &CompileOptions::exact()).unwrap();
        assert_eq!(g.n_qubits, 5 + 6, "n+2 ancillas");
        assert!(g.qregs.last().unwrap().ancilla);
        assert!(g.ops.len() > 100);
        assert!(g.ops.iter().all(|o| !matches!(o.kind, OpKind::ModMul { .. } | OpKind::Qft { .. })));
        // Para MPS: nada con más de 2 qubits.
        let m = compile(src, &CompileOptions::mps()).unwrap();
        assert!(m.ops.iter().all(|o| o.qubits().len() <= 2));
    }

    #[test]
    fn param_se_puede_inyectar() {
        let src = "param N = 3; param ang = pi / 2; qreg q[N]; ry(ang) q[0];";
        let p = compile(src, &CompileOptions::exact()).unwrap();
        assert_eq!((p.n_qubits, p.params.len()), (3, 2));
        assert_eq!((p.params[0].name.as_str(), p.params[0].default, p.params[0].value), ("N", 3.0, 3.0));
        let inject = [("N".to_string(), 5.0)];
        let p = compile_with(src, &CompileOptions::exact(), CompileEnv { params: &inject, assets: None }).unwrap();
        assert_eq!((p.n_qubits, p.params[0].default, p.params[0].value), (5, 3.0, 5.0));
        // Inyectar un nombre que el programa no declara es un error, no un silencio.
        let bad = [("M".to_string(), 1.0)];
        let e = compile_with(src, &CompileOptions::exact(), CompileEnv { params: &bad, assets: None }).unwrap_err();
        assert!(e.msg.contains("param M"), "{e}");
    }

    #[test]
    fn param_invalido_da_linea_y_columna() {
        let e = compile("qreg q[1];\nparam N = 1;\n  param N = 2;", &CompileOptions::exact()).unwrap_err();
        assert_eq!((e.line, e.col), (3, 3));
        assert!(e.msg.contains("duplicado"), "{e}");
        let e = compile("qreg q[2];\nfor i in 0..2 { param k = 1; }", &CompileOptions::exact()).unwrap_err();
        assert_eq!(e.line, 2);
        let e = compile("let N = 1;\nparam N = 2; qreg q[1];", &CompileOptions::exact()).unwrap_err();
        assert!(e.line == 2 && e.msg.contains("en uso"), "{e}");
        let e = compile("param = 2;", &CompileOptions::exact()).unwrap_err();
        assert_eq!((e.line, e.col), (1, 7));
    }

    #[test]
    fn ui_inline_y_desde_archivo() {
        let src = "qreg q[1];\nui panel = html \"\"\"\n<button id=\"go\">Correr \\n</button>\n\"\"\";\nui ayuda = html \"doc/ayuda.html\";\nh q[0];";
        let files = |path: &str| (path == "doc/ayuda.html").then(|| "<p>hola</p>".to_string());
        let p = compile_with(src, &CompileOptions::exact(), CompileEnv { params: &[], assets: Some(&files) }).unwrap();
        assert_eq!(p.ui.len(), 2);
        // La cadena triple es cruda: comillas y barras invertidas quedan tal cual.
        assert_eq!(p.ui[0].html.trim(), "<button id=\"go\">Correr \\n</button>");
        assert_eq!((p.ui[0].name.as_str(), p.ui[0].line), ("panel", 2));
        assert_eq!((p.ui[1].name.as_str(), p.ui[1].html.as_str(), p.ui[1].line), ("ayuda", "<p>hola</p>", 5));
        // El panel recuerda de qué archivo salió (el editor lo abre en una pestaña).
        assert_eq!((p.ui[0].file.as_deref(), p.ui[1].file.as_deref()), (None, Some("doc/ayuda.html")));
        assert_eq!(p.ops.len(), 1, "las declaraciones `ui` no generan operaciones");
    }

    #[test]
    fn ui_invalida_da_linea_y_columna() {
        let files = |path: &str| (path == "vacio.html").then(|| "  \n".to_string());
        let check = |src: &str, line: u32, col: u32, needle: &str| {
            let e = compile_with(src, &CompileOptions::exact(), CompileEnv { params: &[], assets: Some(&files) }).unwrap_err();
            assert_eq!((e.line, e.col), (line, col), "{e}");
            assert!(e.msg.contains(needle), "{e}");
        };
        check("qreg q[1];\nui p = html \"no_existe.html\";", 2, 13, "no se encontró");
        check("qreg q[1];\nui p = html \"vacio.html\";", 2, 13, "vacío");
        check("qreg q[1];\nui p = html \"\"\"   \"\"\";", 2, 13, "vacío");
        check("qreg q[1];\nui p = html \"../secreto.html\";", 2, 13, "inválida");
        check("qreg q[1];\nui p = html \"/etc/passwd\";", 2, 13, "inválida");
        check("qreg q[1];\nui p = html \"\"\"<b>a</b>\"\"\";\nui p = html \"\"\"<b>b</b>\"\"\";", 3, 1, "ya fue declarado");
        check("qreg q[1];\nui p = html 42;", 2, 13, "comillas");
        check("qreg q[1];\nui p = html \"\"\"<b>sin cerrar", 2, 13, "sin cerrar");
        check("qreg q[1];\nif (1 == 1) { ui p = html \"\"\"<b>x</b>\"\"\"; }", 2, 15, "nivel superior");
        // Sin resolvedor de archivos no hay acceso a disco.
        let e = compile("qreg q[1]; ui p = html \"vacio.html\";", &CompileOptions::exact()).unwrap_err();
        assert!(e.msg.contains("no se encontró"));
    }

    #[test]
    fn ctrl_sobre_compute_que_toca_el_control_es_un_error() {
        // C(U·A·U†) = U·C(A)·U† sólo si U no modifica el control.
        let e = compile("qreg q[2];\nctrl(q[0]) {\n  compute { x q[0]; }\n  action { x q[1]; }\n  uncompute;\n}", &CompileOptions::exact()).unwrap_err();
        assert_eq!(e.line, 3, "{e}");
        assert!(e.msg.contains("`compute` toca `q[0]`"), "{e}");
        // Si el compute usa otros qubits, el atajo sigue valiendo: sólo la acción queda controlada.
        let p = compile("qreg q[3]; ctrl(q[0]) { compute { h q[1]; } action { cnot q[1], q[2]; } uncompute; }", &CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() }).unwrap();
        let controls: Vec<usize> = p.ops.iter().map(|o| if let OpKind::Gate { controls, .. } = &o.kind { controls.len() } else { 9 }).collect();
        assert_eq!(controls, [0, 2, 0]);
    }

    #[test]
    fn invertir_sx_actualiza_su_etiqueta() {
        let p = compile("qreg q[1]; inv sx q[0]; inv { inv sx q[0]; }", &CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() }).unwrap();
        let names: Vec<&str> = p.ops.iter().map(|o| if let OpKind::Gate { name, .. } = &o.kind { *name } else { "?" }).collect();
        assert_eq!(names, ["sxdg", "sx"]);
    }

    #[test]
    fn el_diagrama_muestra_lo_que_escribio_el_usuario() {
        // Un `qft` es UNA caja aunque después se expanda y se fusione.
        let p = ok("qreg q[3]; creg c[3];\nh q[0];\nctrl(q[0]) x q[1];\nqft q;\nbreakpoint \"alto\";\nmeasure q[0] -> c[0];\nif (c[0] == 1) z q[2];");
        let kinds: Vec<(&str, &str)> = p.circuit.iter().map(|i| (i.kind, i.label.as_str())).collect();
        assert_eq!(kinds, [("gate", "h"), ("gate", "x"), ("block", "QFT"), ("breakpoint", "alto"), ("measure", "measure"), ("gate", "z")]);
        assert_eq!((p.circuit[1].controls.clone(), p.circuit[1].targets.clone(), p.circuit[1].line), (vec![0], vec![1], 3));
        assert_eq!(p.circuit[2].targets, [0, 1, 2]);
        assert_eq!(p.circuit[4].clbit, Some(0));
        assert_eq!(p.circuit[5].cond.as_deref(), Some("c[0] == 1"));
        // Cada elemento apunta a una sentencia que existe en el bytecode ejecutable.
        let groups: std::collections::BTreeSet<u32> = p.ops.iter().map(|o| o.group).collect();
        assert!(p.circuit.iter().all(|i| groups.contains(&i.group)), "{:?} vs {groups:?}", p.circuit);
    }

    #[test]
    fn censo_de_recursos_de_un_programa() {
        // toffoli = 1 Toffoli (7 T) · t = 1 T · cnot y h son Clifford · rz(0.3) hay que sintetizarla.
        let src = "qreg q[3]; creg c[1];\nh q[0]; cnot q[0], q[1];\nctrl(q[0], q[1]) x q[2];\nt q[2];\nrz(0.3) q[1];\nmeasure q[0] -> c[0];";
        let e = estimate_resources(src, CompileEnv::default(), resources::Assumptions::default()).unwrap();
        let c = &e.census;
        assert_eq!((c.logical_qubits, c.clifford_1q, c.clifford_2q, c.toffolis, c.t_gates, c.rotations, c.measurements), (3, 1, 1, 1, 1, 1, 1));
        assert_eq!(e.t_count, 1 + 7 + e.t_per_rotation);
        assert!(e.t_per_rotation > 10 && e.feasible && e.physical_qubits > 1000.0);
        // Un mod_mul se cuenta expandido, con sus ancillas.
        let shor = estimate_resources("qreg w[4]; x w[0]; mod_mul(7, 15) w;", CompileEnv::default(), resources::Assumptions::default()).unwrap();
        assert!(shor.census.logical_qubits > 4 && shor.t_count > 100);
    }

    #[test]
    fn control_de_flujo_en_ejecucion() {
        let off = CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() };
        let p = compile("qreg q[1]; creg c[1]; int n = 0;\nwhile (n < 3 && c[0] == 0) {\n  h q[0];\n  measure q[0] -> c[0];\n  n = n + 1;\n}\nif (c[0] == 1) { x q[0]; } else { z q[0]; }", &off).unwrap();
        // Las marcas quedan emparejadas: cada una sabe a dónde salta.
        let flow: Vec<(Flow, u32)> = p.ops.iter().filter_map(|o| if let OpKind::Flow { kind, target, .. } = &o.kind { Some((*kind, *target)) } else { None }).collect();
        assert_eq!(flow, [(Flow::While, 5), (Flow::EndWhile, 1), (Flow::If, 8), (Flow::Else, 10), (Flow::EndIf, 0)]);
        assert_eq!((p.vars.len(), p.n_slots), (1, 1));
        // El diagrama las muestra con su condición legible.
        let labels: Vec<&str> = p.circuit.iter().filter(|i| i.kind == "flow" || i.kind == "assign").map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["n = 0", "while ((n < 3) && (c == 0))", "n = n + 1", "end while", "if (c == 1)", "else", "end if"]);
        // Un `if` simple sobre un bit medido sigue siendo una condición pegada a la compuerta (sin saltos).
        let p = compile("qreg q[1]; creg c[1]; measure q[0] -> c[0]; if (c[0] == 1) x q[0];", &off).unwrap();
        assert!(p.ops.iter().all(|o| !o.is_classical()) && p.ops[1].cond.is_some());
        // Lo que se conoce al compilar se resuelve al compilar, con `else` incluido.
        let p = compile("qreg q[1]; let k = 2; if (k > 5) { x q[0]; } else { h q[0]; }", &off).unwrap();
        assert!(matches!(&p.ops[..], [Op { kind: OpKind::Gate { name: "h", .. }, .. }]));
    }

    #[test]
    fn subrutinas_arreglos_y_errores_de_las_construcciones_nuevas() {
        let off = CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() };
        let p = compile("qreg q[4]; let giros = [0.1, 0.2];\ndef par(theta) a, b { ry(theta) a; cnot a, b; }\nfor i in 0..len(giros) { par(giros[i]) q[2 * i], q[2 * i + 1]; }", &off).unwrap();
        let touched: Vec<Vec<u32>> = p.ops.iter().map(|o| o.qubits()).collect();
        assert_eq!(touched, [vec![0], vec![0, 1], vec![2], vec![2, 3]]);
        for (src, needle) in [
            ("qreg q[1]; def f() a { f() a; } f() q[0];", "se llama a sí misma"),
            ("qreg q[2]; def f() a { x a; } f() q[0], q[1];", "espera 0 parámetro(s) y 1 operando(s)"),
            ("qreg q[1]; let k = 1; k = 2;", "es una constante"),
            ("qreg q[1]; z = 2;", "no está declarada"),
            ("qreg q[1]; int n = 0; while (1 == 1) { x q[0]; }", "bucle infinito"),
            ("qreg q[2]; int n = 0; ctrl(q[0]) { n = 1; }", "no pueden estar dentro de `ctrl`"),
            ("qreg q[1]; int n = 0; inv { while (n < 1) { n = 1; } }", "no se puede invertir"),
            ("qreg q[1]; int n = 0; rx(n) q[0];", "sólo se conoce en ejecución"),
            ("qreg q[1]; int n = 0; n = 0.5;", "sólo hay enteros"),
            ("qreg q[1]; else { x q[0]; }", "`else` suelto"),
        ] {
            let e = compile(src, &off).expect_err(src);
            assert!(e.msg.contains(needle), "{src}\n  → {}", e.msg);
        }
    }

    #[test]
    fn qasm_con_control_de_flujo_subrutinas_y_tiempos() {
        let off = CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() };
        let src = "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[2] q; bit[2] c;\nint[32] n = 0;\narray[int[32], 2] veces = {0, 0};\nconst float[64] giro = pi / 2;\nduration espera = 100ns;\ndefcalgrammar \"openpulse\";\ndefcal x $0 { play(drive($0), gaussian(1.0, 160dt, 40dt)); }\ndef par(qubit a, qubit b, float theta) { ry(theta) a; cx a, b; }\nwhile (n < 3) {\n  par(q[0], q[1], giro);\n  delay[espera] q[0];\n  c[0] = measure q[0];\n  if (c[0]) { veces[1] += 1; } else { veces[0]++; }\n  n += 1;\n}\nswitch (n) { case 3 { x q[1]; } default { z q[1]; } }\nbox { h q[0]; }";
        let p = compile(src, &off).unwrap();
        assert_eq!(p.vars.iter().map(|v| (v.name.as_str(), v.len)).collect::<Vec<_>>(), [("n", 1), ("veces", 2)]);
        let whiles = p.ops.iter().filter(|o| matches!(o.kind, OpKind::Flow { kind: Flow::While, .. })).count();
        assert_eq!(whiles, 1);
        // Ida y vuelta: lo exportado se vuelve a importar con la misma estructura.
        let text = export_qasm(src, CompileEnv::default()).unwrap();
        assert!(text.contains("while (n < 3) {") && text.contains("} else {") && text.contains("veces[1] = veces[1] + 1;") && text.contains("int[64] n;"), "{text}");
        let again = compile(&text, &off).unwrap();
        let shape = |p: &Program| p.ops.iter().map(|o| std::mem::discriminant(&o.kind)).collect::<Vec<_>>();
        assert_eq!(shape(&p), shape(&again), "{text}");
    }

    // ── OpenQASM ──────────────────────────────────────────────────────────

    #[test]
    fn qasm_se_detecta_por_su_encabezado() {
        assert!(qasm::is_qasm("// hola\n/* bloque */\nOPENQASM 3.0;\nqubit q;"));
        assert!(!qasm::is_qasm("qreg q[1]; // OPENQASM"));
    }

    #[test]
    fn qasm2_y_qasm3_dan_el_mismo_programa() {
        let v2 = "OPENQASM 2.0;\ninclude \"qelib1.inc\";\nqreg q[3];\ncreg c[3];\nh q[0];\ncx q[0],q[1];\ncx q[1],q[2];\nmeasure q -> c;";
        let v3 = "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[3] q;\nbit[3] c;\nh q[0];\ncx q[0], q[1];\ncx q[1], q[2];\nc = measure q;";
        let nativo = "qreg q[3]; creg c[3]; h q[0]; cnot q[0], q[1]; cnot q[1], q[2]; measure q -> c;";
        let ops = |src: &str| compile(src, &CompileOptions::exact()).unwrap().ops.iter().map(|o| format!("{:?}", o.kind)).collect::<Vec<_>>();
        assert_eq!(ops(v2), ops(nativo));
        assert_eq!(ops(v3), ops(nativo));
    }

    #[test]
    fn qasm_gate_input_pragma_y_modificadores() {
        let src = r#"OPENQASM 3.0;
include "stdgates.inc";
// @qr2 default theta 0.5
input float theta;
const int n = 3;
gate entrelazar(a) x0, x1 { h x0; cx x0, x1; rz(a) x1; }
qubit[n] q;
bit[n] c;
entrelazar(theta) q[0], q[1];
ctrl @ inv @ entrelazar(2 * theta) q[2], q[0], q[1];
pragma qr2 breakpoint "listo\nsegunda línea"
pragma de_otra_herramienta se ignora
for uint i in [0:n-1] { if (i != 1) x q[i]; }
c[0] = measure q[0];
if (c[0] == 1) { z q[1]; } else { x q[1]; }
"#;
        let files = |_: &str| None;
        let p = compile_with(src, &CompileOptions::exact(), CompileEnv { params: &[], assets: Some(&files) }).unwrap();
        assert_eq!((p.n_qubits, p.n_clbits), (3, 3));
        assert_eq!(p.params.iter().map(|x| (x.name.as_str(), x.default)).collect::<Vec<_>>(), [("theta", 0.5)]);
        // El breakpoint conserva su texto y la línea del archivo OpenQASM.
        let bp = p.ops.iter().find_map(|o| if let OpKind::Breakpoint { msg } = &o.kind { Some((msg.as_str(), o.line)) } else { None });
        assert_eq!(bp, Some(("listo\nsegunda línea", 11)));
        // `if … else` sobre un bit medido: un salto en ejecución con sus dos ramas.
        let marks: Vec<Flow> = p.ops.iter().filter_map(|o| if let OpKind::Flow { kind, .. } = &o.kind { Some(*kind) } else { None }).collect();
        assert_eq!(marks, [Flow::If, Flow::Else, Flow::EndIf]);
        // El `ctrl @` externo controla las tres compuertas del cuerpo, invertidas.
        let controlled = p.ops.iter().filter(|o| matches!(&o.kind, OpKind::Gate { controls, .. } if controls.contains(&2))).count();
        assert_eq!(controlled, 3);
        // El formulario puede inyectar el `input` igual que un `param`.
        let inj = [("theta".to_string(), 1.25)];
        assert_eq!(compile_with(src, &CompileOptions::exact(), CompileEnv { params: &inj, assets: None }).unwrap().params[0].value, 1.25);
    }

    #[test]
    fn qasm_fuera_del_subconjunto_da_linea_y_columna() {
        let casos: [(&str, (u32, u32), &str); 11] = [
            ("OPENQASM 3.0;\nqubit q;\nwhile (true) { x q; }", (3, 1), "bucle infinito"),
            ("OPENQASM 3.0;\nqubit q;\ndelay[10im] q;", (3, 7), "no es una unidad de tiempo"),
            ("OPENQASM 3.0;\nqubit q;\ndef f(qubit a) -> bit { x a; }", (3, 1), "devuelve un valor"),
            ("OPENQASM 3.0;\nqubit q;\nint n;\nwhile (n < 2) { break; }", (4, 17), "`break`"),
            ("OPENQASM 3.0;\nqubit q;\nfloat x = 1.0;\nx = 2.0;", (3, 1), "sólo hay enteros"),
            ("OPENQASM 3.0;\nqubit q;\narray[int[8], 2, 2] m;", (3, 1), "más de una dimensión"),
            ("OPENQASM 3.0;\nqubit q;\n  foo q;", (3, 3), "`foo` no definida"),
            ("OPENQASM 3.0;\nqubit q;\nmeasure q;", (3, 1), "sin destino"),
            ("OPENQASM 3.0;\nqubit[2] q;\ngate g a { h b; }", (3, 14), "`b` no es uno de ellos"),
            ("OPENQASM 3.0;\nqubit[2] q;\nctrl(2) @ x q[0], q[1];", (3, 1), "control"),
            ("OPENQASM 1.0;\nqubit q;", (1, 1), "versión"),
        ];
        for (src, (line, col), needle) in casos {
            let e = compile(src, &CompileOptions::exact()).unwrap_err();
            assert_eq!((e.line, e.col), (line, col), "{src:?} → {e}");
            assert!(e.msg.contains(needle), "{src:?} → {e}");
        }
    }

    #[test]
    fn exportar_qasm_es_legible_y_vuelve_a_compilar() {
        let src = "param k = 2; qreg q[3]; creg c[1]; h q[0]; rz(pi/4) q[1]; phase(pi/k) q[2]; ctrl(q[0], q[1]) x q[2]; qft q; \
                   breakpoint \"mitad\"; measure_reset q[0] -> c[0]; if (c[0] == 1) { y q[1]; swap q[1], q[2]; }";
        let text = export_qasm(src, CompileEnv::default()).unwrap();
        for needle in ["OPENQASM 3.0;", "qubit[3] q;", "bit[1] c;", "h q[0];", "rz(pi/4) q[1];", "s q[2];", "ccx q[0], q[1], q[2];", "cp(pi/2) q[1], q[2];",
                       "// @qr2 breakpoint \"mitad\"", "c[0] = measure q[0];", "reset q[0];", "if (c[0] == true) {", "  y q[1];", "// param k = 2"] {
            assert!(text.contains(needle), "falta {needle:?} en:\n{text}");
        }
        // Lo exportado es OpenQASM que este mismo compilador vuelve a aceptar.
        let again = compile(&text, &CompileOptions::exact()).unwrap();
        assert_eq!(again.n_qubits, 3);
    }

    /// Los errores de nombre proponen la corrección más parecida.
    #[test]
    fn los_errores_sugieren_la_correccion() {
        let msg = |src: &str| compile(src, &CompileOptions::exact()).unwrap_err().msg;
        let cases = [
            ("qreg q[2]; cnto q[0], q[1];", "¿quisiste decir `cnot`?"),
            ("qreg q[2]; H q[0];", "¿quisiste decir `h`?"),
            ("qreg q[1]; hadamard q[0];", "¿quisiste decir `h`?"),
            ("qreg q[1]; not q[0];", "¿quisiste decir `x`?"),
            ("qreg q[3]; toffolli q[0], q[1], q[2];", "¿quisiste decir `toffoli`?"),
            ("qreg q[1]; creg c[1]; mesure q -> c;", "¿quisiste decir `measure`?"),
            ("qreg datos[2]; h dato[0];", "¿quisiste decir `datos`?"),
            ("qreg q[1]; creg salida[1]; measure q -> salid;", "¿quisiste decir `salida`?"),
            ("let theta = 0.3; qreg q[1]; rx(thta) q[0];", "¿quisiste decir `theta`?"),
            ("qreg q[1]; rx(sqr(2)) q[0];", "¿quisiste decir `sqrt`?"),
            ("qreg q[1]; rx(log(2)) q[0];", "¿quisiste decir `ln`?"),
            ("def girar(a) q { rx(a) q; } qreg q[1]; girrar(0.1) q[0];", "¿quisiste decir `girar`?"),
        ];
        for (src, hint) in cases {
            let m = msg(src);
            assert!(m.contains(hint), "`{src}` → {m}");
        }
        // Sin nada parecido no se inventa una sugerencia.
        assert!(!msg("qreg q[1]; zzzzzz q[0];").contains("quisiste"));
        assert!(!msg("qreg q[1]; rx(foo) q[0];").contains("quisiste decir"));
        // Una sola letra equivocada no alcanza para adivinar entre h, x, y, z, s, t.
        assert!(!msg("qreg q[1]; w q[0];").contains("quisiste"));
    }
}
