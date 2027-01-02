<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import CodeEditor from './components/CodeEditor.vue';
import Timeline from './components/Timeline.vue';
import type { SceneVarValue, StudioCommand, StudioSnapshot } from './types';

const snap = ref<StudioSnapshot | null>(null);
const frameUrl = ref<string>('');
const wsConnected = ref(false);
const activeTab = ref<'code' | 'vars' | 'qa'>('code');

// Editor state
const selectedFile = ref<string>('');
const editorContent = ref<string>('');
const savedContent = ref<string>('');
const savingFile = ref(false);
const editorRef = ref<InstanceType<typeof CodeEditor> | null>(null);

// Vars draft form
const newVarKey = ref('');
const newVarType = ref<'number' | 'bool' | 'string' | 'color'>('number');
const newVarVal = ref('1.0');

// Audio sync
const audioRef = ref<HTMLAudioElement | null>(null);
const muted = ref(false);

let ws: WebSocket | null = null;
let reconnectTimer: number | null = null;
let currentBlobUrl: string | null = null;

const isDirty = computed(() => editorContent.value !== savedContent.value);

const selectedFileKind = computed(() => {
  const f = snap.value?.files.find((x) => x.path === selectedFile.value);
  return f?.kind ?? 'luau';
});

const activeShot = computed(() => {
  const s = snap.value;
  if (!s) return null;
  return s.shots.find((sh) => s.frame >= sh.first && s.frame < sh.end_exclusive) ?? s.shots[0] ?? null;
});

const timecode = computed(() => {
  const s = snap.value;
  if (!s) return '0.00s';
  return `${(s.frame / Math.max(1, s.fps)).toFixed(2)}s`;
});

const beatLabel = computed(() => {
  const s = snap.value;
  if (!s?.beat_grid) return null;
  const bg = s.beat_grid;
  const t = s.frame / Math.max(1, s.fps);
  const beat = (t - bg.beat_offset_sec) * (bg.bpm / 60);
  const bi = Math.floor(beat);
  const bpb = Math.max(1, bg.beats_per_bar);
  const bar = Math.floor(bi / bpb) + 1;
  const inBar = (((bi % bpb) + bpb) % bpb) + 1;
  return `B${bar}:${inBar}`;
});

const audioSrc = computed(() => {
  const s = snap.value;
  if (!s?.has_audio) return '';
  return `/api/audio.wav?rev=${s.audio_rev}`;
});

function sendCmd(cmd: StudioCommand) {
  if (ws && ws.readyState === WebSocket.OPEN) {
    ws.send(JSON.stringify(cmd));
  }
}

async function loadFile(path: string) {
  if (!path) return;
  try {
    const res = await fetch(`/api/file?path=${encodeURIComponent(path)}`);
    if (!res.ok) return;
    const data = (await res.json()) as { path: string; content: string };
    selectedFile.value = data.path;
    editorContent.value = data.content;
    savedContent.value = data.content;
  } catch {
    // ignore transient network errors
  }
}

async function saveCurrentFile() {
  if (!selectedFile.value || savingFile.value) return;
  savingFile.value = true;
  try {
    const res = await fetch('/api/file', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ path: selectedFile.value, content: editorContent.value }),
    });
    if (res.ok) {
      savedContent.value = editorContent.value;
      const updated = (await res.json()) as StudioSnapshot;
      if (updated && updated.scene) {
        snap.value = updated;
      }
    }
  } finally {
    savingFile.value = false;
  }
}

function jumpToError() {
  const line = snap.value?.error_line;
  if (!line) return;
  activeTab.value = 'code';
  if (snap.value?.main_file && selectedFile.value !== snap.value.main_file && !isDirty.value) {
    loadFile(snap.value.main_file).then(() => {
      requestAnimationFrame(() => editorRef.value?.jumpToLine(line));
    });
    return;
  }
  requestAnimationFrame(() => editorRef.value?.jumpToLine(line));
}

function syncAudioState() {
  const el = audioRef.value;
  const s = snap.value;
  if (!el || !s?.has_audio) return;
  const targetSec = s.frame / Math.max(1, s.fps);
  el.muted = muted.value;
  if (Math.abs(el.currentTime - targetSec) > 0.18) {
    el.currentTime = targetSec;
  }
  if (s.playing && el.paused) {
    el.play().catch(() => {});
  } else if (!s.playing && !el.paused) {
    el.pause();
  }
}

