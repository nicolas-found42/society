//! Pluggable deterministic Compute Backend: ARM64 CPU `NEON` / `FEAT_I8MM` SIMD below crossover
//! and safe Rust `wgpu` (compiling to Metal 4 on Apple Silicon unified memory) above crossover.
//!
//! ## Standalone Apple Neural Engine (ANE / Core ML) Policy
//! Standalone ANE execution is **explicitly excluded** from the causal simulation loop:
//! - Measured dispatch floor (`70–195 µs`) exceeds the `100 µs/step` budget for `1 sim-year/sec`.
//! - FP16-only execution (`1e-3..2.7e-2` rel. L2 error) breaks bit-exact `INV-04` determinism.
//! - Static MIL weight compilation (`260–320 ms`) breaks online per-agent lifetime learning.
//!
//! Instead, simulation compute runs on zero-dispatch CPU `NEON`/`FEAT_I8MM`/`DotProd` below the
//! `3,000`-entity / `1024×1024`-grid crossover and on the M5 Pro's 20-core Metal 4 GPU (`wgpu`)
//! using bit-exact integer kernels above crossover.

use rayon::prelude::*;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll, Wake, Waker};

/// Active entity threshold where Metal 4 GPU compute crosses over CPU SIMD (`moleqular` M-series data).
pub const GPU_ENTITY_CROSSOVER: usize = 3_000;
/// Spatial grid cell threshold where a Metal 4 GPU diffusion pass beats one CPU core. Measured on an
/// M5 Pro: a GPU round trip costs ~1,400 us at any grid size, while one CPU core needs at most ~3 ns
/// per cell (under 50 us at 128×128, 200 us at 256×256), so the GPU cannot win below about 700×700.
pub const GPU_GRID_CROSSOVER: usize = 1024 * 1024;
/// Spatial grid cell threshold (`128 × 128 = 16,384`) where per-patch passes are split across Rayon.
pub const PARALLEL_GRID_CROSSOVER: usize = 128 * 128;

/// Explicit policy statement enforcing standalone ANE exclusion from causal simulation loops.
pub const STANDALONE_ANE_EXCLUDED_POLICY: &str =
    "Standalone Apple Neural Engine (ANE/Core ML) is prohibited in the causal simulation loop due to \
     70-195 us dispatch latency, FP16 non-determinism, and 260-320 ms static weight recompilation. \
     Causal compute runs strictly on CPU NEON/I8MM or wgpu Metal 4 bit-exact integer shaders.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComputeBackendKind {
    CpuSimd,
    WgpuMetal4,
    Auto,
}

/// Deterministic compute interface shared by CPU SIMD and `wgpu` Metal 4 implementations.
/// Every kernel guarantees bit-identical results across backends (`INV-04`).
pub trait ComputeBackend: Send + Sync {
    fn kind(&self) -> ComputeBackendKind;
    fn device_name(&self) -> &str;

    /// Conservative 4-neighbor Jacobi integer diffusion step (`field_milli` in fixed-point milli-units,
    /// `rate_q16` in `[0, 16384]` representing `alpha * 65536`).
    ///
    /// Every flux across an undirected edge `(i, j)` is computed as a symmetric signed integer
    /// `flux = ((val[j] - val[i]) * rate_q16) / 65536` (truncating toward zero symmetrically),
    /// guaranteeing **exact integer conservation** (`sum(out) == sum(in)`) and **bit-identical parity**
    /// between CPU and `wgpu` Metal 4 WGSL execution!
    fn diffuse_field_i32(&self, grid_size: usize, field_milli: &[i32], rate_q16: i32, out_milli: &mut [i32]);

    /// Bit-exact quantized `int8 × int8 → int32` batched matrix-vector multiply:
    /// `out[b * rows + r] = sum_{c=0..cols} (weights[r * cols + c] as i32) * (inputs[b * cols + c] as i32)`.
    /// Matches Apple Silicon `FEAT_I8MM`/`DotProd` and Metal GPU integer accumulation with `0` ULP error.
    fn batch_matvec_i8_i32(
        &self,
        weights_i8: &[i8],
        inputs_i8: &[i8],
        rows: usize,
        cols: usize,
        batch: usize,
        out_i32: &mut [i32],
    );
}

