//! # qr2-lang — the compiler of the `.qr2` quantum language
//!
//! The whole pipeline (every stage is a module):
//!
//! | Stage | Module | What it does |
//! |-------|--------|----------|
//! | Lexer | [`lexer`] | text → tokens with line/column |
//! | Parser | [`parser`] | tokens → AST (hand-written recursive descent) |
//! | Elaboration + type checker | [`elab`] | constants, `for`, `ctrl`/`inv`/`compute`, no-aliasing → HIR |
//! | Lowering | [`lower`] | `qft`, `mod_mul` → elementary gates (depending on the backend) |
//! | DAG + Gate Fusion | [`dag`] | fusion of 2×2 and 4×4 matrices in `f64` |
//! | QBC | [`ir`] | linear bytecode that the backends run |

pub mod dag;
pub mod device;
pub mod elab;
pub mod explain;
pub mod ion;
pub mod ir;
pub mod isa;
mod route;
pub mod lexer;
pub mod lower;
pub mod math;
pub mod parser;
pub mod qasm;
mod readable;
mod to_qr2;
pub use readable::Readable;
pub mod resources;
pub mod size;
pub mod watch;

pub use dag::Fusion;
pub use ir::{CExpr, Cond, Dest, Flow, Op, OpKind, Param, Program, Reg, Stats, UiPanel, Var};
pub use lower::ModMulMode;

/// Compile diagnostic with its position in the source (1-based).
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
        write!(f, "line {}, column {}: {}", self.line, self.col, self.msg)
    }
}
impl std::error::Error for Diag {}

#[derive(Clone, Copy, Debug)]
pub struct CompileOptions {
    pub modmul: ModMulMode,
    /// Reduce everything to gates of ≤ 2 qubits (needed for MPS).
    pub arity2: bool,
    pub fusion: Fusion,
    /// Largest size (in qubits) of a fused block: 1 = only 2×2,
    /// 2 = up to 4×4, 3–4 = cones of 8×8 / 16×16.
    pub fuse_max_qubits: usize,
    /// Most qubits (compiler ancillas included) the target backend accepts.
    pub max_qubits: usize,
}

impl CompileOptions {
    /// Exact state vector, elementary gates only.
    pub fn exact() -> Self {
        CompileOptions { modmul: ModMulMode::Gates, arity2: false, fusion: Fusion::PerStatement, fuse_max_qubits: 1, max_qubits: 30 }
    }
    /// State vector + `mod_mul` as a reversible oracle.
    pub fn hybrid() -> Self {
        CompileOptions { modmul: ModMulMode::Oracle, ..Self::exact() }
    }
    /// Matrix Product State: only gates of ≤ 2 qubits, and every 4×4 fusion saves an SVD.
    pub fn mps() -> Self {
        CompileOptions { modmul: ModMulMode::Gates, arity2: true, fusion: Fusion::PerStatement, fuse_max_qubits: 2, max_qubits: 4096 }
    }
    /// Stabilizer tableau: no fusion, so that every gate can still be
    /// recognized as Clifford (a fused block is an anonymous matrix).
    pub fn clifford() -> Self {
        CompileOptions { fusion: Fusion::Off, fuse_max_qubits: 0, max_qubits: 4096, ..Self::exact() }
    }
    /// CAMPS: gates of ≤ 2 qubits and no fusion, so Cliffords are absorbed
    /// for free and only the non-Clifford ones reach the MPS.
    pub fn camps() -> Self {
        CompileOptions { fusion: Fusion::Off, fuse_max_qubits: 0, ..Self::mps() }
    }
}

/// What the *host* (IDE, test, CLI) brings to a compilation.
#[derive(Clone, Copy, Default)]
pub struct CompileEnv<'a> {
    /// Values that override the program's `param`s (injected by a form).
    pub params: &'a [(String, f64)],
    /// Resolves `ui x = html "path.html";` → contents. `None` = no file access.
    pub assets: Option<&'a dyn Fn(&str) -> Option<String>>,
}

/// Compiles `.qr2` source code to an executable [`Program`].
pub fn compile(src: &str, opts: &CompileOptions) -> Result<Program, Diag> {
    compile_with(src, opts, CompileEnv::default())
}

/// Exports a program (`.qr2` or OpenQASM) as standard **OpenQASM 3**.
///
/// It is compiled separately, without fusion and with `qft` / `mod_mul` lowered
/// to elementary gates: all that another tool (or a real chip) understands.
pub fn export_qasm(src: &str, env: CompileEnv) -> Result<String, Diag> {
    let opts = CompileOptions { modmul: ModMulMode::Gates, arity2: false, fusion: Fusion::Off, fuse_max_qubits: 0, max_qubits: 4096 };
    let program = compile_with(src, &opts, env)?;
    qasm::export(&program).map_err(|msg| Diag { line: 1, col: 1, msg })
}

/// Exports a program as the OpenQASM 3 a person would write: with its loops,
/// conditions, subroutines, names and comments (see [`readable`]).
///
/// It is imported again to check that it gives the same circuit. If a program
/// cannot be written that way, the answer is [`export_qasm`]'s, with the reason
/// in a comment. OpenQASM is returned as it is.
pub fn export_readable(src: &str, env: CompileEnv) -> Result<Readable, Diag> {
    if qasm::is_qasm(src) {
        front(src, env)?;
        return Ok(Readable { text: src.into(), lines: (1..=src.lines().count() as u32).collect() });
    }
    match readable_or_reason(src, env)? {
        Ok(done) => Ok(done),
        Err(why) => {
            let text = export_qasm(src, env)?;
            let text = text.replacen("\n\n", &format!("\n\n// Written gate by gate: {why}.\n"), 1);
            Ok(Readable { lines: vec![0; text.lines().count()], text })
        }
    }
}