function connectWs() {
  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  const url = `${proto}//${location.host}/ws`;
  ws = new WebSocket(url);
  ws.binaryType = 'arraybuffer';

  ws.onopen = () => {
    wsConnected.value = true;
  };

  ws.onmessage = (ev) => {
    if (typeof ev.data === 'string') {
      try {
        const msg = JSON.parse(ev.data) as { type: string; data: StudioSnapshot };
        if (msg.type === 'snapshot' && msg.data) {
          const prevMain = snap.value?.main_file;
          snap.value = msg.data;
          if (!selectedFile.value || (prevMain && prevMain !== msg.data.main_file)) {
            loadFile(msg.data.main_file);
          }
          syncAudioState();
        }
      } catch {
        // ignore malformed message
      }
      return;
    }

    const bytes = new Uint8Array(ev.data as ArrayBuffer);
    if (bytes.length > 5 && bytes[0] === 0x01) {
      const dv = new DataView(bytes.buffer, bytes.byteOffset, 5);
      const frameIdx = dv.getUint32(1, true);
      if (snap.value) {
        snap.value.frame = frameIdx;
      }
      const pngBytes = bytes.slice(5);
      const blob = new Blob([pngBytes], { type: 'image/png' });
      const nextUrl = URL.createObjectURL(blob);
      const oldUrl = currentBlobUrl;
      currentBlobUrl = nextUrl;
      frameUrl.value = nextUrl;
      if (oldUrl) {
        URL.revokeObjectURL(oldUrl);
      }
      syncAudioState();
    }
  };

  ws.onclose = () => {
    wsConnected.value = false;
    reconnectTimer = window.setTimeout(connectWs, 1000);
  };
}

function onScrub(frame: number) {
  if (snap.value) {
    snap.value.frame = frame;
  }
  sendCmd({ type: 'set_frame', frame });
  syncAudioState();
}

function onScrubStart() {
  sendCmd({ type: 'set_playing', playing: false });
}

function updateVar(key: string, value: SceneVarValue) {
  sendCmd({ type: 'set_var', key, value });
}

function removeVar(key: string) {
  sendCmd({ type: 'remove_var', key });
}

function submitNewVar() {
  const key = newVarKey.value.trim();
  if (!key) return;
  let value: SceneVarValue = newVarVal.value;
  if (newVarType.value === 'bool') {
    value = newVarVal.value === 'true';
  } else if (newVarType.value === 'number') {
    const n = Number(newVarVal.value);
    if (!Number.isFinite(n)) return;
    value = n;
  } else if (newVarType.value === 'color') {
    const hex = newVarVal.value.replace('#', '');
    value = `0x${hex}`;
  }
  sendCmd({ type: 'set_var', key, value });
  newVarKey.value = '';
}

function formatHexColor(v: number): string {
  return `#${Math.max(0, Math.min(0xffffff, Math.round(v))).toString(16).padStart(6, '0')}`;
}

function isLikelyColor(key: string, val: SceneVarValue): val is number {
  return typeof val === 'number' && /color|accent|tint|bg|fg/i.test(key) && val >= 0 && val <= 0xffffff && Number.isInteger(val);
}

function onGlobalKey(e: KeyboardEvent) {
  const target = e.target as HTMLElement | null;
  if (target && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.closest('.cm-editor'))) {
    return;
  }
  if (e.code === 'Space') {
    e.preventDefault();
    sendCmd({ type: 'set_playing', playing: !snap.value?.playing });
  } else if (e.key === 'ArrowRight') {
    e.preventDefault();
    sendCmd({ type: 'step', delta: 1 });
  } else if (e.key === 'ArrowLeft') {
    e.preventDefault();
    sendCmd({ type: 'step', delta: -1 });
  } else if (e.key === '[') {
    sendCmd({ type: 'jump_shot', delta: -1 });
  } else if (e.key === ']') {
    sendCmd({ type: 'jump_shot', delta: 1 });
  } else if (e.key === 'g' || e.key === 'G') {
    sendCmd({ type: 'set_guides', guides: !snap.value?.guides });
  } else if (e.key === 'e' || e.key === 'E') {
    sendCmd({ type: 'export_png' });
  } else if (e.key === 'r' || e.key === 'R') {
    sendCmd({ type: 'export_mp4' });
  } else if (/^[1-7]$/.test(e.key) && snap.value) {
    const pass = snap.value.passes[Number(e.key) - 1];
    if (pass) sendCmd({ type: 'set_pass', pass });
  }
}