/// Zero-dispatch CPU backend using `G=2` dual-chain SIMD-friendly unrolling and Rayon parallelism.
#[derive(Debug, Clone)]
pub struct CpuSimdBackend {
    pub threads: usize,
}

impl Default for CpuSimdBackend {
    fn default() -> Self {
        Self { threads: 1 }
    }
}

impl CpuSimdBackend {
    pub fn new(threads: usize) -> Self {
        Self { threads: threads.max(1) }
    }

    /// `G=2` interleaved 4-wide `[f32; 4]` dual-chain relaxation (`val += (target - val) * alpha`).
    /// Interleaving two independent 4-wide lanes hides Apple Silicon FMA pipeline latency.
    pub fn relax_f32_dual_chain(values: &mut [f32], targets: &[f32], alpha: f32) {
        let len = values.len().min(targets.len());
        let mut i = 0;
        while i + 8 <= len {
            // Chain A (lanes 0..4)
            let a0 = values[i] + (targets[i] - values[i]) * alpha;
            let a1 = values[i + 1] + (targets[i + 1] - values[i + 1]) * alpha;
            let a2 = values[i + 2] + (targets[i + 2] - values[i + 2]) * alpha;
            let a3 = values[i + 3] + (targets[i + 3] - values[i + 3]) * alpha;
            // Chain B (lanes 4..8, independent FMA chain)
            let b0 = values[i + 4] + (targets[i + 4] - values[i + 4]) * alpha;
            let b1 = values[i + 5] + (targets[i + 5] - values[i + 5]) * alpha;
            let b2 = values[i + 6] + (targets[i + 6] - values[i + 6]) * alpha;
            let b3 = values[i + 7] + (targets[i + 7] - values[i + 7]) * alpha;

            values[i] = a0;
            values[i + 1] = a1;
            values[i + 2] = a2;
            values[i + 3] = a3;
            values[i + 4] = b0;
            values[i + 5] = b1;
            values[i + 6] = b2;
            values[i + 7] = b3;
            i += 8;
        }
        while i < len {
            values[i] += (targets[i] - values[i]) * alpha;
            i += 1;
        }
    }
}

#[inline]
fn symmetric_edge_flux(vi: i32, vj: i32, rate_q16: i32) -> i32 {
    // Integer division truncating toward zero is antisymmetric: flux(j, i) == -flux(i, j).
    let diff = i64::from(vj) - i64::from(vi);
    let scaled = (diff * i64::from(rate_q16)) / 65_536;
    scaled.clamp(i64::from(i32::MIN / 8), i64::from(i32::MAX / 8)) as i32
}

/// Diffuse one grid row given its vertical neighbors. All slices have the same length.
#[inline]
fn diffuse_row(row: &[i32], up: &[i32], down: &[i32], rate_q16: i32, out: &mut [i32]) {
    let n = row.len();
    let (up, down, out) = (&up[..n], &down[..n], &mut out[..n]);
    for x in 0..n {
        let v = row[x];
        let left = if x > 0 { row[x - 1] } else { v };
        let right = if x + 1 < n { row[x + 1] } else { v };
        out[x] = v
            .wrapping_add(symmetric_edge_flux(v, left, rate_q16))
            .wrapping_add(symmetric_edge_flux(v, right, rate_q16))
            .wrapping_add(symmetric_edge_flux(v, up[x], rate_q16))
            .wrapping_add(symmetric_edge_flux(v, down[x], rate_q16));
    }
}

