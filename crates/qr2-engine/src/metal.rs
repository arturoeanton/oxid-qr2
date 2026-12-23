//! `MetalZeroCopyBackend`: statevector on the Apple Silicon GPU **without copies**.
//!
//! ## Why GPU, and why "zero-copy"
//! Simulating a statevector is a **memory bandwidth** problem, not a compute
//! one: each gate reads and writes the whole state to do a handful of
//! multiplications. On a classic PC the GPU has its own VRAM, and the state has
//! to be copied back and forth over PCIe every time the CPU wants to look at it
//! (measurement, collapse, telemetry). On Apple Silicon memory is
//! **unified**: CPU and GPU see the same physical pages.
//!
//! This backend allocates the state with page alignment (16 KiB on Apple's
//! ARM64) and wraps it with `newBufferWithBytesNoCopy`: the `MTLBuffer` is a
//! *view* of our memory. Gates run as compute kernels on the GPU; telemetry,
//! measurement and collapse use the same CPU SoA kernels directly on those
//! bytes. Zero `memcpy`.
//!
//! ## Batching
//! Enqueuing a command buffer costs tens of microseconds: sending one per gate
//! would waste the GPU. `apply_batch` encodes **all** the gates of the batch
//! into a single `MTLCommandBuffer` (the `dispatch` calls of one encoder run
//! serially, so the order is guaranteed) and synchronizes only once, at the
//! end.
//!
//! The GPU has far more arithmetic than memory bandwidth, so one trip through
//! memory per gate would waste it too. As on the CPU, the gates are grouped into
//! sweeps (see `sweep.rs`): each threadgroup applies all the gates of a sweep on
//! a piece of the state in its own fast memory.
//!
//! ## Norm drift
//! Metal has no `double`: the kernel does the products in `f32` (the CPU uses
//! intermediate `f64`). Mitigations: (1) matrices are fused in `f64` and
//! rounded only once; (2) every `RENORM_EVERY` gates `||ψ||²` is measured on
//! the CPU with `f64` accumulators and, if it has moved away from 1, the state
//! is rescaled; (3) the residual drift is reported in the telemetry.

use crate::kernels::*;
use crate::sweep::{plan, Sweep};
use crate::soa::{reject_non_gate, snapshot_slices};
use crate::telemetry::Snapshot;
use crate::{BackendKind, EngineError, StateBackend};
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::{
    MTLBuffer, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder, MTLCommandQueue, MTLComputeCommandEncoder,
    MTLComputePipelineState, MTLCreateSystemDefaultDevice, MTLDevice, MTLLibrary, MTLResourceOptions, MTLSize,
};
use qr2_lang::math::*;
use qr2_lang::OpKind;
use rayon::prelude::*;
use std::alloc::{alloc_zeroed, dealloc, Layout};
use std::ptr::NonNull;
use std::sync::OnceLock;

type Pipeline = Retained<ProtocolObject<dyn MTLComputePipelineState>>;

/// Apple Silicon page size: `newBufferWithBytesNoCopy` requires the pointer
/// and the length to be multiples of the page.
const PAGE: usize = 16 * 1024;
/// How often, in gates, the norm is checked (and corrected).
const RENORM_EVERY: usize = 2048;

/// The compute kernels, in Metal Shading Language.
///
/// Same indexing as on the CPU: flat, 1D and bitwise. The grid's thread `gid`
/// is the *group* number; inserting zeros at the positions of the active
/// qubits gives the base index, and the other members of the group come from
/// setting those bits. Different groups share no amplitudes, so there are no
/// races between GPU threads.
const SHADER: &str = r#"
#include <metal_stdlib>
using namespace metal;

struct Gate1 { uint t; uint cmask; float m[8]; };

// 1-qubit gate with a control mask: [a0'; a1'] = M · [a0; a1].
kernel void gate1(device float* re [[buffer(0)]], device float* im [[buffer(1)]],
                  constant Gate1& p [[buffer(2)]], uint gid [[thread_position_in_grid]]) {
    uint low = gid & ((1u << p.t) - 1u);
    uint i0 = ((gid >> p.t) << (p.t + 1u)) | low;
    if ((i0 & p.cmask) != p.cmask) return;
    uint i1 = i0 | (1u << p.t);
    float ar = re[i0], ai = im[i0], br = re[i1], bi = im[i1];
    re[i0] = fma(p.m[0], ar, fma(-p.m[1], ai, fma(p.m[2], br, -p.m[3] * bi)));
    im[i0] = fma(p.m[0], ai, fma( p.m[1], ar, fma(p.m[2], bi,  p.m[3] * br)));
    re[i1] = fma(p.m[4], ar, fma(-p.m[5], ai, fma(p.m[6], br, -p.m[7] * bi)));
    im[i1] = fma(p.m[4], ai, fma( p.m[5], ar, fma(p.m[6], bi,  p.m[7] * br)));
}