watch(
  () => snap.value?.playing,
  () => syncAudioState(),
);

onMounted(() => {
  connectWs();
  window.addEventListener('keydown', onGlobalKey);
});

onBeforeUnmount(() => {
  window.removeEventListener('keydown', onGlobalKey);
  if (reconnectTimer !== null) clearTimeout(reconnectTimer);
  ws?.close();
  if (currentBlobUrl) URL.revokeObjectURL(currentBlobUrl);
});
</script>

<template>
  <div class="studio">
    <audio v-if="audioSrc" ref="audioRef" :src="audioSrc" preload="auto" style="display:none" />

    <!-- Top bar -->
    <header class="topbar">
      <div class="topbar-left">
        <span class="brand"><span class="brand-dot" />mg-studio</span>
        <span class="scene-name">{{ snap?.scene ?? 'connecting…' }}</span>
        <span class="pill" :class="wsConnected ? 'ok' : 'err'">{{ wsConnected ? 'LIVE' : 'OFFLINE' }}</span>
        <span v-if="snap" class="pill">{{ snap.width }}×{{ snap.height }} · {{ snap.fps }}fps</span>
      </div>

      <div class="topbar-right">
        <div v-if="snap" class="pass-group">
          <button
            v-for="(p, idx) in snap.passes"
            :key="p"
            class="pass-btn"
            :class="{ active: snap.pass === p }"
            :title="`Key ${idx + 1}`"
            @click="sendCmd({ type: 'set_pass', pass: p })"
          >
            {{ p }}
          </button>
        </div>
        <button class="btn" :class="{ active: snap?.guides }" title="Key G" @click="sendCmd({ type: 'set_guides', guides: !snap?.guides })">
          Guides
        </button>
        <button class="btn" title="Reload scene" @click="sendCmd({ type: 'reload' })">Reload</button>
        <button class="btn" title="Key E" @click="sendCmd({ type: 'export_png' })">PNG</button>
        <button class="btn primary" title="Key R" @click="sendCmd({ type: 'export_mp4' })">Export MP4</button>
      </div>
    </header>

    <!-- Main workspace -->
    <main class="workspace">
      <section class="viewport-col">
        <div class="stage">
          <img v-if="frameUrl" :src="frameUrl" class="stage-frame" alt="Scene preview" />
          <div v-else class="empty-hint">Waiting for frame…</div>

          <div v-if="snap" class="stage-hud">
            <span class="hud-chip">{{ snap.pass }}</span>
            <span v-if="activeShot" class="hud-chip">S{{ String(activeShot.shot).padStart(2, '0') }} · {{ activeShot.name }}</span>
            <span v-if="beatLabel" class="hud-chip">{{ beatLabel }}</span>
            <span v-if="snap.audio_lufs !== null" class="hud-chip">{{ snap.audio_lufs.toFixed(1) }} LUFS</span>
          </div>

          <div v-if="snap?.reload_error" class="error-overlay">
            <pre>{{ snap.reload_error }}</pre>
            <button v-if="snap.error_line" class="btn sm" @click="jumpToError">
              Line {{ snap.error_line }}
            </button>
          </div>
        </div>

        <div class="transport">
          <div class="transport-group">
            <button class="btn sm" title="Prev shot ([)" @click="sendCmd({ type: 'jump_shot', delta: -1 })">⏮</button>
            <button class="btn sm" title="Prev frame (←)" @click="sendCmd({ type: 'step', delta: -1 })">◀</button>
            <button class="btn primary sm" title="Play / Pause (Space)" @click="sendCmd({ type: 'set_playing', playing: !snap?.playing })">
              {{ snap?.playing ? 'Pause' : 'Play' }}
            </button>
            <button class="btn sm" title="Next frame (→)" @click="sendCmd({ type: 'step', delta: 1 })">▶</button>
            <button class="btn sm" title="Next shot (])" @click="sendCmd({ type: 'jump_shot', delta: 1 })">⏭</button>
            <span v-if="snap" class="timecode">
              F{{ String(snap.frame).padStart(4, '0') }}/{{ snap.total_frames }}
            </span>
            <span class="timecode-sub">{{ timecode }}</span>
          </div>

          <div class="transport-group">
            <span v-if="snap?.last_export" class="status-toast" :class="{ err: !snap.last_export.ok }">
              {{ snap.last_export.message }}
            </span>
            <button v-if="snap?.has_audio" class="btn sm" :class="{ active: !muted }" @click="muted = !muted; syncAudioState()">
              {{ muted ? 'Muted' : 'Audio' }}
            </button>
          </div>
        </div>
      </section>

      <aside class="side-panel">
        <div class="tab-bar">
          <button class="tab-btn" :class="{ active: activeTab === 'code' }" @click="activeTab = 'code'">
            Code
            <span v-if="isDirty" class="tab-badge warn">●</span>
          </button>
          <button class="tab-btn" :class="{ active: activeTab === 'vars' }" @click="activeTab = 'vars'">
            Vars
            <span class="tab-badge">{{ snap ? Object.keys(snap.vars).length : 0 }}</span>
          </button>
          <button class="tab-btn" :class="{ active: activeTab === 'qa' }" @click="activeTab = 'qa'">
            Shots &amp; QA
            <span class="tab-badge" :class="{ warn: (snap?.warnings.length ?? 0) > 0 }">
              {{ snap?.warnings.length ?? 0 }}
            </span>
          </button>
        </div>

        <!-- CodeMirror tab -->
        <div v-show="activeTab === 'code'" class="tab-body">
          <div class="editor-toolbar">
            <select
              class="file-select"
              :value="selectedFile"
              @change="loadFile(($event.target as HTMLSelectElement).value)"
            >
              <option v-for="f in snap?.files ?? []" :key="f.path" :value="f.path">
                {{ f.path }}{{ f.is_main ? ' (main)' : '' }}
              </option>
            </select>
            <button class="btn sm primary" :disabled="!isDirty || savingFile" title="Ctrl/Cmd+S" @click="saveCurrentFile">
              {{ savingFile ? 'Saving…' : 'Save' }}
            </button>
          </div>
          <CodeEditor
            ref="editorRef"
            v-model="editorContent"
            :file-kind="selectedFileKind"
            :error-line="snap?.error_line ?? null"
            @save="saveCurrentFile"
          />
        </div>

        <!-- Vars inspector tab -->
        <div v-show="activeTab === 'vars'" class="tab-body">
          <div class="pane-scroll">
            <div class="section-title">Scene variables (`var(key, default)`)</div>
            <div v-if="snap?.vars_schema && Object.keys(snap.vars_schema).length" style="margin-bottom:10px">
              <div class="section-title" style="opacity:0.75;font-size:10px">Schema controls</div>
              <div v-for="(entry, skey) in snap.vars_schema" :key="'schema-' + skey" class="var-row">
                <span class="var-key" :title="entry.description || String(skey)">{{ skey }}</span>
                <label v-if="entry.type === 'bool'" style="display:flex;align-items:center;gap:6px;cursor:pointer">
                  <input
                    type="checkbox"
                    :checked="Boolean(snap.vars[skey] ?? entry.default ?? false)"
                    @change="updateVar(String(skey), ($event.target as HTMLInputElement).checked)"
                  />
                  <span class="timecode-sub">{{ Boolean(snap.vars[skey] ?? entry.default ?? false) ? 'true' : 'false' }}</span>
                </label>
                <div v-else-if="entry.type === 'color'" class="num-combo">
                  <input
                    type="color"
                    :value="formatHexColor(Number(snap.vars[skey] ?? entry.default ?? 0xff5500))"
                    @input="updateVar(String(skey), '0x' + ($event.target as HTMLInputElement).value.slice(1))"
                  />
                  <span class="timecode-sub">{{ formatHexColor(Number(snap.vars[skey] ?? entry.default ?? 0xff5500)) }}</span>
                </div>
                <select
                  v-else-if="entry.type === 'string' && entry.choices?.length"
                  class="input"
                  :value="String(snap.vars[skey] ?? entry.default ?? entry.choices[0])"
                  @change="updateVar(String(skey), ($event.target as HTMLSelectElement).value)"
                >
                  <option v-for="c in entry.choices" :key="c" :value="c">{{ c }}</option>
                </select>
                <div v-else-if="entry.type === 'number'" class="num-combo" style="gap:6px">
                  <input
                    v-if="entry.min !== undefined && entry.max !== undefined"
                    type="range"
                    :min="entry.min"
                    :max="entry.max"
                    :step="(entry.max - entry.min) / 100"
                    :value="Number(snap.vars[skey] ?? entry.default ?? entry.min)"
                    style="width:80px;accent-color:var(--accent)"
                    @input="updateVar(String(skey), Number(($event.target as HTMLInputElement).value))"
                  />
                  <input
                    type="number"
                    step="any"
                    class="input"
                    style="width:68px"
                    :min="entry.min"
                    :max="entry.max"
                    :value="Number(snap.vars[skey] ?? entry.default ?? 0)"
                    @change="updateVar(String(skey), Number(($event.target as HTMLInputElement).value))"
                  />
                </div>
                <input
                  v-else
                  class="input"
                  type="text"
                  :value="String(snap.vars[skey] ?? entry.default ?? '')"
                  @change="updateVar(String(skey), ($event.target as HTMLInputElement).value)"
                />
                <button v-if="skey in snap.vars" class="btn sm" title="Reset to default" @click="removeVar(String(skey))">↺</button>
              </div>
            </div>
            <div v-if="snap && Object.keys(snap.vars).length === 0 && !(snap.vars_schema && Object.keys(snap.vars_schema).length)" class="empty-hint">
              No active variable overrides. Pass <code>--set key=val</code> or add one below.
            </div>
            <div v-for="(val, key) in snap?.vars ?? {}" :key="key" class="var-row">
              <span class="var-key" :title="String(key)">{{ key }}</span>

              <label v-if="typeof val === 'boolean'" style="display:flex;align-items:center;gap:6px;cursor:pointer">
                <input type="checkbox" :checked="val" @change="updateVar(String(key), ($event.target as HTMLInputElement).checked)" />
                <span class="timecode-sub">{{ val ? 'true' : 'false' }}</span>
              </label>

              <div v-else-if="isLikelyColor(String(key), val)" class="num-combo">
                <input
                  type="color"
                  :value="formatHexColor(val)"
                  @input="updateVar(String(key), '0x' + ($event.target as HTMLInputElement).value.slice(1))"
                />
                <span class="timecode-sub">{{ formatHexColor(val) }}</span>
              </div>

              <div v-else-if="typeof val === 'number'" class="num-combo">
                <input
                  type="number"
                  step="any"
                  class="input"
                  :value="val"
                  @change="updateVar(String(key), Number(($event.target as HTMLInputElement).value))"
                />
              </div>

              <input
                v-else
                class="input"
                type="text"
                :value="val"
                @change="updateVar(String(key), ($event.target as HTMLInputElement).value)"
              />

              <button class="btn sm" title="Remove override" @click="removeVar(String(key))">×</button>
            </div>

            <form class="add-var-form" @submit.prevent="submitNewVar">
              <input v-model="newVarKey" class="input" placeholder="key" />
              <select v-model="newVarType" class="input">
                <option value="number">num</option>
                <option value="bool">bool</option>
                <option value="color">color</option>
                <option value="string">str</option>
              </select>
              <input v-model="newVarVal" class="input" placeholder="value" />
              <button class="btn sm primary" type="submit">Set</button>
            </form>
          </div>
        </div>

        <!-- Shots & QA tab -->
        <div v-show="activeTab === 'qa'" class="tab-body">
          <div class="pane-scroll">
            <div class="section-title">Shots</div>
            <button
              v-for="s in snap?.shots ?? []"
              :key="s.shot"
              class="shot-item"
              :class="{ active: activeShot?.shot === s.shot }"
              @click="onScrub(s.first)"
            >
              <div>
                <strong>S{{ String(s.shot).padStart(2, '0') }}</strong> · {{ s.name }}
                <span v-if="s.transition" class="shot-meta"> ({{ s.transition.kind }} {{ s.transition.frames }}f)</span>
              </div>
              <span class="shot-meta">F{{ s.first }}–{{ s.end_exclusive - 1 }}</span>
            </button>

            <div class="section-title" style="margin-top:8px">Validation warnings</div>
            <div v-if="!snap?.warnings.length" class="empty-hint">No validation warnings.</div>
            <div v-for="(w, i) in snap?.warnings ?? []" :key="i" class="warn-card">{{ w }}</div>

            <div class="section-title" style="margin-top:8px">Backend</div>
            <div class="shot-meta">{{ snap?.backend }}</div>
          </div>
        </div>
      </aside>
    </main>

    <!-- Bottom timeline -->
    <Timeline
      v-if="snap"
      :total-frames="snap.total_frames"
      :fps="snap.fps"
      :frame="snap.frame"
      :shots="snap.shots"
      :beat-grid="snap.beat_grid"
      :waveform-peaks="snap.waveform_peaks"
      :qa-markers="snap.qa_markers"
      @scrub="onScrub"
      @scrub-start="onScrubStart"
    />
    <div v-else class="timeline-dock" />
  </div>
</template>