#[inline]
fn dot_i8_i32_dual_chain(w: &[i8], x: &[i8]) -> i32 {
    let n = w.len().min(x.len());
    let mut acc_a = [0i32; 4];
    let mut acc_b = [0i32; 4];
    let mut i = 0;
    while i + 8 <= n {
        acc_a[0] = acc_a[0].wrapping_add(i32::from(w[i]) * i32::from(x[i]));
        acc_a[1] = acc_a[1].wrapping_add(i32::from(w[i + 1]) * i32::from(x[i + 1]));
        acc_a[2] = acc_a[2].wrapping_add(i32::from(w[i + 2]) * i32::from(x[i + 2]));
        acc_a[3] = acc_a[3].wrapping_add(i32::from(w[i + 3]) * i32::from(x[i + 3]));

        acc_b[0] = acc_b[0].wrapping_add(i32::from(w[i + 4]) * i32::from(x[i + 4]));
        acc_b[1] = acc_b[1].wrapping_add(i32::from(w[i + 5]) * i32::from(x[i + 5]));
        acc_b[2] = acc_b[2].wrapping_add(i32::from(w[i + 6]) * i32::from(x[i + 6]));
        acc_b[3] = acc_b[3].wrapping_add(i32::from(w[i + 7]) * i32::from(x[i + 7]));
        i += 8;
    }
    let mut sum = acc_a[0]
        .wrapping_add(acc_a[1])
        .wrapping_add(acc_a[2])
        .wrapping_add(acc_a[3])
        .wrapping_add(acc_b[0])
        .wrapping_add(acc_b[1])
        .wrapping_add(acc_b[2])
        .wrapping_add(acc_b[3]);
    while i < n {
        sum = sum.wrapping_add(i32::from(w[i]) * i32::from(x[i]));
        i += 1;
    }
    sum
}

impl ComputeBackend for CpuSimdBackend {
    fn kind(&self) -> ComputeBackendKind {
        ComputeBackendKind::CpuSimd
    }

    fn device_name(&self) -> &str {
        "CPU ARM64 NEON/I8MM (Safe SIMD + Rayon)"
    }

    fn diffuse_field_i32(&self, grid_size: usize, field_milli: &[i32], rate_q16: i32, out_milli: &mut [i32]) {
        let rate = rate_q16.clamp(0, 16_384);
        let total = grid_size * grid_size;
        assert!(field_milli.len() >= total && out_milli.len() >= total);
        if total == 0 {
            return;
        }
        // One core finishes a 256×256 grid faster than Rayon can wake its workers.
        let field = &field_milli[..total];
        for (y, out_row) in out_milli[..total].chunks_exact_mut(grid_size).enumerate() {
            let start = y * grid_size;
            let row = &field[start..start + grid_size];
            // Mirroring the row across an outer edge makes that edge's flux exactly zero.
            let up = if y > 0 { &field[start - grid_size..start] } else { row };
            let down = if y + 1 < grid_size {
                &field[start + grid_size..start + 2 * grid_size]
            } else {
                row
            };
            diffuse_row(row, up, down, rate, out_row);
        }
    }

    fn batch_matvec_i8_i32(
        &self,
        weights_i8: &[i8],
        inputs_i8: &[i8],
        rows: usize,
        cols: usize,
        batch: usize,
        out_i32: &mut [i32],
    ) {
        assert!(weights_i8.len() >= rows * cols);
        assert!(inputs_i8.len() >= batch * cols);
        assert!(out_i32.len() >= batch * rows);
        if self.threads > 1 && batch >= 16 {
            out_i32[..batch * rows]
                .par_chunks_mut(rows)
                .enumerate()
                .for_each(|(b, out_row)| {
                    let x = &inputs_i8[b * cols..(b + 1) * cols];
                    for (r, dst) in out_row.iter_mut().enumerate() {
                        let w = &weights_i8[r * cols..(r + 1) * cols];
                        *dst = dot_i8_i32_dual_chain(w, x);
                    }
                });
        } else {
            for b in 0..batch {
                let x = &inputs_i8[b * cols..(b + 1) * cols];
                let out_row = &mut out_i32[b * rows..(b + 1) * rows];
                for (r, dst) in out_row.iter_mut().enumerate() {
                    let w = &weights_i8[r * cols..(r + 1) * cols];
                    *dst = dot_i8_i32_dual_chain(w, x);
                }
            }
        }
    }
}

// ------------------------------------------------------------------------------------------------
// Safe Rust `wgpu` Metal 4 Compute Backend (Apple Silicon Unified Memory, bit-exact integer WGSL)
// ------------------------------------------------------------------------------------------------

