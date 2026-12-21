//! `MetalZeroCopyBackend`: statevector en la GPU de Apple Silicon **sin copias**.
//!
//! ## Por qué GPU, y por qué "zero-copy"
//! Simular un statevector es un problema de **ancho de banda de memoria**, no
//! de cómputo: cada compuerta lee y escribe todo el estado para hacer un
//! puñado de multiplicaciones. En una PC clásica la GPU tiene su propia VRAM y
//! hay que copiar el estado ida y vuelta por PCIe cada vez que la CPU quiere
//! mirarlo (medir, colapsar, telemetría). En Apple Silicon la memoria es
//! **unificada**: CPU y GPU ven las mismas páginas físicas.
//!
//! Este backend reserva el estado con alineación de página (16 KiB en ARM64
//! de Apple) y lo envuelve con `newBufferWithBytesNoCopy`: el `MTLBuffer` es
//! una *vista* de nuestra memoria. Las compuertas corren como kernels de
//! cómputo en la GPU; la telemetría, la medición y el colapso usan los mismos
//! kernels SoA de CPU directamente sobre esos bytes. Cero `memcpy`.
//!
//! ## Batching
//! Encolar un command buffer cuesta decenas de microsegundos: mandar uno por
//! compuerta desperdiciaría la GPU. `apply_batch` codifica **todas** las
//! compuertas del lote en un único `MTLCommandBuffer` (los `dispatch` de un
//! mismo encoder se ejecutan en serie, así que el orden está garantizado) y
//! sincroniza una sola vez al final.
//!
//! ## Deriva de norma
//! Metal no tiene `double`: el kernel hace los productos en `f32` (la CPU usa
//! `f64` intermedio). Mitigaciones: (1) las matrices se fusionan en `f64` y
//! se redondean una sola vez; (2) cada [`RENORM_EVERY`] compuertas se mide
//! `||ψ||²` en CPU con acumuladores `f64` y, si se apartó de 1, se reescala;
//! (3) la deriva residual se reporta en la telemetría.

use crate::kernels::*;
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

type Pipeline = Retained<ProtocolObject<dyn MTLComputePipelineState>>;

/// Tamaño de página de Apple Silicon: `newBufferWithBytesNoCopy` exige que el
/// puntero y la longitud sean múltiplos de la página.
const PAGE: usize = 16 * 1024;
/// Cada cuántas compuertas se verifica (y corrige) la norma.
const RENORM_EVERY: usize = 2048;

/// Los dos kernels de cómputo, en Metal Shading Language.
///
/// Indexación idéntica a la de CPU: plana, 1D y bitwise. El hilo `gid` de la
/// grilla es el número de *grupo*; insertando ceros en las posiciones de los
/// qubits activos se obtiene el índice base, y los demás miembros del grupo
/// salen de encender esos bits. Grupos distintos no comparten amplitudes, así
/// que no hay carreras entre hilos de GPU.
const SHADER: &str = r#"
#include <metal_stdlib>
using namespace metal;

struct Gate1 { uint t; uint cmask; float m[8]; };

// Compuerta de 1 qubit con máscara de controles: [a0'; a1'] = M · [a0; a1].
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

// Unitaria densa de k <= 4 qubits (bloques fusionados 4x4, 8x8, 16x16).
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
            // fma: un solo redondeo por término (igual que en `gate1`).
            sr = fma(cr, vr[col], fma(-ci, vi[col], sr));
            si = fma(cr, vi[col], fma( ci, vr[col], si));
        }
        re[base | p.offs[row]] = sr;
        im[base | p.offs[row]] = si;
    }
}
"#;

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

/// Memoria alineada a página, propiedad nuestra y compartida con la GPU.
struct PageBuf {
    ptr: *mut f32,
    len: usize,
    layout: Layout,
}

// SAFETY: es memoria propia sin aliasing fuera de este backend; el acceso se
// serializa con `&mut self` y con `waitUntilCompleted` antes de leer en CPU.
unsafe impl Send for PageBuf {}