/// Writes an OpenQASM program as the `.qr2` a person would write: the way back of
/// [`export_readable`] (see [`to_qr2`]). `.qr2` is returned as it is.
///
/// The result is compiled and compared with the original.
pub fn export_qr2(src: &str, env: CompileEnv) -> Result<Readable, Diag> {
    if !qasm::is_qasm(src) {
        front(src, env)?;
        return Ok(Readable { text: src.into(), lines: (1..=src.lines().count() as u32).collect() });
    }
    let opts = CompileOptions { modmul: ModMulMode::Gates, arity2: false, fusion: Fusion::Off, fuse_max_qubits: 0, max_qubits: 4096 };
    let original = compile_with(src, &opts, env)?;
    let clean = src.strip_prefix('\u{feff}').unwrap_or(src);
    let mut why = String::new();
    for (sources, native) in [(true, true), (true, false), (false, true), (false, false)] {
        for (below_zero, restore) in [(false, true), (true, true), (false, false), (true, false)] {
            let how = qasm::Reading { below_zero, restore, sources };
            let (mut ast, parts) = qasm::parse_keeping(clean, how)?;
            if sources && parts.is_empty() {
                break;
            }
            let mut gone = Vec::new();
            let name = |n: &str| how.name(n).replace(qasm::RESTORED, "");
            let mut registers: Vec<(String, String)> = original.qregs.iter().map(|r| (r.name.clone(), name(&r.name))).collect();
            if native {
                // Outside the parts that carry their source.
                let Some(found) = to_qr2::native(&ast) else { break };
                (ast, gone) = (found.ast, found.gone);
                let anc = found.anc.replace(qasm::RESTORED, "");
                registers.retain(|(_, new)| *new != anc);
                registers.push((anc.clone(), "anc".into()));
            }
            let done = match to_qr2::write(clean, &ast, &parts, gone, original.qregs.iter().map(|r| (name(&r.name), r.size as usize)).collect()) {
                Ok(done) => done,
                Err(e) => return Err(Diag { line: 1, col: 1, msg: format!("this program cannot be written in `.qr2`: {e}") }),
            };
            match compile_with(&done.text, &opts, env) {
                Ok(back) => match readable::difference(&back, &original, &registers.into_iter().map(|(old, new)| (new, old)).collect::<Vec<_>>()) {
                    None => return Ok(done),
                    Some(what) => why = format!("the result was not the same circuit ({what})"),
                },
                Err(e) => why = format!("the result was not understood (line {}: {})", e.line, e.msg),
            }
        }
    }
    Err(Diag { line: 1, col: 1, msg: format!("this program could not be written in `.qr2`: {why}") })
}

/// The readable version, or why there is none.
#[doc(hidden)]
pub fn readable_or_reason(src: &str, env: CompileEnv) -> Result<Result<Readable, String>, Diag> {
    let opts = CompileOptions { modmul: ModMulMode::Gates, arity2: false, fusion: Fusion::Off, fuse_max_qubits: 0, max_qubits: 4096 };
    let original = compile_with(src, &opts, env)?;
    let clean = src.strip_prefix('\u{feff}').unwrap_or(src);
    let ast = parser::Parser::new(lexer::lex(clean)?).program()?;
    let mut el = elab::Elab::new(env);
    el.program(&ast)?;
    let mut fixed = Vec::new();
    loop {
        let written = match readable::write(clean, &ast, &el, &original.ops, env.params, &fixed) {
            Ok(written) => written,
            Err(why) => return Ok(Err(why)),
        };
        let back = match compile_with(&written.readable.text, &opts, CompileEnv { params: &[], assets: env.assets }) {
            Ok(back) => back,
            Err(e) => return Ok(Err(format!("its readable form was not understood (line {}: {})", e.line, e.msg))),
        };
        if let Some(what) = readable::difference(&original, &back, &written.registers) {
            return Ok(Err(format!("its readable form was not the same circuit ({what})")));
        }
        // Does the text still follow the program when a parameter changes?
        if fixed.is_empty() {
            fixed = original.params.iter().filter(|p| !follows(src, &written, &opts, &env, p, original.ops.len())).map(|p| (p.name.clone(), p.value)).collect();
            if !fixed.is_empty() {
                continue;
            }
        }
        return Ok(Ok(written.readable));
    }
}

/// Is the text still the same circuit as the program with other values of `param`?
fn follows(src: &str, written: &readable::Written, opts: &CompileOptions, env: &CompileEnv, param: &Param, size: usize) -> bool {
    // (not worth the time in a very large one)
    if size > 100_000 {
        return false;
    }
    let name = |n: &str| if qasm::RESERVED.contains(&n) { format!("{n}_") } else { n.to_string() };
    let mut tried = 0;
    for value in [param.value + 1.0, param.value + 2.0, param.value * 2.0, param.value - 1.0] {
        let with = |f: &dyn Fn(&str) -> String| -> Vec<(String, f64)> { env.params.iter().filter(|(n, _)| *n != param.name).map(|(n, v)| (f(n), *v)).chain([(f(&param.name), value)]).collect() };
        let (a, b) = (with(&|n| n.to_string()), with(&name));
        let Ok(original) = compile_with(src, opts, CompileEnv { params: &a, assets: env.assets }) else { continue };
        tried += 1;
        let same = compile_with(&written.readable.text, opts, CompileEnv { params: &b, assets: env.assets }).is_ok_and(|back| readable::difference(&original, &back, &written.registers).is_none());
        if !same {
            return false;
        }
        if tried == 2 {
            return true;
        }
    }
    tried > 0
}

/// Estimates the fault-tolerant computer the program would need
/// (see [`resources`]). As when exporting, it is compiled separately: lowered to
/// elementary gates and without fusion, which is what can be counted.
pub fn estimate_resources(src: &str, env: CompileEnv, assumptions: resources::Assumptions) -> Result<resources::Estimate, Diag> {
    let opts = CompileOptions { modmul: ModMulMode::Gates, arity2: false, fusion: Fusion::Off, fuse_max_qubits: 0, max_qubits: 4096 };
    let program = compile_with(src, &opts, env)?;
    let census = resources::census(&program).map_err(|msg| Diag { line: 1, col: 1, msg })?;
    Ok(resources::estimate(census, assumptions))
}

/// Text → operations of the language, still not lowered.
pub(crate) fn front<'a>(src: &str, env: CompileEnv<'a>) -> Result<(elab::Elab<'a>, Vec<Op>), Diag> {
    // Some Windows editors start every file with this invisible mark.
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    // Two input languages, one pipeline: OpenQASM is translated to the same AST.
    if qasm::is_qasm(src) {
        for (line, name, value) in qasm::fixed_params(src) {
            if env.params.iter().any(|(n, v)| n == name && *v != value) {
                let msg = format!("`{name}` was fixed at {value} when this text was exported: the circuit below was worked out for that value. Change it in the `.qr2` program and export it again");
                return Err(Diag { line, col: 1, msg });
            }
        }
    }
    let ast = if qasm::is_qasm(src) { qasm::parse(src)? } else { parser::Parser::new(lexer::lex(src)?).program()? };
    let mut el = elab::Elab::new(env);
    let hir = el.program(&ast)?;
    if el.nq == 0 {
        return Err(Diag { line: 1, col: 1, msg: "the program declares no `qreg`".into() });
    }
    Ok((el, hir))
}