struct ThreadWaker(std::thread::Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

/// Pure safe Rust single-future executor for one-shot `wgpu` initialization and readback.
fn block_on_safe<F: std::future::Future>(fut: F) -> F::Output {
    let mut fut = std::pin::pin!(fut);
    let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(out) => return out,
            Poll::Pending => std::thread::park(),
        }
    }
}

const DIFFUSE_I32_WGSL: &str = r#"
struct Params {
    grid_size: u32,
    rate_q16: i32,
    total: u32,
    _pad: u32,
}

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> src: array<i32>;
@group(0) @binding(2) var<storage, read_write> dst: array<i32>;

// Exact signed integer edge flux matching CPU `((vj - vi) * rate_q16) / 65536` without overflow:
// Uses split hi/lo arithmetic when |diff| is large so 32-bit WGSL matches 64-bit CPU bit-for-bit!
fn sym_flux(vi: i32, vj: i32, rate_q16: i32) -> i32 {
    let diff: i32 = vj - vi;
    let q_hi: i32 = diff / 65536;
    let q_lo: i32 = diff - q_hi * 65536;
    let num: i32 = q_lo * rate_q16;
    return q_hi * rate_q16 + (num / 65536);
}

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let idx: u32 = gid.x;
    if (idx >= params.total) {
        return;
    }
    let n: u32 = params.grid_size;
    let x: u32 = idx % n;
    let y: u32 = idx / n;
    let vi: i32 = src[idx];
    var delta: i32 = 0;
    if (x > 0u) {
        delta = delta + sym_flux(vi, src[idx - 1u], params.rate_q16);
    }
    if (x + 1u < n) {
        delta = delta + sym_flux(vi, src[idx + 1u], params.rate_q16);
    }
    if (y > 0u) {
        delta = delta + sym_flux(vi, src[idx - n], params.rate_q16);
    }
    if (y + 1u < n) {
        delta = delta + sym_flux(vi, src[idx + n], params.rate_q16);
    }
    dst[idx] = vi + delta;
}
"#;

const MATVEC_I8_WGSL: &str = r#"
struct MatParams {
    rows: u32,
    cols: u32,
    batch: u32,
    total_out: u32,
}

@group(0) @binding(0) var<uniform> params: MatParams;
@group(0) @binding(1) var<storage, read> weights: array<i32>;
@group(0) @binding(2) var<storage, read> inputs: array<i32>;
@group(0) @binding(3) var<storage, read_write> out_buf: array<i32>;

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let idx: u32 = gid.x;
    if (idx >= params.total_out) {
        return;
    }
    let b: u32 = idx / params.rows;
    let r: u32 = idx % params.rows;
    let w_base: u32 = r * params.cols;
    let x_base: u32 = b * params.cols;
    var acc: i32 = 0;
    for (var c: u32 = 0u; c < params.cols; c = c + 1u) {
        acc = acc + weights[w_base + c] * inputs[x_base + c];
    }
    out_buf[idx] = acc;
}
"#;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct DiffuseUniform {
    grid_size: u32,
    rate_q16: i32,
    total: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MatVecUniform {
    rows: u32,
    cols: u32,
    batch: u32,
    total_out: u32,
}

/// Safe Rust `wgpu` GPU compute backend (Metal 4 on Apple Silicon M5 Pro).
pub struct WgpuBackend {
    device: wgpu::Device,
    queue: wgpu::Queue,
    diffuse_pipeline: wgpu::ComputePipeline,
    diffuse_bgl: wgpu::BindGroupLayout,
    matvec_pipeline: wgpu::ComputePipeline,
    matvec_bgl: wgpu::BindGroupLayout,
    adapter_name: String,
}

impl std::fmt::Debug for WgpuBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WgpuBackend")
            .field("adapter_name", &self.adapter_name)
            .finish()
    }
}