struct GateK { uint k; uint sorted[4]; uint offs[16]; float m[512]; };

// Dense unitary on k <= 4 qubits (fused 4x4, 8x8, 16x16 blocks).
kernel void gatek(device float* re [[buffer(0)]], device float* im [[buffer(1)]],
                  constant GateK& p [[buffer(2)]], uint gid [[thread_position_in_grid]]) {
    uint base = gid;
    for (uint j = 0; j < p.k; j++) {
        uint q = p.sorted[j];
        uint low = base & ((1u << q) - 1u);
        base = ((base >> q) << (q + 1u)) | low;
    }
    uint dim = 1u << p.k;
    float vr[16];
    float vi[16];
    for (uint j = 0; j < dim; j++) {
        vr[j] = re[base | p.offs[j]];
        vi[j] = im[base | p.offs[j]];
    }
    for (uint row = 0; row < dim; row++) {
        float sr = 0.0f, si = 0.0f;
        for (uint col = 0; col < dim; col++) {
            float cr = p.m[2u * (row * 16u + col)];
            float ci = p.m[2u * (row * 16u + col) + 1u];
            // fma: a single rounding per term (same as in `gate1`).
            sr = fma(cr, vr[col], fma(-ci, vi[col], sr));
            si = fma(cr, vi[col], fma( ci, vr[col], si));
        }
        re[base | p.offs[row]] = sr;
        im[base | p.offs[row]] = si;
    }
}

struct Sweep { uint high[6]; uint ops; };
struct Op { uint k; uint cmask; uint q[4]; uint at; };

inline uint spread(uint i, uint q) { return ((i >> q) << (q + 1u)) | (i & ((1u << q) - 1u)); }

