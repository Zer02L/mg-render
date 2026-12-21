use anyhow::{Result, bail};

use crate::scene::{InstanceData, SceneInstance};

const COUNTING_SORT_MAX_MESH_ID: u32 = 65_536;

#[derive(Copy, Clone, Debug)]
pub(super) struct DrawBatch {
    pub(super) mesh_tri_count: u32,
    pub(super) first_instance: u32,
    pub(super) instance_count: u32,
}

#[derive(Default)]
pub(super) struct InstanceBatcher {
    batches: Vec<DrawBatch>,
    sorted_instances: Vec<InstanceData>,
    bucket_counts: Vec<u32>,
    bucket_tri_counts: Vec<u32>,
    bucket_offsets: Vec<u32>,
    order_indices: Vec<usize>,
}

impl InstanceBatcher {
    pub(super) fn batches(&self) -> &[DrawBatch] {
        &self.batches
    }

    pub(super) fn sorted_instances(&self) -> &[InstanceData] {
        &self.sorted_instances
    }

    pub(super) fn pack(&mut self, instances: &[SceneInstance]) {
        self.batches.clear();
        self.sorted_instances.clear();
        if instances.is_empty() {
            return;
        }
        self.sorted_instances.reserve(instances.len());

        let mut already_sorted = true;
        let mut max_mesh_id = instances[0].mesh_id.0;
        let mut prev_id = max_mesh_id;
        for inst in &instances[1..] {
            let id = inst.mesh_id.0;
            if id < prev_id {
                already_sorted = false;
            }
            if id > max_mesh_id {
                max_mesh_id = id;
            }
            prev_id = id;
        }

        if already_sorted {
            emit_sorted_runs(
                &mut self.batches,
                &mut self.sorted_instances,
                instances.iter(),
            );
            return;
        }

        if max_mesh_id < COUNTING_SORT_MAX_MESH_ID {
            self.pack_counting_sort(instances, max_mesh_id);
            return;
        }

        self.order_indices.clear();
        self.order_indices.extend(0..instances.len());
        self.order_indices
            .sort_by_key(|&idx| instances[idx].mesh_id.0);
        emit_sorted_runs(
            &mut self.batches,
            &mut self.sorted_instances,
            self.order_indices.iter().map(|&idx| &instances[idx]),
        );
    }

    fn pack_counting_sort(&mut self, instances: &[SceneInstance], max_mesh_id: u32) {
        let buckets = (max_mesh_id as usize) + 1;
        self.bucket_counts.clear();
        self.bucket_counts.resize(buckets, 0);
        self.bucket_tri_counts.clear();
        self.bucket_tri_counts.resize(buckets, 0);
        for inst in instances {
            let bi = inst.mesh_id.0 as usize;
            self.bucket_counts[bi] += 1;
            self.bucket_tri_counts[bi] = inst.tri_count;
        }
        self.bucket_offsets.clear();
        self.bucket_offsets.reserve(buckets);
        let mut running = 0u32;
        for &count in &self.bucket_counts {
            self.bucket_offsets.push(running);
            running += count;
        }
        // Pre-size output with placeholder elements and scatter in O(N).
        self.sorted_instances
            .resize(instances.len(), instances[0].data);
        for inst in instances {
            let dst = &mut self.bucket_offsets[inst.mesh_id.0 as usize];
            self.sorted_instances[*dst as usize] = inst.data;
            *dst += 1;
        }
        let mut start = 0u32;
        for (mesh_idx, &count) in self.bucket_counts.iter().enumerate() {
            if count == 0 {
                continue;
            }
            self.batches.push(DrawBatch {
                mesh_tri_count: self.bucket_tri_counts[mesh_idx],
                first_instance: start,
                instance_count: count,
            });
            start += count;
        }
    }
}

fn emit_sorted_runs<'a>(
    batches: &mut Vec<DrawBatch>,
    sorted_instances: &mut Vec<InstanceData>,
    mut iter: impl Iterator<Item = &'a SceneInstance>,
) {
    let Some(first) = iter.next() else {
        return;
    };
    let mut cur_mesh = first.mesh_id;
    let mut cur_tris = first.tri_count;
    let mut cur_start = 0u32;
    sorted_instances.push(first.data);

    for inst in iter {
        if inst.mesh_id != cur_mesh {
            let cur_pos = sorted_instances.len() as u32;
            batches.push(DrawBatch {
                mesh_tri_count: cur_tris,
                first_instance: cur_start,
                instance_count: cur_pos - cur_start,
            });
            cur_mesh = inst.mesh_id;
            cur_tris = inst.tri_count;
            cur_start = cur_pos;
        }
        sorted_instances.push(inst.data);
    }

    let end_pos = sorted_instances.len() as u32;
    batches.push(DrawBatch {
        mesh_tri_count: cur_tris,
        first_instance: cur_start,
        instance_count: end_pos - cur_start,
    });
}

pub(super) fn grow_storage_buffer(
    device: &wgpu::Device,
    label: &str,
    current_cap: u64,
    initial_cap: u64,
    needed_bytes: u64,
    max_binding_size: u64,
) -> Result<Option<(wgpu::Buffer, u64)>> {
    if needed_bytes <= current_cap {
        return Ok(None);
    }
    if needed_bytes > max_binding_size {
        bail!(
            "{label} ({needed_bytes} B) exceeds GPU max_storage_buffer_binding_size ({max_binding_size} B)"
        );
    }
    let new_cap = needed_bytes
        .next_power_of_two()
        .max(initial_cap)
        .min(max_binding_size);
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: new_cap,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    Ok(Some((buf, new_cap)))
}