/// Like [`compile`], with injected parameters and access to panel files.
pub fn compile_with(src: &str, opts: &CompileOptions, env: CompileEnv) -> Result<Program, Diag> {
    let (el, hir) = front(src, env)?;
    let hir_ops = hir.len();
    let circuit = ir::circuit_of(&hir, &el.cregs, &el.vars);

    let lowered = lower::lower(hir, opts.modmul, opts.arity2, opts.fusion == Fusion::Off, el.nq)?;
    let mut qregs = el.qregs;
    let mut n_qubits = el.nq as usize;
    if let Some(mut anc) = lowered.ancilla {
        while qregs.iter().chain(&el.cregs).any(|r| r.name == anc.name) {
            anc.name.push('_');
        }
        n_qubits += anc.size as usize;
        qregs.push(anc);
    }
    if n_qubits > opts.max_qubits {
        return Err(Diag {
            line: 1,
            col: 1,
            msg: format!(
                "the circuit needs {n_qubits} qubits (compiler ancillas included) and this backend supports up to {}. \
                 Try the hybrid backend (mod_mul as an oracle) or MPS.",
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
        compile(src, &CompileOptions::exact()).unwrap_or_else(|e| panic!("does not compile: {e}"))
    }
    fn err(src: &str) -> Diag {
        compile(src, &CompileOptions::exact()).expect_err("it should have failed")
    }

    #[test]
    fn basic_program() {
        let p = ok("qreg q[2]; creg c[2];\n h q[0];\n cnot q[0], q[1];\n measure q -> c;");
        assert_eq!(p.n_qubits, 2);
        assert_eq!(p.ops.len(), 4);
        assert_eq!(p.qubit_labels(), vec!["q[0]", "q[1]"]);
        assert_eq!(p.ops[1].line, 3);
    }

    #[test]
    fn constants_and_unrolled_for() {
        let p = ok("let n = 4; qreg q[n];\n for i in 0..n-1 { cnot q[i], q[i+1]; }\n rz(pi / 2**3) q[0];");
        assert_eq!(p.ops.len(), 4);
        // `let` inside a `for`, scoped to its body
        let p = ok("qreg q[3]; for i in 0..3 { let t = 2 - i; x q[t]; }");
        assert_eq!(p.ops.len(), 3);
        assert!(matches!(p.ops[0].kind, OpKind::Gate { target: 2, .. }));
    }

    #[test]
    fn static_if_and_functions() {
        let p = ok("let s = 5; qreg q[3]; for i in 0..3 { if ((s >> i) % 2 == 1) { x q[i]; } }");
        assert_eq!(p.ops.len(), 2);
        let p = compile("qreg w[4]; ctrl(w[0]) mod_mul(pow_mod(7, 2, 15), 15) w[1..4];", &CompileOptions::hybrid());
        assert!(p.is_err(), "15 does not fit in 3 qubits");
    }

    #[test]
    fn rejects_control_target_aliasing() {
        let e = err("qreg q[2];\nctrl(q[0]) x q[0];");
        assert_eq!(e.line, 2);
        assert!(e.msg.contains("aliasing"), "{}", e.msg);
        assert!(err("qreg q[2]; cnot q[1], q[1];").msg.contains("aliasing"));
        assert!(err("qreg q[2]; swap q[0], q[0];").msg.contains("aliasing"));
        assert!(err("qreg q[3]; ccx q[0], q[1], q[0];").msg.contains("aliasing"));
    }

    #[test]
    fn rejects_overlapping_slices_as_control_and_target() {
        // q[0..3] (control) overlaps q[2..4] (target) at q[2].
        let e = err("qreg q[4];\n\nctrl(q[0..3]) x q[2..4];");
        assert_eq!(e.line, 3);
        assert!(e.msg.contains("q[2]"), "{}", e.msg);
        // mod_mul controlled by a qubit of its own register: illegal cloning.
        let e = compile("qreg w[4]; ctrl(w[1]) mod_mul(7, 15) w;", &CompileOptions::hybrid()).unwrap_err();
        assert!(e.msg.contains("aliasing"));
        // repeated control
        assert!(err("qreg q[3]; ctrl(q[0], q[0]) x q[2];").msg.contains("repeated"));
    }

    #[test]
    fn errors_carry_line_and_column() {
        let e = err("qreg q[2];\n  hadamard q[0];");
        assert_eq!((e.line, e.col), (2, 3));
        let e = err("qreg q[2];\nh q[5];");
        assert!(e.msg.contains("out of range"));
        let e = err("qreg q[2];\nh q[0]");
        assert!(e.msg.contains("`;`"), "{}", e.msg);
        let e = err("qreg q[2];\nrx(theta) q[0];");
        assert!(e.msg.contains("theta"));
        assert!(err("qreg q[1]; creg c[1]; ctrl(q[0]) { measure q[0] -> c[0]; }").msg.contains("measurement"));
        assert!(err("qreg q[1]; creg c[1]; inv { measure q[0] -> c[0]; }").msg.contains("irreversible"));
        assert!(compile("qreg w[4]; mod_mul(5, 15) w;", &CompileOptions::hybrid()).unwrap_err().msg.contains("reversible"));
    }

    #[test]
    fn inv_and_compute_uncompute() {
        // inv { s; t } = tdg; sdg
        let p = compile("qreg q[1]; inv { s q[0]; t q[0]; }", &CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() }).unwrap();
        let names: Vec<_> = p.ops.iter().map(|o| if let OpKind::Gate { name, .. } = o.kind { name } else { "?" }).collect();
        assert_eq!(names, vec!["tdg", "sdg"]);

        // ctrl over compute/action/uncompute only controls the action.
        let src = "qreg q[3]; ctrl(q[0]) { compute { h q[1]; } action { z q[2]; } uncompute; }";
        let p = compile(src, &CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() }).unwrap();
        let nctrl: Vec<usize> =
            p.ops.iter().map(|o| if let OpKind::Gate { controls, .. } = &o.kind { controls.len() } else { 99 }).collect();
        assert_eq!(nctrl, vec![0, 1, 0]);
    }

    #[test]
    fn classical_condition() {
        let p = ok("qreg q[1]; creg c[3]; measure q[0] -> c[1]; if (c[1] == 1) x q[0]; if (c == 5) z q[0];");
        assert_eq!(p.ops[1].cond, Some(Cond { bits: vec![1], value: 1 }));
        assert_eq!(p.ops[2].cond, Some(Cond { bits: vec![0, 1, 2], value: 5 }));
    }

    #[test]
    fn gate_fusion_1q_and_cancellation() {
        let o = |f| CompileOptions { fusion: f, ..CompileOptions::exact() };
        // H·H = I cancels out completely with global fusion.
        let p = compile("qreg q[1]; h q[0]; h q[0];", &o(Fusion::Global)).unwrap();
        assert_eq!(p.ops.len(), 0);
        assert_eq!(p.stats.cancelled, 1);
        // Per statement: it does not cross different lines.
        let p = compile("qreg q[1]; h q[0]; t q[0]; h q[0];", &o(Fusion::PerStatement)).unwrap();
        assert_eq!(p.ops.len(), 3);
        let p = compile("qreg q[1]; h q[0]; t q[0]; h q[0];", &o(Fusion::Global)).unwrap();
        assert_eq!(p.ops.len(), 1);
        assert_eq!(p.stats.fused_1q, 2);
        // A breakpoint is a barrier.
        let p = compile("qreg q[1]; h q[0]; breakpoint \"x\"; h q[0];", &o(Fusion::Global)).unwrap();
        assert_eq!(p.ops.len(), 3);
    }

    #[test]
    fn gate_fusion_2q() {
        let o = CompileOptions { fusion: Fusion::Global, fuse_max_qubits: 2, ..CompileOptions::exact() };
        // H + CNOT + CNOT·… on the same pair collapse into a single 4×4.
        let p = compile("qreg q[2]; h q[0]; cnot q[0], q[1]; rz(0.3) q[1]; cnot q[1], q[0];", &o).unwrap();
        assert_eq!(p.ops.len(), 1);
        assert!(matches!(p.ops[0].kind, OpKind::Gate2 { .. }));
    }

    #[test]
    fn gate_fusion_multi_qubit() {
        // A connected cone on 3 qubits collapses into a single 8×8 matrix.
        let src = "qreg q[4]; h q[0]; cnot q[0], q[1]; t q[1]; cnot q[1], q[2]; ccx q[0], q[1], q[2]; rz(0.2) q[2]; x q[3];";
        let o = |k| CompileOptions { fusion: Fusion::Global, fuse_max_qubits: k, ..CompileOptions::exact() };
        let p = compile(src, &o(3)).unwrap();
        assert_eq!(p.ops.len(), 2, "a block of 3 qubits + the lone X");
        assert!(matches!(&p.ops[0].kind, OpKind::GateK { qubits, m } if qubits.len() == 3 && m.len() == 64));
        assert_eq!((p.stats.fused_inputs, p.stats.fused_blocks), (6, 1));
        // With k = 4 the X on q[3] would also fit… but it is not connected to the cone: it stays apart.
        assert_eq!(compile(src, &o(4)).unwrap().ops.len(), 2);
        // With k = 2 the Toffoli (3 qubits) cuts the cone.
        assert!(compile(src, &o(2)).unwrap().ops.len() > 2);
    }

    #[test]
    fn lowering_mod_mul_creates_ancillas() {
        let src = "qreg c[1]; qreg w[4]; ctrl(c[0]) mod_mul(7, 15) w;";
        let h = compile(src, &CompileOptions::hybrid()).unwrap();
        assert_eq!(h.n_qubits, 5);
        assert_eq!(h.ops.len(), 1);
        let g = compile(src, &CompileOptions::exact()).unwrap();
        assert_eq!(g.n_qubits, 5 + 6, "n+2 ancillas");
        assert!(g.qregs.last().unwrap().ancilla);
        assert!(g.ops.len() > 100);
        assert!(g.ops.iter().all(|o| !matches!(o.kind, OpKind::ModMul { .. } | OpKind::Qft { .. })));
        // For MPS: nothing with more than 2 qubits.
        let m = compile(src, &CompileOptions::mps()).unwrap();
        assert!(m.ops.iter().all(|o| o.qubits().len() <= 2));
    }

    #[test]
    fn param_can_be_injected() {
        let src = "param N = 3; param ang = pi / 2; qreg q[N]; ry(ang) q[0];";
        let p = compile(src, &CompileOptions::exact()).unwrap();
        assert_eq!((p.n_qubits, p.params.len()), (3, 2));
        assert_eq!((p.params[0].name.as_str(), p.params[0].default, p.params[0].value), ("N", 3.0, 3.0));
        let inject = [("N".to_string(), 5.0)];
        let p = compile_with(src, &CompileOptions::exact(), CompileEnv { params: &inject, assets: None }).unwrap();
        assert_eq!((p.n_qubits, p.params[0].default, p.params[0].value), (5, 3.0, 5.0));
        // Injecting a name the program does not declare is an error, not silence.
        let bad = [("M".to_string(), 1.0)];
        let e = compile_with(src, &CompileOptions::exact(), CompileEnv { params: &bad, assets: None }).unwrap_err();
        assert!(e.msg.contains("param M"), "{e}");
    }

    #[test]
    fn invalid_param_gives_line_and_column() {
        let e = compile("qreg q[1];\nparam N = 1;\n  param N = 2;", &CompileOptions::exact()).unwrap_err();
        assert_eq!((e.line, e.col), (3, 3));
        assert!(e.msg.contains("duplicate"), "{e}");
        let e = compile("qreg q[2];\nfor i in 0..2 { param k = 1; }", &CompileOptions::exact()).unwrap_err();
        assert_eq!(e.line, 2);
        let e = compile("let N = 1;\nparam N = 2; qreg q[1];", &CompileOptions::exact()).unwrap_err();
        assert!(e.line == 2 && e.msg.contains("in use"), "{e}");
        let e = compile("param = 2;", &CompileOptions::exact()).unwrap_err();
        assert_eq!((e.line, e.col), (1, 7));
    }

    #[test]
    fn ui_inline_and_from_a_file() {
        let src = "qreg q[1];\nui panel = html \"\"\"\n<button id=\"go\">Run \\n</button>\n\"\"\";\nui help = html \"doc/help.html\";\nh q[0];";
        let files = |path: &str| (path == "doc/help.html").then(|| "<p>hello</p>".to_string());
        let p = compile_with(src, &CompileOptions::exact(), CompileEnv { params: &[], assets: Some(&files) }).unwrap();
        assert_eq!(p.ui.len(), 2);
        // The triple string is raw: quotes and backslashes stay as they are.
        assert_eq!(p.ui[0].html.trim(), "<button id=\"go\">Run \\n</button>");
        assert_eq!((p.ui[0].name.as_str(), p.ui[0].line), ("panel", 2));
        assert_eq!((p.ui[1].name.as_str(), p.ui[1].html.as_str(), p.ui[1].line), ("help", "<p>hello</p>", 5));
        // The panel remembers which file it came from (the editor opens it in a tab).
        assert_eq!((p.ui[0].file.as_deref(), p.ui[1].file.as_deref()), (None, Some("doc/help.html")));
        assert_eq!(p.ops.len(), 1, "`ui` declarations generate no operations");
    }

    #[test]
    fn invalid_ui_gives_line_and_column() {
        let files = |path: &str| (path == "empty.html").then(|| "  \n".to_string());
        let check = |src: &str, line: u32, col: u32, needle: &str| {
            let e = compile_with(src, &CompileOptions::exact(), CompileEnv { params: &[], assets: Some(&files) }).unwrap_err();
            assert_eq!((e.line, e.col), (line, col), "{e}");
            assert!(e.msg.contains(needle), "{e}");
        };
        check("qreg q[1];\nui p = html \"missing.html\";", 2, 13, "not found");
        check("qreg q[1];\nui p = html \"empty.html\";", 2, 13, "empty");
        check("qreg q[1];\nui p = html \"\"\"   \"\"\";", 2, 13, "empty");
        check("qreg q[1];\nui p = html \"../secret.html\";", 2, 13, "invalid");
        check("qreg q[1];\nui p = html \"/etc/passwd\";", 2, 13, "invalid");
        check("qreg q[1];\nui p = html \"\"\"<b>a</b>\"\"\";\nui p = html \"\"\"<b>b</b>\"\"\";", 3, 1, "already declared");
        check("qreg q[1];\nui p = html 42;", 2, 13, "quotes");
        check("qreg q[1];\nui p = html \"\"\"<b>unclosed", 2, 13, "unclosed");
        check("qreg q[1];\nif (1 == 1) { ui p = html \"\"\"<b>x</b>\"\"\"; }", 2, 15, "top level");
        // Without a file resolver there is no disk access.
        let e = compile("qreg q[1]; ui p = html \"empty.html\";", &CompileOptions::exact()).unwrap_err();
        assert!(e.msg.contains("not found"));
    }

    #[test]
    fn ctrl_over_a_compute_that_touches_the_control_is_an_error() {
        // C(U·A·U†) = U·C(A)·U† only if U does not modify the control.
        let e = compile("qreg q[2];\nctrl(q[0]) {\n  compute { x q[0]; }\n  action { x q[1]; }\n  uncompute;\n}", &CompileOptions::exact()).unwrap_err();
        assert_eq!(e.line, 3, "{e}");
        assert!(e.msg.contains("`compute` block touches `q[0]`"), "{e}");
        // If the compute uses other qubits the shortcut still holds: only the action is controlled.
        let p = compile("qreg q[3]; ctrl(q[0]) { compute { h q[1]; } action { cnot q[1], q[2]; } uncompute; }", &CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() }).unwrap();
        let controls: Vec<usize> = p.ops.iter().map(|o| if let OpKind::Gate { controls, .. } = &o.kind { controls.len() } else { 9 }).collect();
        assert_eq!(controls, [0, 2, 0]);
    }

    #[test]
    fn inverting_sx_updates_its_label() {
        let p = compile("qreg q[1]; inv sx q[0]; inv { inv sx q[0]; }", &CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() }).unwrap();
        let names: Vec<&str> = p.ops.iter().map(|o| if let OpKind::Gate { name, .. } = &o.kind { *name } else { "?" }).collect();
        assert_eq!(names, ["sxdg", "sx"]);
    }

    #[test]
    fn the_diagram_shows_what_the_user_wrote() {
        // A `qft` is ONE box even if it is expanded and fused later.
        let p = ok("qreg q[3]; creg c[3];\nh q[0];\nctrl(q[0]) x q[1];\nqft q;\nbreakpoint \"stop\";\nmeasure q[0] -> c[0];\nif (c[0] == 1) z q[2];");
        let kinds: Vec<(&str, &str)> = p.circuit.iter().map(|i| (i.kind, i.label.as_str())).collect();
        assert_eq!(kinds, [("gate", "h"), ("gate", "x"), ("block", "QFT"), ("breakpoint", "stop"), ("measure", "measure"), ("gate", "z")]);
        assert_eq!((p.circuit[1].controls.clone(), p.circuit[1].targets.clone(), p.circuit[1].line), (vec![0], vec![1], 3));
        assert_eq!(p.circuit[2].targets, [0, 1, 2]);
        assert_eq!(p.circuit[4].clbit, Some(0));
        assert_eq!(p.circuit[5].cond.as_deref(), Some("c[0] == 1"));
        // Every item points to a statement that exists in the executable bytecode.
        let groups: std::collections::BTreeSet<u32> = p.ops.iter().map(|o| o.group).collect();
        assert!(p.circuit.iter().all(|i| groups.contains(&i.group)), "{:?} vs {groups:?}", p.circuit);
    }

    #[test]
    fn resource_census_of_a_program() {
        // toffoli = 1 Toffoli (7 T) · t = 1 T · cnot and h are Clifford · rz(0.3) has to be synthesized.
        let src = "qreg q[3]; creg c[1];\nh q[0]; cnot q[0], q[1];\nctrl(q[0], q[1]) x q[2];\nt q[2];\nrz(0.3) q[1];\nmeasure q[0] -> c[0];";
        let e = estimate_resources(src, CompileEnv::default(), resources::Assumptions::default()).unwrap();
        let c = &e.census;
        assert_eq!((c.logical_qubits, c.clifford_1q, c.clifford_2q, c.toffolis, c.t_gates, c.rotations, c.measurements), (3, 1, 1, 1, 1, 1, 1));
        assert_eq!(e.t_count, 1 + 7 + e.t_per_rotation);
        assert!(e.t_per_rotation > 10 && e.feasible && e.physical_qubits > 1000.0);
        // A mod_mul is counted expanded, with its ancillas.
        let shor = estimate_resources("qreg w[4]; x w[0]; mod_mul(7, 15) w;", CompileEnv::default(), resources::Assumptions::default()).unwrap();
        assert!(shor.census.logical_qubits > 4 && shor.t_count > 100);
    }

    #[test]
    fn control_flow_at_run_time() {
        let off = CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() };
        let p = compile("qreg q[1]; creg c[1]; int n = 0;\nwhile (n < 3 && c[0] == 0) {\n  h q[0];\n  measure q[0] -> c[0];\n  n = n + 1;\n}\nif (c[0] == 1) { x q[0]; } else { z q[0]; }", &off).unwrap();
        // The marks are paired: each one knows where it jumps.
        let flow: Vec<(Flow, u32)> = p.ops.iter().filter_map(|o| if let OpKind::Flow { kind, target, .. } = &o.kind { Some((*kind, *target)) } else { None }).collect();
        assert_eq!(flow, [(Flow::While, 5), (Flow::EndWhile, 1), (Flow::If, 8), (Flow::Else, 10), (Flow::EndIf, 0)]);
        assert_eq!((p.vars.len(), p.n_slots), (1, 1));
        // The diagram shows them with a readable condition.
        let labels: Vec<&str> = p.circuit.iter().filter(|i| i.kind == "flow" || i.kind == "assign").map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["n = 0", "while ((n < 3) && (c == 0))", "n = n + 1", "end while", "if (c == 1)", "else", "end if"]);
        // A simple `if` on a measured bit is still a condition attached to the gate (no jumps).
        let p = compile("qreg q[1]; creg c[1]; measure q[0] -> c[0]; if (c[0] == 1) x q[0];", &off).unwrap();
        assert!(p.ops.iter().all(|o| !o.is_classical()) && p.ops[1].cond.is_some());
        // What is known at compile time is resolved at compile time, `else` included.
        let p = compile("qreg q[1]; let k = 2; if (k > 5) { x q[0]; } else { h q[0]; }", &off).unwrap();
        assert!(matches!(&p.ops[..], [Op { kind: OpKind::Gate { name: "h", .. }, .. }]));
    }

    #[test]
    fn subroutines_arrays_and_errors_of_the_new_constructs() {
        let off = CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() };
        let p = compile("qreg q[4]; let angles = [0.1, 0.2];\ndef pair(theta) a, b { ry(theta) a; cnot a, b; }\nfor i in 0..len(angles) { pair(angles[i]) q[2 * i], q[2 * i + 1]; }", &off).unwrap();
        let touched: Vec<Vec<u32>> = p.ops.iter().map(|o| o.qubits()).collect();
        assert_eq!(touched, [vec![0], vec![0, 1], vec![2], vec![2, 3]]);
        for (src, needle) in [
            ("qreg q[1]; def f() a { f() a; } f() q[0];", "calls itself"),
            ("qreg q[2]; def f() a { x a; } f() q[0], q[1];", "expects 0 parameter(s) and 1 quantum operand(s)"),
            ("qreg q[1]; let k = 1; k = 2;", "is a constant"),
            ("qreg q[1]; z = 2;", "is not declared"),
            ("qreg q[1]; int n = 0; while (1 == 1) { x q[0]; }", "infinite loop"),
            ("qreg q[2]; int n = 0; ctrl(q[0]) { n = 1; }", "cannot be inside `ctrl`"),
            ("qreg q[1]; int n = 0; inv { while (n < 1) { n = 1; } }", "cannot invert"),
            ("qreg q[1]; int n = 0; rx(n) q[0];", "only known at run time"),
            ("qreg q[1]; int n = 0; n = 0.5;", "only integers"),
            ("qreg q[1]; else { x q[0]; }", "stray `else`"),
        ] {
            let e = compile(src, &off).expect_err(src);
            assert!(e.msg.contains(needle), "{src}\n  → {}", e.msg);
        }
    }

    #[test]
    fn qasm_with_control_flow_subroutines_and_timing() {
        let off = CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() };
        let src = "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[2] q; bit[2] c;\nint[32] n = 0;\narray[int[32], 2] tally = {0, 0};\nconst float[64] turn = pi / 2;\nduration wait = 100ns;\ndefcalgrammar \"openpulse\";\ndefcal x $0 { play(drive($0), gaussian(1.0, 160dt, 40dt)); }\ndef pair(qubit a, qubit b, float theta) { ry(theta) a; cx a, b; }\nwhile (n < 3) {\n  pair(q[0], q[1], turn);\n  delay[wait] q[0];\n  c[0] = measure q[0];\n  if (c[0]) { tally[1] += 1; } else { tally[0]++; }\n  n += 1;\n}\nswitch (n) { case 3 { x q[1]; } default { z q[1]; } }\nbox { h q[0]; }";
        let p = compile(src, &off).unwrap();
        assert_eq!(p.vars.iter().map(|v| (v.name.as_str(), v.len)).collect::<Vec<_>>(), [("n", 1), ("tally", 2)]);
        let whiles = p.ops.iter().filter(|o| matches!(o.kind, OpKind::Flow { kind: Flow::While, .. })).count();
        assert_eq!(whiles, 1);
        // Round trip: what is exported is imported again with the same structure.
        let text = export_qasm(src, CompileEnv::default()).unwrap();
        assert!(text.contains("while (n < 3) {") && text.contains("} else {") && text.contains("tally[1] = tally[1] + 1;") && text.contains("int[64] n;"), "{text}");
        let again = compile(&text, &off).unwrap();
        let shape = |p: &Program| p.ops.iter().map(|o| std::mem::discriminant(&o.kind)).collect::<Vec<_>>();
        assert_eq!(shape(&p), shape(&again), "{text}");
    }

    // ── OpenQASM ──────────────────────────────────────────────────────────

    #[test]
    fn qasm_is_detected_by_its_header() {
        for src in ["\u{feff}qreg q[1];\r\nh q[0];\r\n", "\u{feff}OPENQASM 3.0;\r\nqubit q;\r\nh q;\r\n"] {
            assert_eq!(compile(src, &CompileOptions::exact()).unwrap().n_qubits, 1);
        }
        assert!(qasm::is_qasm("// hello\n/* block */\nOPENQASM 3.0;\nqubit q;"));
        assert!(!qasm::is_qasm("qreg q[1]; // OPENQASM"));
        // Without the optional version line.
        assert!(qasm::is_qasm("// QFT\ninclude \"stdgates.inc\";\nqubit[4] q;"));
        assert!(qasm::is_qasm("/* t1 */ qubit q;") && qasm::is_qasm("bit[2] c;") && qasm::is_qasm("defcalgrammar \"openpulse\";"));
        assert!(!qasm::is_qasm("qubits_used = 3;") && !qasm::is_qasm("qreg bits[2];"));
    }

    #[test]
    fn qasm2_and_qasm3_give_the_same_program() {
        let v2 = "OPENQASM 2.0;\ninclude \"qelib1.inc\";\nqreg q[3];\ncreg c[3];\nh q[0];\ncx q[0],q[1];\ncx q[1],q[2];\nmeasure q -> c;";
        let v3 = "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[3] q;\nbit[3] c;\nh q[0];\ncx q[0], q[1];\ncx q[1], q[2];\nc = measure q;";
        let native = "qreg q[3]; creg c[3]; h q[0]; cnot q[0], q[1]; cnot q[1], q[2]; measure q -> c;";
        let ops = |src: &str| compile(src, &CompileOptions::exact()).unwrap().ops.iter().map(|o| format!("{:?}", o.kind)).collect::<Vec<_>>();
        assert_eq!(ops(v2), ops(native));
        assert_eq!(ops(v3), ops(native));
    }

    #[test]
    fn qasm_gate_input_pragma_and_modifiers() {
        let src = r#"OPENQASM 3.0;
include "stdgates.inc";
// @qr2 default theta 0.5
input float theta;
const int n = 3;
gate entangle(a) x0, x1 { h x0; cx x0, x1; rz(a) x1; }
qubit[n] q;
bit[n] c;
entangle(theta) q[0], q[1];
ctrl @ inv @ entangle(2 * theta) q[2], q[0], q[1];
pragma qr2 breakpoint "ready\nsecond line"
pragma from_another_tool is ignored
for uint i in [0:n-1] { if (i != 1) x q[i]; }
c[0] = measure q[0];
if (c[0] == 1) { z q[1]; } else { x q[1]; }
"#;
        let files = |_: &str| None;
        let p = compile_with(src, &CompileOptions::exact(), CompileEnv { params: &[], assets: Some(&files) }).unwrap();
        assert_eq!((p.n_qubits, p.n_clbits), (3, 3));
        assert_eq!(p.params.iter().map(|x| (x.name.as_str(), x.default)).collect::<Vec<_>>(), [("theta", 0.5)]);
        // The breakpoint keeps its text and the line of the OpenQASM file.
        let bp = p.ops.iter().find_map(|o| if let OpKind::Breakpoint { msg } = &o.kind { Some((msg.as_str(), o.line)) } else { None });
        assert_eq!(bp, Some(("ready\nsecond line", 11)));
        // `if … else` on a measured bit: a run-time jump with its two branches.
        let marks: Vec<Flow> = p.ops.iter().filter_map(|o| if let OpKind::Flow { kind, .. } = &o.kind { Some(*kind) } else { None }).collect();
        assert_eq!(marks, [Flow::If, Flow::Else, Flow::EndIf]);
        // The outer `ctrl @` controls the three gates of the body, inverted.
        let controlled = p.ops.iter().filter(|o| matches!(&o.kind, OpKind::Gate { controls, .. } if controls.contains(&2))).count();
        assert_eq!(controlled, 3);
        // The form can inject the `input` just like a `param`.
        let inj = [("theta".to_string(), 1.25)];
        assert_eq!(compile_with(src, &CompileOptions::exact(), CompileEnv { params: &inj, assets: None }).unwrap().params[0].value, 1.25);
    }

    /// Pairs of OpenQASM 3 that must mean the same.
    #[test]
    fn qasm3_modifiers_indices_and_divisions() {
        let ops = |body: &str| {
            let src = format!("OPENQASM 3.0;\nqubit[4] q;\nint n = 5;\n{body}");
            let program = compile(&src, &CompileOptions::exact()).unwrap_or_else(|e| panic!("{body}: {e}"));
            program.ops.iter().filter_map(|o| match &o.kind {
                OpKind::Gate { m, target, controls, .. } => Some(format!("{target} {controls:?} {:.6?}", m.map(|r| r.map(|z| (z.re + 0.0, z.im + 0.0))))),
                _ => None,
            }).collect::<Vec<_>>().join("\n").replace("-0.000000", "0.000000")
        };
        for (a, b) in [
            ("x q[-1];", "x q[3];"),
            ("h q[-3:-2];", "h q[1:2];"),
            // The quotient of two integers is an integer, unless one of them is not.
            ("rx(5 / 2) q[0];", "rx(2) q[0];"),
            ("rx(n / 2) q[0];", "rx(2) q[0];"),
            ("rx(5 / 2.0) q[0];", "rx(2.5) q[0];"),
            ("rx(float(n) / 2) q[0];", "rx(2.5) q[0];"),
            ("rx(pi / 2) q[0];", "rx(1.5707963267948966) q[0];"),
            ("rx(int(2.9)) q[0];", "rx(2) q[0];"),
            ("gate r(n) a { rx(n / 2) a; } r(5) q[0];", "rx(2.5) q[0];"),
            // Powers.
            ("pow(1/2) @ x q[0];", "sx q[0];"),
            ("pow(0.5) @ s q[0];", "t q[0];"),
            ("pow(-2) @ t q[0];", "tdg q[0]; tdg q[0];"),
            ("pow(0.5) @ negctrl @ s q[0], q[1];", "negctrl @ t q[0], q[1];"),
            ("ctrl @ pow(0) @ x q[0], q[1];", ""),
            // A global phase is a phase on its controls.
            ("inv @ ctrl @ gphase(0.3) q[2];", "p(-0.3) q[2];"),
            ("ctrl @ pow(3) @ gphase(0.5) q[2];", "p(1.5) q[2];"),
            ("ctrl(2) @ gphase(0.3) q[1], q[2];", "cp(0.3) q[1], q[2];"),
            ("negctrl @ gphase(0.3) q[2];", "x q[2]; p(0.3) q[2]; x q[2];"),
            ("gate g a { ctrl @ gphase(0.3) a; } g q[1];", "p(0.3) q[1];"),
        ] {
            assert_eq!(ops(a), ops(b), "{a}  ≠  {b}");
        }
        // In OpenQASM 2 the same expression is a real number.
        let two = compile("OPENQASM 2.0;\nqreg q[1];\nrx(5/2) q[0];", &CompileOptions::exact()).unwrap();
        assert!(matches!(&two.ops[0].kind, OpKind::Gate { m, .. } if (m[0][0].re - 1.25f64.cos()).abs() < 1e-9));
        let e = compile("OPENQASM 3.0;\nqubit[2] q;\npow(0.5) @ swap q[0], q[1];", &CompileOptions::exact()).unwrap_err();
        assert!(e.msg.contains("fractional power") && e.line == 3, "{e}");
    }

    #[test]
    fn qasm_outside_the_subset_gives_line_and_column() {
        let cases: [(&str, (u32, u32), &str); 11] = [
            ("OPENQASM 3.0;\nqubit q;\nwhile (true) { x q; }", (3, 1), "infinite loop"),
            ("OPENQASM 3.0;\nqubit q;\ndelay[10im] q;", (3, 7), "is not a time unit"),
            ("OPENQASM 3.0;\nqubit q;\ndef f(qubit a) -> bit { x a; }", (3, 1), "returns a value"),
            ("OPENQASM 3.0;\nqubit q;\nint n;\nwhile (n < 2) { break; }", (4, 17), "`break`"),
            ("OPENQASM 3.0;\nqubit q;\nfloat x = 1.0;\nx = 2.0;", (3, 1), "only integers"),
            ("OPENQASM 3.0;\nqubit q;\narray[int[8], 2, 2] m;", (3, 1), "more than one dimension"),
            ("OPENQASM 3.0;\nqubit q;\n  foo q;", (3, 3), "undefined gate `foo`"),
            ("OPENQASM 3.0;\nqubit q;\nmeasure q;", (3, 1), "without a destination"),
            ("OPENQASM 3.0;\nqubit[2] q;\ngate g a { h b; }", (3, 14), "`b` is not one of them"),
            ("OPENQASM 3.0;\nqubit[2] q;\nctrl(2) @ x q[0], q[1];", (3, 1), "control"),
            ("OPENQASM 1.0;\nqubit q;", (1, 1), "version"),
        ];
        for (src, (line, col), needle) in cases {
            let e = compile(src, &CompileOptions::exact()).unwrap_err();
            assert_eq!((e.line, e.col), (line, col), "{src:?} → {e}");
            assert!(e.msg.contains(needle), "{src:?} → {e}");
        }
    }

    /// OpenQASM does not say which sign the remainder of a negative number has: what is
    /// exported must not depend on it, and it is left alone when it cannot be negative.
    #[test]
    fn exported_remainders_do_not_depend_on_their_sign() {
        let src = "qreg q[2]; creg c[2]; int i = 0; int down = 5; int a[4];
            while (i < 6) { if (i % 2 == 0) { x q[0]; } a[(i - 3) % 4] = down; down = down - 1; if (down % 3 == 2) { x q[1]; } i = i + 1; }
            if (c % 2 == 1) { x q[1]; } measure q -> c;";
        let readable = readable_or_reason(src, CompileEnv::default()).unwrap().unwrap().text;
        let exact = export_qasm(src, CompileEnv::default()).unwrap();
        for text in ["i % 2 ==", "a[((i - 3) % 4 + 4) % 4] =", "(down % 3 + 3) % 3 =="] {
            assert!(readable.contains(text), "{text} in:\n{readable}");
        }
        for text in ["((i % 2) ==", "a[(((i - 3) % 4) + 4) % 4] =", "(((down % 3) + 3) % 3) =="] {
            assert!(exact.contains(text), "{text} in:\n{exact}");
        }
        assert_eq!((readable.matches('%').count(), exact.matches('%').count()), (6, 6), "{readable}{exact}");
        // A countdown stops at 0, unless something else changes the variable on the way.
        for (body, sign) in [("n = n - 1; if (n % 2 == 1) { x q[0]; }", false), ("if (n % 2 == 1) { x q[0]; } n = n - 1;", false), ("if (c == 1) { m = 2; } n = n - 1; m = n % 2;", false),
            ("n = n - 2; m = n % 2;", true), ("n = n - 1; n = n - 1; m = n % 2;", true), ("if (c == 1) { n = n - 1; } n = n - 1; m = n % 2;", true), ("while (m < 1) { n = n - 1; m = m + 1; } m = n % 2;", true)] {
            let src = format!("qreg q[2]; creg c[2]; int n = 3; int m = 0; while (n > 0) {{ {body} }} measure q -> c;");
            let text = export_qasm(&src, CompileEnv::default()).unwrap();
            assert_eq!(text.contains("+ 2) % 2"), sign, "{text}");
        }
    }

    #[test]
    fn exported_qasm_is_readable_and_compiles_again() {
        let src = "param k = 2; qreg q[3]; creg c[1]; h q[0]; rz(pi/4) q[1]; phase(pi/k) q[2]; ctrl(q[0], q[1]) x q[2]; qft q; \
                   breakpoint \"halfway\"; measure_reset q[0] -> c[0]; if (c[0] == 1) { y q[1]; swap q[1], q[2]; }";
        let text = export_qasm(src, CompileEnv::default()).unwrap();
        for needle in ["OPENQASM 3.0;", "qubit[3] q;", "bit[1] c;", "h q[0];", "rz(pi/4) q[1];", "s q[2];", "ccx q[0], q[1], q[2];", "cp(pi/2) q[1], q[2];",
                       "// @qr2 breakpoint \"halfway\"", "c[0] = measure q[0];", "reset q[0];", "if (c[0] == true) {", "  y q[1];", "// param k = 2"] {
            assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
        }
        // What is exported is OpenQASM that this same compiler accepts again.
        let again = compile(&text, &CompileOptions::exact()).unwrap();
        assert_eq!(again.n_qubits, 3);
    }

    /// Name errors propose the closest correction.
    #[test]
    fn errors_suggest_the_correction() {
        let msg = |src: &str| compile(src, &CompileOptions::exact()).unwrap_err().msg;
        let cases = [
            ("qreg q[2]; cnto q[0], q[1];", "did you mean `cnot`?"),
            ("qreg q[2]; H q[0];", "did you mean `h`?"),
            ("qreg q[1]; hadamard q[0];", "did you mean `h`?"),
            ("qreg q[1]; not q[0];", "did you mean `x`?"),
            ("qreg q[3]; toffolli q[0], q[1], q[2];", "did you mean `toffoli`?"),
            ("qreg q[1]; creg c[1]; mesure q -> c;", "did you mean `measure`?"),
            ("qreg data[2]; h dat[0];", "did you mean `data`?"),
            ("qreg q[1]; creg result[1]; measure q -> resul;", "did you mean `result`?"),
            ("let theta = 0.3; qreg q[1]; rx(thta) q[0];", "did you mean `theta`?"),
            ("qreg q[1]; rx(sqr(2)) q[0];", "did you mean `sqrt`?"),
            ("qreg q[1]; rx(log(2)) q[0];", "did you mean `ln`?"),
            ("def rotate(a) q { rx(a) q; } qreg q[1]; rotatte(0.1) q[0];", "did you mean `rotate`?"),
        ];
        for (src, hint) in cases {
            let m = msg(src);
            assert!(m.contains(hint), "`{src}` → {m}");
        }
        // With nothing similar, no suggestion is made up.
        assert!(!msg("qreg q[1]; zzzzzz q[0];").contains("did you mean"));
        assert!(!msg("qreg q[1]; rx(foo) q[0];").contains("did you mean"));
        // One wrong letter is not enough to guess between h, x, y, z, s, t.
        assert!(!msg("qreg q[1]; w q[0];").contains("did you mean"));
    }
}
