use anyhow::{Context, Result, anyhow};
use crossbeam_channel::{Receiver, Sender};

pub const RING_SIZE: usize = 3;

#[derive(Copy, Clone, Debug)]
pub struct FrameTag {
    pub frame_idx: usize,
    pub pass_idx: usize,
    pub shot_num: usize,
    pub lens_mm: f32,
}

/// Sink for readback frames delivered strictly in FIFO submission order.
pub trait FrameConsumer {
    fn take_buffer(&mut self, tag: FrameTag) -> Vec<u8>;
    fn on_frame(&mut self, tag: FrameTag, buf: Vec<u8>) -> Result<()>;
}

/// Reusable one-shot `FrameConsumer` that keeps the latest readback buffer and recycles it
/// across warmup frames before the caller consumes the final output.
pub struct SingleFrameConsumer {
    frame: Option<Vec<u8>>,
    capacity: usize,
}

impl SingleFrameConsumer {
    pub fn new(capacity: usize) -> Self {
        Self {
            frame: None,
            capacity,
        }
    }

    pub fn take(self) -> Option<Vec<u8>> {
        self.frame
    }

    pub fn discard(&mut self) {
        self.frame = None;
    }
}

impl FrameConsumer for SingleFrameConsumer {
    fn take_buffer(&mut self, _tag: FrameTag) -> Vec<u8> {
        self.frame
            .take()
            .unwrap_or_else(|| Vec::with_capacity(self.capacity))
    }

    fn on_frame(&mut self, _tag: FrameTag, buf: Vec<u8>) -> Result<()> {
        self.frame = Some(buf);
        Ok(())
    }
}

pub const fn align_to(value: u32, alignment: u32) -> u32 {
    let rem = value % alignment;
    if rem == 0 {
        value
    } else {
        value + (alignment - rem)
    }
}

#[cfg(test)]
pub const fn padded_bytes_per_row(width: u32) -> u32 {
    align_to(width * 4, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

pub const fn padded_bytes_per_row_raw(unpadded_bpr: u32) -> u32 {
    align_to(unpadded_bpr, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

struct ReadbackSlot {
    staging: wgpu::Buffer,
    tx: Sender<std::result::Result<(), wgpu::BufferAsyncError>>,
    rx: Receiver<std::result::Result<(), wgpu::BufferAsyncError>>,
    pending: Option<(FrameTag, Option<wgpu::SubmissionIndex>)>,
}

pub(super) struct ReadbackRing {
    slots: [ReadbackSlot; RING_SIZE],
    next_slot: usize,
    unpadded_bpr: u32,
    padded_bpr: u32,
    rows: u32,
}

impl ReadbackRing {
    pub(super) fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        Self::new_with_layout(device, width * 4, height)
    }

    pub(super) fn new_nv12(device: &wgpu::Device, width: u32, height: u32) -> Self {
        Self::new_with_layout(device, width, height + height / 2)
    }

    /// Tightly-packed NV12 ring fed by `copy_buffer_to_buffer` (no 256-byte row padding).
    pub(super) fn new_nv12_packed(device: &wgpu::Device, width: u32, height: u32) -> Self {
        Self::new_with_exact_layout(device, width, width, height + height / 2)
    }

    fn new_with_layout(device: &wgpu::Device, unpadded_bpr: u32, rows: u32) -> Self {
        let padded_bpr = padded_bytes_per_row_raw(unpadded_bpr);
        Self::new_with_exact_layout(device, unpadded_bpr, padded_bpr, rows)
    }

    fn new_with_exact_layout(
        device: &wgpu::Device,
        unpadded_bpr: u32,
        padded_bpr: u32,
        rows: u32,
    ) -> Self {
        let staging_size = (padded_bpr as u64) * (rows as u64);

        let slots = std::array::from_fn(|i| {
            let (tx, rx) = crossbeam_channel::bounded(1);
            ReadbackSlot {
                staging: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(&format!("readback-staging-{i}")),
                    size: staging_size,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }),
                tx,
                rx,
                pending: None,
            }
        });

        Self {
            slots,
            next_slot: 0,
            unpadded_bpr,
            padded_bpr,
            rows,
        }
    }

    pub(super) fn is_zero_copy(&self) -> bool {
        self.unpadded_bpr == self.padded_bpr
    }

    pub(super) fn padded_bpr(&self) -> u32 {
        self.padded_bpr
    }

    pub(super) fn acquire_slot(&mut self) -> usize {
        let slot_idx = self.next_slot % RING_SIZE;
        self.next_slot += 1;
        slot_idx
    }

    pub(super) fn staging_buffer(&self, slot_idx: usize) -> &wgpu::Buffer {
        &self.slots[slot_idx].staging
    }

    pub(super) fn schedule_map(
        &mut self,
        slot_idx: usize,
        tag: FrameTag,
        sub_idx: Option<wgpu::SubmissionIndex>,
    ) {
        let tx = self.slots[slot_idx].tx.clone();
        self.slots[slot_idx]
            .staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
        self.slots[slot_idx].pending = Some((tag, sub_idx));
    }

    /// Drain all pending readback slots in strict FIFO submission order.
    pub(super) fn flush(
        &mut self,
        device: &wgpu::Device,
        consumer: &mut impl FrameConsumer,
    ) -> Result<()> {
        for offset in 0..RING_SIZE {
            let slot_idx = (self.next_slot + offset) % RING_SIZE;
            self.collect_slot(device, slot_idx, consumer)?;
        }
        Ok(())
    }

    pub(super) fn collect_slot(
        &mut self,
        device: &wgpu::Device,
        slot_idx: usize,
        consumer: &mut impl FrameConsumer,
    ) -> Result<()> {
        let Some((tag, sub_idx)) = self.slots[slot_idx].pending.take() else {
            return Ok(());
        };
        device
            .poll(wgpu::PollType::Wait {
                submission_index: sub_idx,
                timeout: None,
            })
            .context("wgpu device poll failed during readback")?;
        self.slots[slot_idx]
            .rx
            .recv()
            .context("readback channel closed unexpectedly")?
            .map_err(|e| anyhow!("staging buffer map_async failed: {e}"))?;

        let frame_bytes = (self.unpadded_bpr as usize) * (self.rows as usize);
        let mut out = consumer.take_buffer(tag);
        out.clear();
        if out.capacity() < frame_bytes {
            out.reserve_exact(frame_bytes - out.capacity());
        }

        {
            let mapped = self.slots[slot_idx]
                .staging
                .slice(..)
                .get_mapped_range()
                .context("staging buffer get_mapped_range failed")?;
            if self.unpadded_bpr == self.padded_bpr {
                out.extend_from_slice(&mapped[..frame_bytes]);
            } else {
                let src_stride = self.padded_bpr as usize;
                let dst_stride = self.unpadded_bpr as usize;
                for y in 0..self.rows as usize {
                    let s0 = y * src_stride;
                    out.extend_from_slice(&mapped[s0..s0 + dst_stride]);
                }
            }
        }
        self.slots[slot_idx].staging.unmap();
        consumer.on_frame(tag, out)
    }
}