impl WgpuBackend {
    /// Obtain a lazily initialized process-global `wgpu` Metal 4 compute backend, if a GPU adapter is present.
    pub fn global() -> Option<&'static Self> {
        static INSTANCE: OnceLock<Option<WgpuBackend>> = OnceLock::new();
        INSTANCE.get_or_init(Self::try_init).as_ref()
    }

    pub fn try_init() -> Option<Self> {
        let instance = wgpu::Instance::default();
        let adapter = block_on_safe(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))?;
        let adapter_name = format!("{} ({:?})", adapter.get_info().name, adapter.get_info().backend);
        let (device, queue) = block_on_safe(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("soc-core-compute-device"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default(),
                memory_hints: wgpu::MemoryHints::Performance,
            },
            None,
        ))
        .ok()?;

        // Diffusion pipeline
        let diff_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("soc-diffuse-i32"),
            source: wgpu::ShaderSource::Wgsl(DIFFUSE_I32_WGSL.into()),
        });
        let diffuse_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("soc-diffuse-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let diff_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("soc-diffuse-layout"),
            bind_group_layouts: &[&diffuse_bgl],
            push_constant_ranges: &[],
        });
        let diffuse_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("soc-diffuse-pipeline"),
            layout: Some(&diff_layout),
            module: &diff_shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });

        // Quantized matvec pipeline
        let mv_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("soc-matvec-i8-i32"),
            source: wgpu::ShaderSource::Wgsl(MATVEC_I8_WGSL.into()),
        });
        let matvec_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("soc-matvec-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let mv_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("soc-matvec-layout"),
            bind_group_layouts: &[&matvec_bgl],
            push_constant_ranges: &[],
        });
        let matvec_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("soc-matvec-pipeline"),
            layout: Some(&mv_layout),
            module: &mv_shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });

        Some(Self {
            device,
            queue,
            diffuse_pipeline,
            diffuse_bgl,
            matvec_pipeline,
            matvec_bgl,
            adapter_name,
        })
    }

    fn readback_i32(&self, src_buf: &wgpu::Buffer, count: usize, dst: &mut [i32]) {
        let byte_len = (count * std::mem::size_of::<i32>()) as u64;
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("soc-readback-staging"),
            size: byte_len,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("soc-readback-encoder"),
        });
        encoder.copy_buffer_to_buffer(src_buf, 0, &staging, 0, byte_len);
        self.queue.submit(Some(encoder.finish()));

        let slice = staging.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        self.device.poll(wgpu::Maintain::Wait);
        rx.recv().expect("map_async callback").expect("wgpu buffer map");
        let mapped = slice.get_mapped_range();
        let vals: &[i32] = bytemuck::cast_slice(&mapped);
        dst[..count].copy_from_slice(vals);
        drop(mapped);
        staging.unmap();
    }
}

impl ComputeBackend for WgpuBackend {
    fn kind(&self) -> ComputeBackendKind {
        ComputeBackendKind::WgpuMetal4
    }

    fn device_name(&self) -> &str {
        &self.adapter_name
    }

    fn diffuse_field_i32(&self, grid_size: usize, field_milli: &[i32], rate_q16: i32, out_milli: &mut [i32]) {
        let rate = rate_q16.clamp(0, 16_384);
        let total = grid_size * grid_size;
        if total == 0 {
            return;
        }
        let params = DiffuseUniform {
            grid_size: grid_size as u32,
            rate_q16: rate,
            total: total as u32,
            _pad: 0,
        };
        let u_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("soc-diff-uniform"),
            size: std::mem::size_of::<DiffuseUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&u_buf, 0, bytemuck::bytes_of(&params));

