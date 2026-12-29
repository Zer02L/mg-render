use anyhow::{Context, Result, bail};
use bytemuck::{Pod, Zeroable};
use glam::{Mat3, Mat4, Vec3, Vec4};
use wgpu::util::DeviceExt;

use crate::assets::AssetRegistry;
use crate::scene::{
    CameraUniforms, INK_FLAG, INST_FLAG_OVERRIDE_COLOR, MESH_TRI_SMOOTH_NORMAL, PbrMaterial,
    SceneInstance, Triangle, decode_oct_normal, normal_matrix,
};

use super::context::GpuContext;
use super::probe::AdapterReport;

const PATHTRACE_WGSL: &str = include_str!("../shader/pathtrace.wgsl");
const MAX_LEAF_TRIS: usize = 4;
const SAH_BINS: usize = 12;
const SAH_TRAVERSAL_COST: f32 = 0.5;
const SPP_BATCH: u32 = 8;

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct PtUniforms {
    camera: CameraUniforms, // 160 B
    pt_params: [u32; 4],    // sample_start, batch_spp, total_spp, max_bounces
    pt_meta: [u32; 4],      // tri_count, node_count, seed, finalize
    pt_post: [u32; 4],      // denoise_step, use_agx, final_atrous, denoise_enabled
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct PtTri {
    v0_rough: [f32; 4],
    e1_metal: [f32; 4],
    e2_emiss: [f32; 4],
    n0_ao: [f32; 4],
    n1_ink: [f32; 4],
    n2_smooth: [f32; 4],
    albedo: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct PtBvhNode {
    bmin: [f32; 3],
    left_or_first: u32,
    bmax: [f32; 3],
    count: u32,
}

const _: () = assert!(std::mem::size_of::<PtUniforms>() == 208);
const _: () = assert!(std::mem::size_of::<PtTri>() == 112);
const _: () = assert!(std::mem::size_of::<PtBvhNode>() == 32);

#[derive(Clone, Debug)]
pub struct PathtraceConfig {
    pub spp: u32,
    pub max_bounces: u32,
    pub seed: u32,
    pub software: bool,
    pub denoise: bool,
    pub agx: bool,
}

impl Default for PathtraceConfig {
    fn default() -> Self {
        Self {
            spp: 32,
            max_bounces: 4,
            seed: 42,
            software: false,
            denoise: true,
            agx: true,
        }
    }
}

fn srgb_u8_to_linear_f32(c: u32) -> f32 {
    let x = (c.min(255) as f32) / 255.0;
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

fn unpack_linear_rgb(packed: u32) -> [f32; 3] {
    [
        srgb_u8_to_linear_f32((packed >> 16) & 255),
        srgb_u8_to_linear_f32((packed >> 8) & 255),
        srgb_u8_to_linear_f32(packed & 255),
    ]
}

fn tri_bounds(t: &PtTri) -> (Vec3, Vec3) {
    let v0 = Vec3::new(t.v0_rough[0], t.v0_rough[1], t.v0_rough[2]);
    let v1 = v0 + Vec3::new(t.e1_metal[0], t.e1_metal[1], t.e1_metal[2]);
    let v2 = v0 + Vec3::new(t.e2_emiss[0], t.e2_emiss[1], t.e2_emiss[2]);
    (v0.min(v1).min(v2), v0.max(v1).max(v2))
}

fn flatten_scene_tris(
    triangles: &[Triangle],
    instances: &[SceneInstance],
    registry: &AssetRegistry,
) -> Vec<PtTri> {
    let mut out = Vec::with_capacity(triangles.len());
    let def_mat = PbrMaterial::default();

    for t in triangles {
        let v0 = Vec3::from_array(t.a);
        let e1 = Vec3::from_array(t.b) - v0;
        let e2 = Vec3::from_array(t.c) - v0;
        let cross = e1.cross(e2);
        if cross.length_squared() < 1e-12 {
            continue;
        }
        let n = cross.normalize();
        let is_ink = if (t.color & INK_FLAG) != 0 { 1.0 } else { 0.0 };
        let rgb = unpack_linear_rgb(t.color);
        out.push(PtTri {
            v0_rough: [v0.x, v0.y, v0.z, def_mat.roughness],
            e1_metal: [e1.x, e1.y, e1.z, def_mat.metallic],
            e2_emiss: [e2.x, e2.y, e2.z, 0.0],
            n0_ao: [n.x, n.y, n.z, def_mat.ao],
            n1_ink: [n.x, n.y, n.z, is_ink],
            n2_smooth: [n.x, n.y, n.z, 0.0],
            albedo: [rgb[0], rgb[1], rgb[2], 0.0],
        });
    }

    let reg = registry.read();
    for inst in instances {
        let start = inst.data.tri_offset as usize;
        let end = (start + inst.tri_count as usize).min(reg.all_triangles.len());
        let mesh = &reg.all_triangles[start..end];
        let m = Mat4::from_cols_array_2d(&inst.data.model);
        let n_mat = normal_matrix(Mat3::from_mat4(m));
        let mat = PbrMaterial::unpack_instance_flags(inst.data.flags);
        let override_col = (inst.data.flags & INST_FLAG_OVERRIDE_COLOR) != 0;
        let tint_ink = (inst.data.tint & INK_FLAG) != 0;
        let tint_lin = unpack_linear_rgb(inst.data.tint);

        for mt in mesh {
            let v0 = (m * Vec4::from((Vec3::from_array(mt.a), 1.0))).truncate();
            let v1 = (m * Vec4::from((Vec3::from_array(mt.b), 1.0))).truncate();
            let v2 = (m * Vec4::from((Vec3::from_array(mt.c), 1.0))).truncate();
            let e1 = v1 - v0;
            let e2 = v2 - v0;
            let cross = e1.cross(e2);
            if cross.length_squared() < 1e-12 {
                continue;
            }
            let fn_vec = cross.normalize();
            let smooth = (mt.flags & MESH_TRI_SMOOTH_NORMAL) != 0;
            let (n0, n1, n2) = if smooth {
                let tn = |packed: u32| {
                    let vn = n_mat * decode_oct_normal(packed);
                    if vn.length_squared() > 1e-10 {
                        let vn = vn.normalize();
                        if vn.dot(fn_vec) < 0.0 { -vn } else { vn }
                    } else {
                        fn_vec
                    }
                };
                (tn(mt.na), tn(mt.nb), tn(mt.nc))
            } else {
                (fn_vec, fn_vec, fn_vec)
            };
            let is_ink = if tint_ink || (!override_col && (mt.color & INK_FLAG) != 0) {
                1.0
            } else {
                0.0
            };
            let rgb = if override_col || tint_ink {
                tint_lin
            } else {
                let mc = unpack_linear_rgb(mt.color);
                [
                    mc[0] * tint_lin[0],
                    mc[1] * tint_lin[1],
                    mc[2] * tint_lin[2],
                ]
            };
            out.push(PtTri {
                v0_rough: [v0.x, v0.y, v0.z, mat.roughness],
                e1_metal: [e1.x, e1.y, e1.z, mat.metallic],
                e2_emiss: [e2.x, e2.y, e2.z, mat.emissive],
                n0_ao: [n0.x, n0.y, n0.z, mat.ao],
                n1_ink: [n1.x, n1.y, n1.z, is_ink],
                n2_smooth: [n2.x, n2.y, n2.z, if smooth { 1.0 } else { 0.0 }],
                albedo: [rgb[0], rgb[1], rgb[2], 0.0],
            });
        }
    }

    out
}

fn build_bvh(mut tris: Vec<PtTri>) -> (Vec<PtTri>, Vec<PtBvhNode>) {
    if tris.is_empty() {
        let dummy = PtTri {
            v0_rough: [0.0; 4],
            e1_metal: [0.0; 4],
            e2_emiss: [0.0; 4],
            n0_ao: [0.0, 1.0, 0.0, 1.0],
            n1_ink: [0.0, 1.0, 0.0, 0.0],
            n2_smooth: [0.0, 1.0, 0.0, 0.0],
            albedo: [0.0; 4],
        };
        let node = PtBvhNode {
            bmin: [0.0; 3],
            left_or_first: 0,
            bmax: [0.0; 3],
            count: 0,
        };
        return (vec![dummy], vec![node]);
    }

    let mut nodes = Vec::with_capacity(tris.len().max(1) * 2);
    nodes.push(PtBvhNode {
        bmin: [0.0; 3],
        left_or_first: 0,
        bmax: [0.0; 3],
        count: 0,
    });
    let len = tris.len();
    build_bvh_rec(&mut tris, &mut nodes, 0, 0, len);
    (tris, nodes)
}

#[derive(Clone, Copy)]
struct SahBin {
    bmin: Vec3,
    bmax: Vec3,
    count: u32,
}

impl Default for SahBin {
    fn default() -> Self {
        Self {
            bmin: Vec3::splat(f32::INFINITY),
            bmax: Vec3::splat(f32::NEG_INFINITY),
            count: 0,
        }
    }
}

impl SahBin {
    #[inline]
    fn grow(&mut self, tmin: Vec3, tmax: Vec3) {
        self.bmin = self.bmin.min(tmin);
        self.bmax = self.bmax.max(tmax);
        self.count += 1;
    }

    #[inline]
    fn merge(&mut self, other: Self) {
        if other.count > 0 {
            self.bmin = self.bmin.min(other.bmin);
            self.bmax = self.bmax.max(other.bmax);
            self.count += other.count;
        }
    }

    #[inline]
    fn half_area(self) -> f32 {
        if self.count == 0 {
            0.0
        } else {
            aabb_half_area(self.bmin, self.bmax)
        }
    }
}

#[inline]
fn aabb_half_area(bmin: Vec3, bmax: Vec3) -> f32 {
    let d = (bmax - bmin).max(Vec3::ZERO);
    d.x * d.y + d.y * d.z + d.z * d.x
}

#[inline]
fn bin_index(centroid: f32, cmin: f32, inv_ext: f32) -> usize {
    let idx = ((centroid - cmin) * inv_ext * (SAH_BINS as f32)) as isize;
    idx.clamp(0, (SAH_BINS - 1) as isize) as usize
}

fn find_best_sah_split(
    tris: &[PtTri],
    bmin: Vec3,
    bmax: Vec3,
    cmin: Vec3,
    cmax: Vec3,
) -> Option<(usize, usize)> {
    let parent_area = aabb_half_area(bmin, bmax);
    if parent_area <= 1e-12 {
        return None;
    }
    let inv_parent_area = 1.0 / parent_area;
    let mut best_cost = tris.len() as f32;
    let mut best: Option<(usize, usize)> = None;

    for axis in 0..3 {
        let ext = cmax[axis] - cmin[axis];
        if ext <= 1e-6 {
            continue;
        }
        let inv_ext = 1.0 / ext;
        let mut bins = [SahBin::default(); SAH_BINS];
        for t in tris {
            let (tmin, tmax) = tri_bounds(t);
            let c = 0.5 * (tmin[axis] + tmax[axis]);
            bins[bin_index(c, cmin[axis], inv_ext)].grow(tmin, tmax);
        }

        let mut left_bins = [SahBin::default(); SAH_BINS - 1];
        let mut right_bins = [SahBin::default(); SAH_BINS - 1];
        let mut l_acc = SahBin::default();
        let mut r_acc = SahBin::default();
        for i in 0..(SAH_BINS - 1) {
            l_acc.merge(bins[i]);
            left_bins[i] = l_acc;
            r_acc.merge(bins[SAH_BINS - 1 - i]);
            right_bins[SAH_BINS - 2 - i] = r_acc;
        }

        for split in 0..(SAH_BINS - 1) {
            let l = left_bins[split];
            let r = right_bins[split];
            if l.count == 0 || r.count == 0 {
                continue;
            }
            let cost = SAH_TRAVERSAL_COST
                + (l.half_area() * (l.count as f32) + r.half_area() * (r.count as f32))
                    * inv_parent_area;
            if cost < best_cost {
                best_cost = cost;
                best = Some((axis, split + 1));
            }
        }
    }
    best
}

fn build_bvh_rec(
    tris: &mut [PtTri],
    nodes: &mut Vec<PtBvhNode>,
    node_idx: usize,
    start: usize,
    end: usize,
) {
    let mut bmin = Vec3::splat(f32::INFINITY);
    let mut bmax = Vec3::splat(f32::NEG_INFINITY);
    let mut cmin = Vec3::splat(f32::INFINITY);
    let mut cmax = Vec3::splat(f32::NEG_INFINITY);
    for t in &tris[start..end] {
        let (tmin, tmax) = tri_bounds(t);
        bmin = bmin.min(tmin);
        bmax = bmax.max(tmax);
        let c = (tmin + tmax) * 0.5;
        cmin = cmin.min(c);
        cmax = cmax.max(c);
    }
    let count = end - start;
    if count <= MAX_LEAF_TRIS {
        nodes[node_idx] = PtBvhNode {
            bmin: bmin.to_array(),
            left_or_first: start as u32,
            bmax: bmax.to_array(),
            count: count as u32,
        };
        return;
    }

    let slice = &mut tris[start..end];
    let mut mid_rel = 0usize;
    if let Some((axis, split_bin)) = find_best_sah_split(slice, bmin, bmax, cmin, cmax) {
        let inv_ext = 1.0 / (cmax[axis] - cmin[axis]);
        let mut i = 0usize;
        let mut j = slice.len();
        while i < j {
            let (tmin, tmax) = tri_bounds(&slice[i]);
            let c = 0.5 * (tmin[axis] + tmax[axis]);
            if bin_index(c, cmin[axis], inv_ext) < split_bin {
                i += 1;
            } else {
                j -= 1;
                slice.swap(i, j);
            }
        }
        mid_rel = i;
    } else if count <= 16 {
        // SAH found no split cheaper than intersecting this small leaf directly.
        nodes[node_idx] = PtBvhNode {
            bmin: bmin.to_array(),
            left_or_first: start as u32,
            bmax: bmax.to_array(),
            count: count as u32,
        };
        return;
    }

    if mid_rel == 0 || mid_rel == count {
        let ext = cmax - cmin;
        let axis = if ext.x >= ext.y && ext.x >= ext.z {
            0
        } else if ext.y >= ext.z {
            1
        } else {
            2
        };
        mid_rel = count / 2;
        slice.select_nth_unstable_by(mid_rel, |a, b| {
            let (amin, amax) = tri_bounds(a);
            let (bmin, bmax) = tri_bounds(b);
            let ac = (amin[axis] + amax[axis]) * 0.5;
            let bc = (bmin[axis] + bmax[axis]) * 0.5;
            ac.total_cmp(&bc)
        });
    }
    let mid = start + mid_rel;

    let left_idx = nodes.len();
    let placeholder = PtBvhNode {
        bmin: [0.0; 3],
        left_or_first: 0,
        bmax: [0.0; 3],
        count: 0,
    };
    nodes.push(placeholder);
    nodes.push(placeholder);
    nodes[node_idx] = PtBvhNode {
        bmin: bmin.to_array(),
        left_or_first: left_idx as u32,
        bmax: bmax.to_array(),
        count: 0,
    };

    build_bvh_rec(tris, nodes, left_idx, start, mid);
    build_bvh_rec(tris, nodes, left_idx + 1, mid, end);
}

/// Render a single frame via compute BVH path tracing on `wgpu` (Vulkan/Metal/DX12).
pub fn render_pathtrace_still(
    base_u: &CameraUniforms,
    triangles: &[Triangle],
    instances: &[SceneInstance],
    registry: &AssetRegistry,
    cfg: &PathtraceConfig,
) -> Result<(Vec<u8>, AdapterReport, usize)> {
    let width = base_u.horizon[3].round() as u32;
    let height = base_u.zenith[3].round() as u32;
    if width == 0 || height == 0 {
        bail!("pathtrace requires positive dimensions (got {width}x{height})");
    }
    if cfg.spp == 0 {
        bail!("--spp must be >= 1");
    }
    if cfg.max_bounces == 0 {
        bail!("--bounces must be >= 1");
    }

    let raw_tris = flatten_scene_tris(triangles, instances, registry);
    let tri_count = raw_tris.len();
    let (bvh_tris, bvh_nodes) = build_bvh(raw_tris);

    let ctx = GpuContext::new(cfg.software)?;
    let shader = ctx
        .device
        .create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pathtrace-cs"),
            source: wgpu::ShaderSource::Wgsl(PATHTRACE_WGSL.into()),
        });

    let bgl = ctx
        .device
        .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pathtrace-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: std::num::NonZeroU64::new(
                            std::mem::size_of::<PtUniforms>() as u64,
                        ),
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
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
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
    let pl = ctx
        .device
        .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pathtrace-pl"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
    let pipeline = ctx
        .device
        .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("pathtrace-pipeline"),
            layout: Some(&pl),
            module: &shader,
            entry_point: Some("cs_pathtrace"),
            compilation_options: Default::default(),
            cache: ctx.pipeline_cache.as_ref(),
        });
    let atrous_pipeline = ctx
        .device
        .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("pathtrace-atrous-pipeline"),
            layout: Some(&pl),
            module: &shader,
            entry_point: Some("cs_atrous"),
            compilation_options: Default::default(),
            cache: ctx.pipeline_cache.as_ref(),
        });

    let px_count = (width as usize) * (height as usize);
    let out_bytes = (px_count * 4) as u64;
    let accum_bytes = (px_count * 16) as u64;

    let uniform_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("pathtrace-uniform"),
        size: std::mem::size_of::<PtUniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let tri_buf = ctx
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pathtrace-tris"),
            contents: bytemuck::cast_slice(&bvh_tris),
            usage: wgpu::BufferUsages::STORAGE,
        });
    let node_buf = ctx
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pathtrace-bvh"),
            contents: bytemuck::cast_slice(&bvh_nodes),
            usage: wgpu::BufferUsages::STORAGE,
        });
    let accum_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("pathtrace-accum"),
        size: accum_bytes,
        usage: wgpu::BufferUsages::STORAGE,
        mapped_at_creation: false,
    });
    let gbuf_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("pathtrace-gbuf"),
        size: accum_bytes,
        usage: wgpu::BufferUsages::STORAGE,
        mapped_at_creation: false,
    });
    let hdr_a = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("pathtrace-hdr-a"),
        size: accum_bytes,
        usage: wgpu::BufferUsages::STORAGE,
        mapped_at_creation: false,
    });
    let hdr_b = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("pathtrace-hdr-b"),
        size: accum_bytes,
        usage: wgpu::BufferUsages::STORAGE,
        mapped_at_creation: false,
    });
    let out_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("pathtrace-out"),
        size: out_bytes,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("pathtrace-readback"),
        size: out_bytes,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let make_bg = |hdr_in: &wgpu::Buffer, hdr_out: &wgpu::Buffer| {
        ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pathtrace-bg"),
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: tri_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: node_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: accum_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: out_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: gbuf_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: hdr_in.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: hdr_out.as_entire_binding(),
                },
            ],
        })
    };
    let bg_pt = make_bg(&hdr_b, &hdr_a); // cs_pathtrace writes linear HDR into hdr_a
    let bg_a_to_b = make_bg(&hdr_a, &hdr_b);
    let bg_b_to_a = make_bg(&hdr_b, &hdr_a);

    let wg_x = width.div_ceil(8);
    let wg_y = height.div_ceil(8);
    let use_agx = u32::from(cfg.agx);
    let denoise_flag = u32::from(cfg.denoise);
    let mut done_spp = 0u32;
    while done_spp < cfg.spp {
        let batch = (cfg.spp - done_spp).min(SPP_BATCH);
        let finalize = u32::from(done_spp + batch >= cfg.spp);
        let u = PtUniforms {
            camera: *base_u,
            pt_params: [done_spp, batch, cfg.spp, cfg.max_bounces],
            pt_meta: [tri_count as u32, bvh_nodes.len() as u32, cfg.seed, finalize],
            pt_post: [0, use_agx, 0, denoise_flag],
        };
        ctx.queue
            .write_buffer(&uniform_buf, 0, bytemuck::bytes_of(&u));

        let mut enc = ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("pathtrace-enc"),
            });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("pathtrace-pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bg_pt, &[]);
            pass.dispatch_workgroups(wg_x, wg_y, 1);
        }
        if finalize != 0 && !cfg.denoise {
            enc.copy_buffer_to_buffer(&out_buf, 0, &readback_buf, 0, out_bytes);
        }
        ctx.queue.submit([enc.finish()]);
        let _ = ctx.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        done_spp += batch;
    }

    if cfg.denoise {
        // 4-iteration edge-preserving À-Trous wavelet filter (steps 1, 2, 4, 8).
        let steps: [u32; 4] = [1, 2, 4, 8];
        for (i, &step) in steps.iter().enumerate() {
            let is_final = u32::from(i + 1 == steps.len());
            let u = PtUniforms {
                camera: *base_u,
                pt_params: [0, 0, cfg.spp, cfg.max_bounces],
                pt_meta: [tri_count as u32, bvh_nodes.len() as u32, cfg.seed, 1],
                pt_post: [step, use_agx, is_final, 1],
            };
            ctx.queue
                .write_buffer(&uniform_buf, 0, bytemuck::bytes_of(&u));
            let mut enc = ctx
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("pathtrace-atrous-enc"),
                });
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("pathtrace-atrous-pass"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&atrous_pipeline);
                let bg = if i % 2 == 0 { &bg_a_to_b } else { &bg_b_to_a };
                pass.set_bind_group(0, bg, &[]);
                pass.dispatch_workgroups(wg_x, wg_y, 1);
            }
            if is_final != 0 {
                enc.copy_buffer_to_buffer(&out_buf, 0, &readback_buf, 0, out_bytes);
            }
            ctx.queue.submit([enc.finish()]);
            let _ = ctx.device.poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: None,
            });
        }
    }

    let slice = readback_buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = ctx.device.poll(wgpu::PollType::Wait {
        submission_index: None,
        timeout: None,
    });
    rx.recv()
        .context("pathtrace readback channel closed")?
        .context("failed to map pathtrace readback buffer")?;

    let rgba = slice
        .get_mapped_range()
        .context("failed to read mapped pathtrace buffer")?
        .to_vec();
    readback_buf.unmap();
    ctx.save_pipeline_cache();

    Ok((rgba, ctx.adapter_info, tri_count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pathtrace_wgsl_validates_with_naga() {
        let module = naga::front::wgsl::parse_str(PATHTRACE_WGSL).unwrap_or_else(|e| {
            panic!(
                "pathtrace.wgsl parse failed: {}",
                e.emit_to_string(PATHTRACE_WGSL)
            )
        });
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::default(),
        );
        validator
            .validate(&module)
            .unwrap_or_else(|e| panic!("pathtrace.wgsl validation failed: {e}"));
    }

    #[test]
    fn bvh_handles_empty_and_multiple_tris() {
        let (et, en) = build_bvh(Vec::new());
        assert_eq!(et.len(), 1);
        assert_eq!(en.len(), 1);

        let mk = |x: f32| PtTri {
            v0_rough: [x, 0.0, 0.0, 0.5],
            e1_metal: [1.0, 0.0, 0.0, 0.0],
            e2_emiss: [0.0, 1.0, 0.0, 0.0],
            n0_ao: [0.0, 0.0, 1.0, 1.0],
            n1_ink: [0.0, 0.0, 1.0, 0.0],
            n2_smooth: [0.0, 0.0, 1.0, 0.0],
            albedo: [0.5, 0.5, 0.5, 0.0],
        };
        let tris: Vec<PtTri> = (0..12).map(|i| mk(i as f32 * 2.0)).collect();
        let (out_t, nodes) = build_bvh(tris);
        assert_eq!(out_t.len(), 12);
        assert!(nodes.len() > 1);
        assert_eq!(nodes[0].count, 0);
    }

    #[test]
    fn sah_bvh_bounds_are_valid_and_isolates_cluster_from_outliers() {
        let mk_sized = |x: f32, s: f32| PtTri {
            v0_rough: [x, 0.0, 0.0, 0.5],
            e1_metal: [s, 0.0, 0.0, 0.0],
            e2_emiss: [0.0, s, 0.0, 0.0],
            n0_ao: [0.0, 0.0, 1.0, 1.0],
            n1_ink: [0.0, 0.0, 1.0, 0.0],
            n2_smooth: [0.0, 0.0, 1.0, 0.0],
            albedo: [0.5, 0.5, 0.5, 0.0],
        };
        let mut tris: Vec<PtTri> = (0..64).map(|i| mk_sized(i as f32 * 0.02, 0.05)).collect();
        tris.push(mk_sized(20.0, 4.0));
        tris.push(mk_sized(40.0, 4.0));
        let expected_len = tris.len();
        let (out_t, nodes) = build_bvh(tris);
        assert_eq!(out_t.len(), expected_len);

        fn check_node(nodes: &[PtBvhNode], tris: &[PtTri], idx: usize, visited_tris: &mut usize) {
            let n = nodes[idx];
            let nmin = Vec3::from_array(n.bmin);
            let nmax = Vec3::from_array(n.bmax);
            if n.count > 0 {
                let s = n.left_or_first as usize;
                let e = s + n.count as usize;
                for t in &tris[s..e] {
                    let (tmin, tmax) = tri_bounds(t);
                    assert!(tmin.cmpge(nmin - Vec3::splat(1e-5)).all());
                    assert!(tmax.cmple(nmax + Vec3::splat(1e-5)).all());
                }
                *visited_tris += n.count as usize;
            } else {
                let l = n.left_or_first as usize;
                let r = l + 1;
                let lmin = Vec3::from_array(nodes[l].bmin);
                let lmax = Vec3::from_array(nodes[l].bmax);
                let rmin = Vec3::from_array(nodes[r].bmin);
                let rmax = Vec3::from_array(nodes[r].bmax);
                assert!(lmin.cmpge(nmin - Vec3::splat(1e-5)).all());
                assert!(lmax.cmple(nmax + Vec3::splat(1e-5)).all());
                assert!(rmin.cmpge(nmin - Vec3::splat(1e-5)).all());
                assert!(rmax.cmple(nmax + Vec3::splat(1e-5)).all());
                check_node(nodes, tris, l, visited_tris);
                check_node(nodes, tris, r, visited_tris);
            }
        }

        let mut visited = 0;
        check_node(&nodes, &out_t, 0, &mut visited);
        assert_eq!(visited, expected_len);

        // SAH must split the tiny cluster cleanly away from the far large triangles at the root.
        let left = nodes[nodes[0].left_or_first as usize];
        let right = nodes[nodes[0].left_or_first as usize + 1];
        let left_span = left.bmax[0] - left.bmin[0];
        let right_span = right.bmax[0] - right.bmin[0];
        assert!(
            left_span < 3.0 || right_span < 3.0,
            "expected root SAH split to isolate tiny cluster (spans: {left_span}, {right_span})"
        );

        // All-identical centroids must still produce a valid tree without looping.
        let dup: Vec<PtTri> = (0..20).map(|_| mk_sized(1.0, 0.5)).collect();
        let (dup_out, dup_nodes) = build_bvh(dup);
        assert_eq!(dup_out.len(), 20);
        let mut dup_visited = 0;
        check_node(&dup_nodes, &dup_out, 0, &mut dup_visited);
        assert_eq!(dup_visited, 20);
    }
}