impl PageBuf {
    fn new(len: usize) -> Result<Self, EngineError> {
        let bytes = (len * 4).next_multiple_of(PAGE);
        let layout = Layout::from_size_align(bytes, PAGE).map_err(|e| EngineError(e.to_string()))?;
        // SAFETY: layout de tamaño no nulo; se libera en Drop con el mismo layout.
        let ptr = unsafe { alloc_zeroed(layout) } as *mut f32;
        if ptr.is_null() {
            return Err(EngineError(format!("no se pudieron reservar {bytes} bytes alineados a página")));
        }
        Ok(PageBuf { ptr, len, layout })
    }
    fn slice(&self) -> &[f32] {
        // SAFETY: `ptr` apunta a `len` f32 inicializados y vivos mientras viva `self`.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
    fn slice_mut(&mut self) -> &mut [f32] {
        // SAFETY: ídem, con exclusividad garantizada por `&mut self`.
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

impl Drop for PageBuf {
    fn drop(&mut self) {
        // SAFETY: mismo puntero y layout que en `new`.
        unsafe { dealloc(self.ptr as *mut u8, self.layout) }
    }
}

/// Objetos Metal del backend.
struct Gpu {
    buf_re: Retained<ProtocolObject<dyn MTLBuffer>>,
    buf_im: Retained<ProtocolObject<dyn MTLBuffer>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    gate1: Pipeline,
    gatek: Pipeline,
}

// SAFETY: Apple documenta `MTLBuffer`, `MTLCommandQueue` y
// `MTLComputePipelineState` como seguros entre hilos; además este backend sólo
// los usa a través de `&mut self`, nunca desde dos hilos a la vez.
unsafe impl Send for Gpu {}

pub struct MetalZeroCopyBackend {
    n: usize,
    // ¡El orden importa! Los campos se destruyen en orden de declaración: los
    // `MTLBuffer` (vistas) deben morir antes que la memoria que envuelven.
    gpu: Gpu,
    re: PageBuf,
    im: PageBuf,
    since_renorm: usize,
    device_name: String,
}

impl MetalZeroCopyBackend {
    /// ¿Hay una GPU Metal utilizable en esta máquina?
    pub fn available() -> bool {
        MTLCreateSystemDefaultDevice().is_some()
    }

    pub fn new(n: usize) -> Result<Self, EngineError> {
        if n == 0 || n > 30 {
            return Err(EngineError(format!("Metal Zero-Copy soporta de 1 a 30 qubits (pedido: {n})")));
        }
        let device = MTLCreateSystemDefaultDevice().ok_or_else(|| EngineError("no hay dispositivo Metal disponible".into()))?;
        let len = 1usize << n;
        let (mut re, im) = (PageBuf::new(len)?, PageBuf::new(len)?);
        if re.layout.size() > device.maxBufferLength() {
            return Err(EngineError(format!(
                "el estado ({} MB por componente) supera el MTLBuffer máximo de esta GPU ({} MB)",
                re.layout.size() >> 20,
                device.maxBufferLength() >> 20
            )));
        }
        re.slice_mut()[0] = 1.0;
        let wrap = |b: &PageBuf| {
            let ptr = NonNull::new(b.ptr.cast()).expect("PageBuf nunca es nulo");
            // SAFETY: puntero y longitud alineados a página, memoria viva hasta
            // después de destruir el MTLBuffer (ver orden de campos), sin
            // deallocator: la memoria sigue siendo nuestra.
            unsafe { device.newBufferWithBytesNoCopy_length_options_deallocator(ptr, b.layout.size(), MTLResourceOptions::StorageModeShared, None) }
                .ok_or_else(|| EngineError("Metal rechazó el buffer compartido sin copia".into()))
        };
        let (buf_re, buf_im) = (wrap(&re)?, wrap(&im)?);
        let library = device
            .newLibraryWithSource_options_error(&NSString::from_str(SHADER), None)
            .map_err(|e| EngineError(format!("error compilando los kernels Metal: {}", e.localizedDescription())))?;
        let pipeline = |name: &str| -> Result<Pipeline, EngineError> {
            let f = library.newFunctionWithName(&NSString::from_str(name)).ok_or_else(|| EngineError(format!("kernel Metal `{name}` no encontrado")))?;
            device.newComputePipelineStateWithFunction_error(&f).map_err(|e| EngineError(e.localizedDescription().to_string()))
        };
        let queue = device.newCommandQueue().ok_or_else(|| EngineError("no se pudo crear la cola de comandos Metal".into()))?;
        let gpu = Gpu { buf_re, buf_im, queue, gate1: pipeline("gate1")?, gatek: pipeline("gatek")? };
        Ok(MetalZeroCopyBackend { n, gpu, re, im, since_renorm: 0, device_name: device.name().to_string() })
    }

    /// Nombre de la GPU (para mostrar en la UI).
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// Mide `||ψ||²` en CPU (f64) y reescala si la aritmética f32 de la GPU la corrió.
    fn renormalize(&mut self) {
        self.since_renorm = 0;
        let [p0, p1, ..] = reduced_density(self.re.slice(), self.im.slice(), 0, true);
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
        if let Some(bad) = ops.iter().find(|op| !is_slice_unitary(op)) {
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
            // SAFETY: índices 0 y 1 son los `[[buffer(n)]]` declarados en el shader.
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
                // SAFETY: `setBytes` copia `length` bytes del struct al command
                // buffer antes de volver; `p` es `repr(C)` y coincide con `Gate1` del shader.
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
                // SAFETY: ídem `gate1`, con el layout de `GateK`.
                unsafe { enc.setBytes_length_atIndex(NonNull::from(&*p).cast(), std::mem::size_of::<GateKParams>(), 2) };
                dispatch(&gpu.gatek, len >> k);
            };
            for op in ops {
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
                    _ => unreachable!("filtrado arriba con is_slice_unitary"),
                }
            }
            enc.endEncoding();
            cmd.commit();
            // Única sincronización del lote: después de esto la CPU puede leer
            // las mismas páginas sin copiar nada.
            cmd.waitUntilCompleted();
            Some(cmd.status())
        });
        if status != Some(MTLCommandBufferStatus::Completed) {
            return Err(EngineError(format!("el command buffer de Metal no se completó (estado {status:?})")));
        }
        self.since_renorm += ops.len();
        if self.since_renorm >= RENORM_EVERY {
            self.renormalize();
        }
        Ok(())
    }
    fn prob_one(&mut self, q: usize) -> f64 {
        let [p0, p1, ..] = reduced_density(self.re.slice(), self.im.slice(), q, true);
        p1 / (p0 + p1).max(1e-300)
    }
    fn collapse(&mut self, q: usize, outcome: u8) {
        let [p0, p1, ..] = reduced_density(self.re.slice(), self.im.slice(), q, true);
        // El colapso renormaliza por 1/√p: de paso absorbe la deriva acumulada.
        collapse(self.re.slice_mut(), self.im.slice_mut(), q, outcome, if outcome == 0 { p0 } else { p1 }, true);
        self.since_renorm = 0;
    }
    fn snapshot(&mut self, top_k: usize) -> Snapshot {
        snapshot_slices(self.re.slice(), self.im.slice(), self.n, top_k)
    }
    fn norm_sqr(&mut self) -> f64 {
        let [p0, p1, ..] = reduced_density(self.re.slice(), self.im.slice(), 0, true);
        p0 + p1
    }
    fn amplitude(&mut self, basis: u64) -> C64 {
        C64::new(self.re.slice()[basis as usize] as f64, self.im.slice()[basis as usize] as f64)
    }
    fn memory_bytes(&self) -> usize {
        self.re.layout.size() + self.im.layout.size()
    }
}