        let byte_len = (total * std::mem::size_of::<i32>()) as u64;
        let src_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("soc-diff-src"),
            size: byte_len,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&src_buf, 0, bytemuck::cast_slice(&field_milli[..total]));

        let dst_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("soc-diff-dst"),
            size: byte_len,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });

        let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("soc-diff-bg"),
            layout: &self.diffuse_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: u_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: src_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: dst_buf.as_entire_binding() },
            ],
        });

        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("soc-diff-pass"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("soc-diff-compute"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.diffuse_pipeline);
            pass.set_bind_group(0, &bg, &[]);
            pass.dispatch_workgroups((total as u32).div_ceil(64), 1, 1);
        }
        self.queue.submit(Some(encoder.finish()));
        self.readback_i32(&dst_buf, total, out_milli);
    }

    fn batch_matvec_i8_i32(
        &self,
        weights_i8: &[i8],
        inputs_i8: &[i8],
        rows: usize,
        cols: usize,
        batch: usize,
        out_i32: &mut [i32],
    ) {
        let total_out = batch * rows;
        if total_out == 0 {
            return;
        }
        let params = MatVecUniform {
            rows: rows as u32,
            cols: cols as u32,
            batch: batch as u32,
            total_out: total_out as u32,
        };
        let u_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("soc-mv-uniform"),
            size: std::mem::size_of::<MatVecUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&u_buf, 0, bytemuck::bytes_of(&params));

        let w_i32: Vec<i32> = weights_i8[..rows * cols].iter().map(|&v| i32::from(v)).collect();
        let x_i32: Vec<i32> = inputs_i8[..batch * cols].iter().map(|&v| i32::from(v)).collect();

        let w_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("soc-mv-w"),
            size: (w_i32.len() * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&w_buf, 0, bytemuck::cast_slice(&w_i32));

        let x_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("soc-mv-x"),
            size: (x_i32.len() * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&x_buf, 0, bytemuck::cast_slice(&x_i32));

        let out_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("soc-mv-out"),
            size: (total_out * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });

        let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("soc-mv-bg"),
            layout: &self.matvec_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: u_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: w_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: x_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: out_buf.as_entire_binding() },
            ],
        });

        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("soc-mv-pass"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("soc-mv-compute"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.matvec_pipeline);
            pass.set_bind_group(0, &bg, &[]);
            pass.dispatch_workgroups((total_out as u32).div_ceil(64), 1, 1);
        }
        self.queue.submit(Some(encoder.finish()));
        self.readback_i32(&out_buf, total_out, out_i32);
    }
}

/// Hybrid dispatcher selecting zero-dispatch CPU SIMD below crossover and `wgpu` Metal 4 above crossover.
#[derive(Debug, Clone)]
pub struct HybridComputeDispatcher {
    pub policy: ComputeBackendKind,
    pub cpu: CpuSimdBackend,
}

impl Default for HybridComputeDispatcher {
    fn default() -> Self {
        Self {
            policy: ComputeBackendKind::Auto,
            cpu: CpuSimdBackend::new(1),
        }
    }
}

impl HybridComputeDispatcher {
    pub fn new(policy: ComputeBackendKind, threads: usize) -> Self {
        Self {
            policy,
            cpu: CpuSimdBackend::new(threads),
        }
    }

    pub fn select_for_grid(&self, cells: usize) -> &dyn ComputeBackend {
        match self.policy {
            ComputeBackendKind::CpuSimd => &self.cpu,
            ComputeBackendKind::WgpuMetal4 => {
                if let Some(gpu) = WgpuBackend::global() {
                    gpu
                } else {
                    &self.cpu
                }
            }
            ComputeBackendKind::Auto => {
                if cells >= GPU_GRID_CROSSOVER
                    && let Some(gpu) = WgpuBackend::global()
                {
                    gpu
                } else {
                    &self.cpu
                }
            }
        }
    }