// Many gates in one trip through memory (see `sweep.rs`): each threadgroup copies
// 2^12 amplitudes to its own fast memory, applies all the gates there and copies
// them back. Bits 0-5 of the local index are the lowest qubits; 6-11, `high`.
kernel void sweep(device float* re [[buffer(0)]], device float* im [[buffer(1)]],
                  constant Sweep& s [[buffer(2)]], device const Op* ops [[buffer(3)]],
                  device const float2* m [[buffer(4)]],
                  threadgroup float2* v [[threadgroup(0)]],
                  uint group [[threadgroup_position_in_grid]], uint t [[thread_index_in_threadgroup]],
                  uint width [[threads_per_threadgroup]]) {
    uint base = group << 6;
    for (uint j = 0; j < 6; j++) base = spread(base, s.high[j]);
    uint offs[64];
    for (uint i = 0; i < 64; i++) {
        uint o = 0;
        for (uint j = 0; j < 6; j++) o |= ((i >> j) & 1u) << s.high[j];
        offs[i] = base | o;
    }
    for (uint i = t; i < 4096; i += width) {
        uint at = offs[i >> 6] | (i & 63u);
        v[i] = float2(re[at], im[at]);
    }
    for (uint n = 0; n < s.ops; n++) {
        threadgroup_barrier(mem_flags::mem_threadgroup);
        Op op = ops[n];
        device const float2* c = m + op.at;
        if (op.k == 1) {
            float2 c0 = c[0], c1 = c[1], c2 = c[2], c3 = c[3];
            for (uint g = t; g < 2048; g += width) {
                uint i0 = spread(g, op.q[0]);
                if ((i0 & op.cmask) != op.cmask) continue;
                uint i1 = i0 | (1u << op.q[0]);
                float2 a = v[i0], b = v[i1];
                v[i0] = fma(c0.x, a, fma(c0.y, float2(-a.y, a.x), fma(c1.x, b, c1.y * float2(-b.y, b.x))));
                v[i1] = fma(c2.x, a, fma(c2.y, float2(-a.y, a.x), fma(c3.x, b, c3.y * float2(-b.y, b.x))));
            }
        } else if (op.k == 2) {
            // `q` in order for `spread`; the matrix comes already in that order.
            float4 cr[4], ci[4];
            for (uint r = 0; r < 4; r++) {
                cr[r] = float4(c[4 * r].x, c[4 * r + 1].x, c[4 * r + 2].x, c[4 * r + 3].x);
                ci[r] = float4(c[4 * r].y, c[4 * r + 1].y, c[4 * r + 2].y, c[4 * r + 3].y);
            }
            uint lo = 1u << op.q[0], hi = 1u << op.q[1];
            for (uint g = t; g < 1024; g += width) {
                uint i0 = spread(spread(g, op.q[0]), op.q[1]);
                float2 a = v[i0], b = v[i0 | lo], d = v[i0 | hi], e = v[i0 | lo | hi];
                float4 x = float4(a.x, b.x, d.x, e.x), y = float4(a.y, b.y, d.y, e.y);
                v[i0] = float2(dot(cr[0], x) - dot(ci[0], y), dot(cr[0], y) + dot(ci[0], x));
                v[i0 | lo] = float2(dot(cr[1], x) - dot(ci[1], y), dot(cr[1], y) + dot(ci[1], x));
                v[i0 | hi] = float2(dot(cr[2], x) - dot(ci[2], y), dot(cr[2], y) + dot(ci[2], x));
                v[i0 | lo | hi] = float2(dot(cr[3], x) - dot(ci[3], y), dot(cr[3], y) + dot(ci[3], x));
            }
        } else {
            uint dim = 1u << op.k;
            for (uint g = t; g < (4096u >> op.k); g += width) {
                uint i0 = g;
                for (uint j = 0; j < op.k; j++) i0 = spread(i0, op.q[j]);
                float2 x[16];
                uint at[16];
                for (uint j = 0; j < dim; j++) {
                    at[j] = i0;
                    for (uint b = 0; b < op.k; b++) at[j] |= ((j >> b) & 1u) << op.q[b];
                    x[j] = v[at[j]];
                }
                for (uint r = 0; r < dim; r++) {
                    float2 sum = 0.0f;
                    for (uint l = 0; l < dim; l++) {
                        float2 w = c[r * dim + l];
                        sum = fma(w.x, x[l], fma(w.y, float2(-x[l].y, x[l].x), sum));
                    }
                    v[at[r]] = sum;
                }
            }
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    for (uint i = t; i < 4096; i += width) {
        uint at = offs[i >> 6] | (i & 63u);
        re[at] = v[i].x;
        im[at] = v[i].y;
    }
}
"#;

/// Qubits of a sweep's buffer, and how many of them are the lowest ones: 2^12
/// amplitudes fill the 32 KB that a threadgroup has. Same numbers as in the shader.
const LOCAL: usize = 12;
const LOW: usize = 6;

#[repr(C)]
struct SweepParams {
    high: [u32; LOCAL - LOW],
    ops: u32,
}

/// A gate inside a sweep, on local qubits in ascending order.
#[repr(C)]
#[derive(Clone, Copy)]
struct SweepOp {
    k: u32,
    cmask: u32,
    q: [u32; 4],
    /// Where its matrix starts.
    at: u32,
}

/// The gates of a sweep in the format of the shader, and their matrices.
fn encode_sweep(ops: &[&OpKind], high: &[usize]) -> (Vec<SweepOp>, Vec<[f32; 2]>) {
    let (mut out, mut matrices) = (Vec::new(), Vec::new());
    let mut push = |qubits: &[u32], cmask: usize, m: &[C64]| {
        // The matrix is reordered so that its qubits go from lowest to highest.
        let k = qubits.len();
        let mut order: Vec<usize> = (0..k).collect();
        order.sort_by_key(|&j| qubits[j]);
        let from = |i: usize| order.iter().enumerate().fold(0, |x, (new, &old)| x | (i >> new & 1) << old);
        let mut q = [0; 4];
        order.iter().enumerate().for_each(|(new, &old)| q[new] = qubits[old]);
        out.push(SweepOp { k: k as u32, cmask: cmask as u32, q, at: matrices.len() as u32 });
        let dim = 1usize << k;
        matrices.extend((0..dim * dim).map(|i| m[from(i / dim) * dim + from(i % dim)]).map(|c| [c.re as f32, c.im as f32]));
    };
    for op in ops {
        match crate::sweep::remap(op, &|q| high.iter().position(|&h| h == q as usize).map_or(q, |r| (LOW + r) as u32)) {
            OpKind::Gate { m, target, controls, .. } => push(&[target], mask_of(&controls), m.as_flattened()),
            OpKind::Gate2 { a, b, m } => push(&[a, b], 0, m.as_flattened()),
            OpKind::GateK { qubits, m } => push(&qubits, 0, &m),
            OpKind::Swap { a, b, controls } if controls.is_empty() => push(&[a, b], 0, mat4_swap().as_flattened()),
            OpKind::Swap { a, b, controls } => {
                let (c, x) = (mask_of(&controls), gate_x());
                for (from, to) in [(a, b), (b, a), (a, b)] {
                    push(&[to], c | 1 << from, x.as_flattened());
                }
            }
            _ => unreachable!("filtered with `fits`"),
        }
    }
    (out, matrices)
}

#[repr(C)]
struct Gate1Params {
    t: u32,
    cmask: u32,
    m: [f32; 8],
}

#[repr(C)]
struct GateKParams {
    k: u32,
    sorted: [u32; 4],
    offs: [u32; 16],
    m: [f32; 512],
}

/// Page-aligned memory, owned by us and shared with the GPU.
struct PageBuf {
    ptr: *mut f32,
    len: usize,
    layout: Layout,
}

// SAFETY: this is our own memory with no aliasing outside this backend; access
// is serialized with `&mut self` and with `waitUntilCompleted` before CPU reads.
unsafe impl Send for PageBuf {}

impl PageBuf {
    fn new(len: usize) -> Result<Self, EngineError> {
        let bytes = (len * 4).next_multiple_of(PAGE);
        let layout = Layout::from_size_align(bytes, PAGE).map_err(|e| EngineError(e.to_string()))?;
        // SAFETY: layout of non-zero size; freed in Drop with the same layout.
        let ptr = unsafe { alloc_zeroed(layout) } as *mut f32;
        if ptr.is_null() {
            return Err(EngineError(format!("could not allocate {bytes} page-aligned bytes")));
        }
        Ok(PageBuf { ptr, len, layout })
    }
    fn slice(&self) -> &[f32] {
        // SAFETY: `ptr` points to `len` initialized f32, alive as long as `self` lives.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
    fn slice_mut(&mut self) -> &mut [f32] {
        // SAFETY: same, with exclusivity guaranteed by `&mut self`.
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

impl Drop for PageBuf {
    fn drop(&mut self) {
        // SAFETY: same pointer and layout as in `new`.
        unsafe { dealloc(self.ptr as *mut u8, self.layout) }
    }
}

/// Compiled shaders. Compiling them takes tens of milliseconds: once per process.
struct Kernels([Pipeline; 3]);

// SAFETY: Apple documents `MTLComputePipelineState` as immutable and thread-safe.
unsafe impl Send for Kernels {}
unsafe impl Sync for Kernels {}

fn kernels(device: &ProtocolObject<dyn MTLDevice>) -> Result<[Pipeline; 3], EngineError> {
    static COMPILED: OnceLock<Kernels> = OnceLock::new();
    if let Some(done) = COMPILED.get() {
        return Ok(done.0.clone());
    }
    let library = device
        .newLibraryWithSource_options_error(&NSString::from_str(SHADER), None)
        .map_err(|e| EngineError(format!("error compiling the Metal kernels: {}", e.localizedDescription())))?;
    let pipeline = |name: &str| -> Result<Pipeline, EngineError> {
        let f = library.newFunctionWithName(&NSString::from_str(name)).ok_or_else(|| EngineError(format!("Metal kernel `{name}` not found")))?;
        device.newComputePipelineStateWithFunction_error(&f).map_err(|e| EngineError(e.localizedDescription().to_string()))
    };
    let built = Kernels([pipeline("gate1")?, pipeline("gatek")?, pipeline("sweep")?]);
    Ok(COMPILED.get_or_init(|| built).0.clone())
}

/// The backend's Metal objects.
struct Gpu {
    buf_re: Retained<ProtocolObject<dyn MTLBuffer>>,
    buf_im: Retained<ProtocolObject<dyn MTLBuffer>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    gate1: Pipeline,
    gatek: Pipeline,
    sweep: Pipeline,
}

// SAFETY: Apple documents `MTLBuffer`, `MTLCommandQueue` and
// `MTLComputePipelineState` as thread-safe; besides, this backend only uses
// them through `&mut self`, never from two threads at once.
unsafe impl Send for Gpu {}

pub struct MetalZeroCopyBackend {
    n: usize,
    // Order matters! Fields are dropped in declaration order: the `MTLBuffer`s
    // (views) must die before the memory they wrap.
    gpu: Gpu,
    re: PageBuf,
    im: PageBuf,
    since_renorm: usize,
    device_name: String,
}

impl MetalZeroCopyBackend {
    /// Is there a usable Metal GPU on this machine?
    pub fn available() -> bool {
        MTLCreateSystemDefaultDevice().is_some()
    }

    pub fn new(n: usize) -> Result<Self, EngineError> {
        if n == 0 || n > 30 {
            return Err(EngineError(format!("Metal Zero-Copy supports 1 to 30 qubits (requested: {n})")));
        }
        let device = MTLCreateSystemDefaultDevice().ok_or_else(|| EngineError("no Metal device available".into()))?;
        let len = 1usize << n;
        let (mut re, im) = (PageBuf::new(len)?, PageBuf::new(len)?);
        if re.layout.size() > device.maxBufferLength() {
            return Err(EngineError(format!(
                "the state ({} MB per component) exceeds this GPU's maximum MTLBuffer ({} MB)",
                re.layout.size() >> 20,
                device.maxBufferLength() >> 20
            )));
        }
        re.slice_mut()[0] = 1.0;
        let wrap = |b: &PageBuf| {
            let ptr = NonNull::new(b.ptr.cast()).expect("PageBuf is never null");
            // SAFETY: page-aligned pointer and length, memory alive until after the
            // MTLBuffer is destroyed (see field order), no deallocator: the memory
            // remains ours.
            unsafe { device.newBufferWithBytesNoCopy_length_options_deallocator(ptr, b.layout.size(), MTLResourceOptions::StorageModeShared, None) }
                .ok_or_else(|| EngineError("Metal rejected the zero-copy shared buffer".into()))
        };
        let (buf_re, buf_im) = (wrap(&re)?, wrap(&im)?);
        let [gate1, gatek, sweep] = kernels(&device)?;
        let queue = device.newCommandQueue().ok_or_else(|| EngineError("could not create the Metal command queue".into()))?;
        let gpu = Gpu { buf_re, buf_im, queue, gate1, gatek, sweep };
        Ok(MetalZeroCopyBackend { n, gpu, re, im, since_renorm: 0, device_name: device.name().to_string() })
    }

    /// Name of the GPU (to show in the UI).
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// Measures `||ψ||²` on the CPU (f64) and rescales if the GPU's f32 arithmetic shifted it.
    fn renormalize(&mut self) {
        self.since_renorm = 0;
        let [p0, p1] = populations(self.re.slice(), self.im.slice(), 0, true);
        let norm = p0 + p1;
        if norm > 0.0 && (norm - 1.0).abs() > 1e-7 {
            let s = (1.0 / norm.sqrt()) as f32;
            self.re.slice_mut().par_iter_mut().for_each(|v| *v *= s);
            self.im.slice_mut().par_iter_mut().for_each(|v| *v *= s);
        }
    }
}

impl StateBackend for MetalZeroCopyBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Metal
    }
    fn num_qubits(&self) -> usize {
        self.n
    }
    fn reset(&mut self) {
        self.re.slice_mut().par_iter_mut().for_each(|v| *v = 0.0);
        self.im.slice_mut().par_iter_mut().for_each(|v| *v = 0.0);
        self.re.slice_mut()[0] = 1.0;
        self.since_renorm = 0;
    }
    fn apply(&mut self, op: &OpKind) -> Result<(), EngineError> {
        self.apply_batch(&[op])
    }
    fn apply_batch(&mut self, ops: &[&OpKind]) -> Result<(), EngineError> {
        if let Some(bad) = ops.iter().find(|op| !fits(op, self.n)) {
            return Err(reject_non_gate(bad));
        }
        if ops.is_empty() {
            return Ok(());
        }
        let len = 1usize << self.n;
        let gpu = &self.gpu;
        let status = autoreleasepool(|_| {
            let cmd = gpu.queue.commandBuffer()?;
            let enc = cmd.computeCommandEncoder()?;
            // SAFETY: indices 0 and 1 are the `[[buffer(n)]]` declared in the shader.
            unsafe {
                enc.setBuffer_offset_atIndex(Some(&gpu.buf_re), 0, 0);
                enc.setBuffer_offset_atIndex(Some(&gpu.buf_im), 0, 1);
            }
            let dispatch = |pipe: &Pipeline, groups: usize| {
                let width = pipe.maxTotalThreadsPerThreadgroup().min(groups);
                enc.dispatchThreads_threadsPerThreadgroup(MTLSize { width: groups, height: 1, depth: 1 }, MTLSize { width, height: 1, depth: 1 });
            };
            let gate1 = |m: &Mat2, t: u32, cmask: usize| {
                let mut p = Gate1Params { t, cmask: cmask as u32, m: [0.0; 8] };
                for (i, c) in m.iter().flatten().enumerate() {
                    (p.m[2 * i], p.m[2 * i + 1]) = (c.re as f32, c.im as f32);
                }
                enc.setComputePipelineState(&gpu.gate1);
                // SAFETY: `setBytes` copies `length` bytes of the struct into the command
                // buffer before returning; `p` is `repr(C)` and matches the shader's `Gate1`.
                unsafe { enc.setBytes_length_atIndex(NonNull::from(&p).cast(), std::mem::size_of::<Gate1Params>(), 2) };
                dispatch(&gpu.gate1, len / 2);
            };
            let gatek = |qubits: &[u32], m: &[C64]| {
                let (k, dim) = (qubits.len(), 1usize << qubits.len());
                let mut p = Box::new(GateKParams { k: k as u32, sorted: [0; 4], offs: [0; 16], m: [0.0; 512] });
                p.sorted[..k].copy_from_slice(qubits);
                p.sorted[..k].sort_unstable();
                for j in 0..dim {
                    p.offs[j] = qubits.iter().enumerate().fold(0, |a, (b, &q)| a | (((j >> b) & 1) as u32) << q);
                    for col in 0..dim {
                        let c = m[j * dim + col];
                        (p.m[2 * (j * 16 + col)], p.m[2 * (j * 16 + col) + 1]) = (c.re as f32, c.im as f32);
                    }
                }
                enc.setComputePipelineState(&gpu.gatek);
                // SAFETY: same as `gate1`, with the layout of `GateK`.
                unsafe { enc.setBytes_length_atIndex(NonNull::from(&*p).cast(), std::mem::size_of::<GateKParams>(), 2) };
                dispatch(&gpu.gatek, len >> k);
            };
            let apply_sweep = |sweep: &Sweep| -> Option<()> {
                // The local index always has 12 bits: free qubits fill the gap.
                let mut high = sweep.high.clone();
                high.extend((LOW..self.n).filter(|q| !sweep.high.contains(q)).take(LOCAL - LOW - sweep.high.len()));
                high.sort_unstable();
                let (list, matrices) = encode_sweep(&sweep.ops, &high);
                let p = SweepParams { high: std::array::from_fn(|j| high[j] as u32), ops: list.len() as u32 };
                let share = |bytes: *const std::ffi::c_void, len: usize| {
                    // SAFETY: the buffer copies `len` bytes of a live slice of plain numbers.
                    unsafe { gpu.queue.device().newBufferWithBytes_length_options(NonNull::new(bytes.cast_mut())?, len, MTLResourceOptions::StorageModeShared) }
                };
                let list_buf = share(list.as_ptr().cast(), std::mem::size_of_val(&list[..]))?;
                let matrix_buf = share(matrices.as_ptr().cast(), std::mem::size_of_val(&matrices[..]))?;
                enc.setComputePipelineState(&gpu.sweep);
                // SAFETY: indices and layouts of the shader's `sweep`; the encoder
                // retains the buffers until the commands finish.
                unsafe {
                    enc.setBytes_length_atIndex(NonNull::from(&p).cast(), std::mem::size_of::<SweepParams>(), 2);
                    enc.setBuffer_offset_atIndex(Some(&list_buf), 0, 3);
                    enc.setBuffer_offset_atIndex(Some(&matrix_buf), 0, 4);
                    enc.setThreadgroupMemoryLength_atIndex(8 << LOCAL, 0);
                }
                let width = gpu.sweep.maxTotalThreadsPerThreadgroup().min(256);
                enc.dispatchThreadgroups_threadsPerThreadgroup(MTLSize { width: len >> LOCAL, height: 1, depth: 1 }, MTLSize { width, height: 1, depth: 1 });
                Some(())
            };
            let apply_one = |op: &OpKind| {
                match op {
                    OpKind::Gate { m, target, controls, .. } => gate1(m, *target, mask_of(controls)),
                    OpKind::Gate2 { a, b, m } => {
                        let flat: Vec<C64> = m.iter().flatten().copied().collect();
                        gatek(&[*a, *b], &flat);
                    }
                    OpKind::GateK { qubits, m } => gatek(qubits, m),
                    OpKind::Swap { a, b, controls } => {
                        let (c, x) = (mask_of(controls), gate_x());
                        gate1(&x, *b, c | 1 << a);
                        gate1(&x, *a, c | 1 << b);
                        gate1(&x, *b, c | 1 << a);
                    }
                    _ => unreachable!("filtered above with `fits`"),
                }
            };
            // Each sweep is one dispatch; gates that share it with nobody go on their own.
            let mut encoded = Some(());
            if self.n < LOCAL {
                ops.iter().for_each(|op| apply_one(op));
            } else {
                encoded = plan(ops, LOW, LOCAL - LOW).iter().try_for_each(|sweep| match sweep.ops[..] {
                    [one] => {
                        apply_one(one);
                        Some(())
                    }
                    _ => apply_sweep(sweep),
                });
            }
            // Always, even if something failed: Metal aborts the process otherwise.
            enc.endEncoding();
            encoded?;
            cmd.commit();
            // The batch's only synchronization: after this the CPU can read the same
            // pages without copying anything.
            cmd.waitUntilCompleted();
            Some(cmd.status())
        });
        if status != Some(MTLCommandBufferStatus::Completed) {
            return Err(EngineError(format!("the Metal command buffer did not complete (status {status:?})")));
        }
        self.since_renorm += ops.len();
        if self.since_renorm >= RENORM_EVERY {
            self.renormalize();
        }
        Ok(())
    }
    fn prob_one(&mut self, q: usize) -> f64 {
        let [p0, p1] = populations(self.re.slice(), self.im.slice(), q, true);
        p1 / (p0 + p1).max(1e-300)
    }
    fn collapse(&mut self, q: usize, outcome: u8) {
        let [p0, p1] = populations(self.re.slice(), self.im.slice(), q, true);
        // The collapse renormalizes by 1/√p: it also absorbs the accumulated drift.
        collapse(self.re.slice_mut(), self.im.slice_mut(), q, outcome, if outcome == 0 { p0 } else { p1 }, true);
        self.since_renorm = 0;
    }
    fn snapshot(&mut self, top_k: usize) -> Snapshot {
        snapshot_slices(self.re.slice(), self.im.slice(), top_k)
    }
    fn norm_sqr(&mut self) -> f64 {
        let [p0, p1] = populations(self.re.slice(), self.im.slice(), 0, true);
        p0 + p1
    }
    fn amplitude(&mut self, basis: u64) -> C64 {
        C64::new(self.re.slice()[basis as usize] as f64, self.im.slice()[basis as usize] as f64)
    }
    fn sample_basis(&mut self, draws: &[f64]) -> Option<Vec<u64>> {
        Some(sample_sorted(self.re.slice(), self.im.slice(), draws))
    }
    fn fork(&mut self) -> Option<Box<dyn StateBackend>> {
        let mut twin = MetalZeroCopyBackend::new(self.n).ok()?;
        twin.copy_from(self).then(|| Box::new(twin) as Box<dyn StateBackend>)
    }
    fn copy_from(&mut self, other: &mut dyn StateBackend) -> bool {
        let Some(other) = (other as &mut dyn std::any::Any).downcast_mut::<Self>().filter(|o| o.n == self.n) else { return false };
        for (to, from) in [(&mut self.re, &other.re), (&mut self.im, &other.im)] {
            to.slice_mut().par_chunks_mut(CHUNK).zip(from.slice().par_chunks(CHUNK)).for_each(|(t, f)| t.copy_from_slice(f));
        }
        self.since_renorm = other.since_renorm;
        true
    }
    fn memory_bytes(&self) -> usize {
        self.re.layout.size() + self.im.layout.size()
    }
}
