<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue';
import type { BeatGrid, QaMarker, ShotInfo } from '../types';

const props = defineProps<{
  totalFrames: number;
  fps: number;
  frame: number;
  shots: ShotInfo[];
  beatGrid: BeatGrid | null;
  waveformPeaks: number[];
  qaMarkers?: QaMarker[];
}>();

const emit = defineEmits<{
  scrub: [frame: number];
  scrubStart: [];
  scrubEnd: [];
}>();

const zoom = ref(1);
const trackRef = ref<HTMLElement | null>(null);
const waveCanvas = ref<HTMLCanvasElement | null>(null);
let dragging = false;

const safeTotal = computed(() => Math.max(1, props.totalFrames));
const durationSec = computed(() => safeTotal.value / Math.max(1, props.fps));
const trackWidthStyle = computed(() => ({
  width: `${zoom.value * 100}%`,
}));
const playheadLeft = computed(() => `${(props.frame / Math.max(1, safeTotal.value - 1)) * 100}%`);

const rulerTicks = computed(() => {
  const dur = durationSec.value;
  const step = dur <= 10 ? 1 : dur <= 30 ? 2 : dur <= 90 ? 5 : 10;
  const out: { pct: number; label: string }[] = [];
  for (let t = 0; t <= dur; t += step) {
    out.push({ pct: (t / Math.max(0.001, dur)) * 100, label: `${t.toFixed(0)}s` });
  }
  return out;
});

const beatTicks = computed(() => {
  const bg = props.beatGrid;
  if (!bg || bg.bpm <= 0) return [];
  const dur = durationSec.value;
  const beatDur = 60 / bg.bpm;
  const maxBeats = Math.min(400, Math.ceil((dur - bg.beat_offset_sec) / beatDur) + 1);
  const bpb = Math.max(1, bg.beats_per_bar);
  const out: { pct: number; bar: boolean }[] = [];
  for (let i = 0; i < maxBeats; i++) {
    const t = bg.beat_offset_sec + i * beatDur;
    if (t < 0 || t > dur) continue;
    out.push({ pct: (t / Math.max(0.001, dur)) * 100, bar: i % bpb === 0 });
  }
  return out;
});

function isActiveShot(shot: ShotInfo) {
  return props.frame >= shot.first && props.frame < shot.end_exclusive;
}

function drawWaveform() {
  const canvas = waveCanvas.value;
  if (!canvas) return;
  const peaks = props.waveformPeaks;
  const w = Math.max(1, canvas.clientWidth);
  const h = Math.max(1, canvas.clientHeight);
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  ctx.clearRect(0, 0, w, h);
  if (!peaks.length) return;
  const mid = h / 2;
  ctx.fillStyle = '#4ade80';
  for (let x = 0; x < w; x++) {
    const i = Math.min(peaks.length - 1, Math.floor((x / w) * peaks.length));
    const amp = Math.max(0.02, peaks[i] ?? 0);
    const span = amp * (mid - 2);
    ctx.fillRect(x, mid - span, 1, Math.max(1, span * 2));
  }
}

function seekFromClientX(clientX: number) {
  const el = trackRef.value;
  if (!el) return;
  const rect = el.getBoundingClientRect();
  const frac = Math.max(0, Math.min(1, (clientX - rect.left) / Math.max(1, rect.width)));
  const f = Math.round(frac * Math.max(0, safeTotal.value - 1));
  emit('scrub', f);
}

function onPointerDown(e: PointerEvent) {
  dragging = true;
  (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  emit('scrubStart');
  seekFromClientX(e.clientX);
}

function onPointerMove(e: PointerEvent) {
  if (!dragging) return;
  seekFromClientX(e.clientX);
}

function onPointerUp(e: PointerEvent) {
  if (!dragging) return;
  dragging = false;
  (e.currentTarget as HTMLElement).releasePointerCapture(e.pointerId);
  emit('scrubEnd');
}

watch(
  () => [props.waveformPeaks, zoom.value],
  () => requestAnimationFrame(drawWaveform),
);

onMounted(() => {
  requestAnimationFrame(drawWaveform);
});
</script>

<template>
  <div class="timeline-dock">
    <div class="timeline-head">
      <span>TIMELINE · {{ shots.length }} shot{{ shots.length === 1 ? '' : 's' }} · {{ durationSec.toFixed(2) }}s</span>
      <div style="display:flex;align-items:center;gap:8px">
        <span>Zoom {{ zoom.toFixed(1) }}×</span>
        <input v-model.number="zoom" type="range" min="1" max="8" step="0.5" style="width:110px;accent-color:var(--accent)" />
      </div>
    </div>
    <div class="timeline-scroll">
      <div
        ref="trackRef"
        class="timeline-track"
        :style="trackWidthStyle"
        @pointerdown="onPointerDown"
        @pointermove="onPointerMove"
        @pointerup="onPointerUp"
      >
        <div class="tl-ruler">
          <div v-for="tick in rulerTicks" :key="tick.label" class="tl-tick" :style="{ left: tick.pct + '%' }">
            {{ tick.label }}
          </div>
          <div
            v-for="(bt, idx) in beatTicks"
            :key="idx"
            class="tl-beat"
            :class="{ bar: bt.bar }"
            :style="{ left: bt.pct + '%' }"
          />
        </div>

        <div class="tl-shots">
          <div
            v-for="s in shots"
            :key="s.shot"
            class="tl-shot"
            :class="{ active: isActiveShot(s) }"
            :style="{
              left: (s.first / safeTotal) * 100 + '%',
              width: Math.max(0.4, (s.frames / safeTotal) * 100) + '%',
            }"
            :title="`S${String(s.shot).padStart(2, '0')} ${s.name} (${s.frames}f)`"
          >
            S{{ String(s.shot).padStart(2, '0') }} · {{ s.name }}
          </div>
        </div>

        <div
          v-for="s in shots.slice(1)"
          :key="'cut-' + s.shot"
          class="tl-cut"
          :style="{ left: (s.first / safeTotal) * 100 + '%' }"
        />

        <canvas v-if="waveformPeaks.length" ref="waveCanvas" class="tl-wave" />

        <div
          v-for="(m, idx) in qaMarkers ?? []"
          :key="'qa-' + idx"
          :title="`${m.kind}: ${m.label} (F${m.frame})`"
          :style="{
            position: 'absolute',
            top: '0px',
            bottom: '0px',
            left: (m.frame / Math.max(1, safeTotal - 1)) * 100 + '%',
            width: '2px',
            background: m.kind === 'audio_pop' ? '#ef4444' : '#f59e0b',
            pointerEvents: 'auto',
            cursor: 'pointer',
            zIndex: 4,
          }"
          @click.stop="emit('scrub', m.frame)"
        />

        <div class="tl-playhead" :style="{ left: playheadLeft }" />
      </div>
    </div>
  </div>
</template>