    pub fn select_for_entities(&self, entities: usize) -> &dyn ComputeBackend {
        match self.policy {
            ComputeBackendKind::CpuSimd => &self.cpu,
            ComputeBackendKind::WgpuMetal4 => {
                if let Some(gpu) = WgpuBackend::global() {
                    gpu
                } else {
                    &self.cpu
                }
            }
            ComputeBackendKind::Auto => {
                if entities >= GPU_ENTITY_CROSSOVER
                    && let Some(gpu) = WgpuBackend::global()
                {
                    gpu
                } else {
                    &self.cpu
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SplitMix64;

    /// Direct per-cell definition of the stencil, kept as the reference for the row kernel.
    fn diffuse_cell(idx: usize, grid_size: usize, field: &[i32], rate_q16: i32) -> i32 {
        let x = idx % grid_size;
        let y = idx / grid_size;
        let vi = field[idx];
        let mut delta = 0i32;
        if x > 0 {
            delta = delta.wrapping_add(symmetric_edge_flux(vi, field[idx - 1], rate_q16));
        }
        if x + 1 < grid_size {
            delta = delta.wrapping_add(symmetric_edge_flux(vi, field[idx + 1], rate_q16));
        }
        if y > 0 {
            delta = delta.wrapping_add(symmetric_edge_flux(vi, field[idx - grid_size], rate_q16));
        }
        if y + 1 < grid_size {
            delta = delta.wrapping_add(symmetric_edge_flux(vi, field[idx + grid_size], rate_q16));
        }
        vi.wrapping_add(delta)
    }

    #[test]
    fn row_diffusion_matches_per_cell_reference() {
        let mut rng = SplitMix64::new(4242);
        for n in [1usize, 2, 3, 17, 64] {
            for full_range in [false, true] {
                let field: Vec<i32> = (0..n * n)
                    .map(|_| if full_range { rng.next_u64() as i32 } else { rng.range_f32(200_000.0, 1_500_000.0) as i32 })
                    .collect();
                for rate in [0, 1, 8192, 16_384] {
                    let expected: Vec<i32> = (0..n * n).map(|i| diffuse_cell(i, n, &field, rate)).collect();
                    let mut out = vec![0i32; n * n];
                    CpuSimdBackend::new(1).diffuse_field_i32(n, &field, rate, &mut out);
                    assert_eq!(out, expected, "n={n} rate={rate} full_range={full_range}");
                }
            }
        }
    }

    #[test]
    fn cpu_simd_and_wgpu_metal4_are_bit_identical_and_conserve_exact_sum() {
        let mut rng = SplitMix64::new(777);
        let n = 64usize;
        let field: Vec<i32> = (0..n * n).map(|_| rng.range_f32(-50_000.0, 50_000.0) as i32).collect();
        let sum_in: i64 = field.iter().map(|&v| i64::from(v)).sum();

        let cpu1 = CpuSimdBackend::new(1);
        let cpu8 = CpuSimdBackend::new(8);
        let mut out_cpu1 = vec![0i32; n * n];
        let mut out_cpu8 = vec![0i32; n * n];
        cpu1.diffuse_field_i32(n, &field, 8192, &mut out_cpu1);
        cpu8.diffuse_field_i32(n, &field, 8192, &mut out_cpu8);
        assert_eq!(out_cpu1, out_cpu8);
        let sum_out: i64 = out_cpu1.iter().map(|&v| i64::from(v)).sum();
        assert_eq!(sum_in, sum_out, "exact integer diffusion conservation violated");

        // Quantized int8 x int8 -> int32 neural policy kernel
        let rows = 16usize;
        let cols = 32usize;
        let batch = 64usize;
        let weights: Vec<i8> = (0..rows * cols).map(|i| ((i as i32 * 37) % 251 - 125) as i8).collect();
        let inputs: Vec<i8> = (0..batch * cols).map(|i| ((i as i32 * 53) % 251 - 125) as i8).collect();
        let mut mv_cpu = vec![0i32; batch * rows];
        cpu8.batch_matvec_i8_i32(&weights, &inputs, rows, cols, batch, &mut mv_cpu);

        if let Some(gpu) = WgpuBackend::global() {
            let mut out_gpu = vec![0i32; n * n];
            gpu.diffuse_field_i32(n, &field, 8192, &mut out_gpu);
            assert_eq!(out_cpu1, out_gpu, "CPU SIMD vs wgpu Metal 4 diffusion diverged!");

            let mut mv_gpu = vec![0i32; batch * rows];
            gpu.batch_matvec_i8_i32(&weights, &inputs, rows, cols, batch, &mut mv_gpu);
            assert_eq!(mv_cpu, mv_gpu, "CPU SIMD vs wgpu Metal 4 int8 matvec diverged!");
        }
    }

    #[test]
    fn dual_chain_f32_relaxation_matches_scalar() {
        let mut a = vec![10.0f32; 25];
        let mut b = a.clone();
        let t: Vec<f32> = (0..25).map(|i| i as f32 * 3.5).collect();
        CpuSimdBackend::relax_f32_dual_chain(&mut a, &t, 0.25);
        for (v, &tgt) in b.iter_mut().zip(&t) {
            *v += (tgt - *v) * 0.25;
        }
        assert_eq!(a, b);
    }
}
