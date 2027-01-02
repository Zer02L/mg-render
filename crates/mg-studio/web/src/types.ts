export interface BeatGrid {
  bpm: number;
  beat_offset_sec: number;
  beats_per_bar: number;
}

export interface TransitionSpec {
  kind: string;
  frames: number;
}

export interface ShotInfo {
  shot: number;
  name: string;
  first: number;
  frames: number;
  end_exclusive: number;
  start_seconds: number;
  duration_seconds: number;
  cut_in: boolean;
  transition?: TransitionSpec;
}

export interface EditableFileEntry {
  path: string;
  is_main: boolean;
  kind: string;
}

export interface ExportStatus {
  kind: string;
  path: string;
  ok: boolean;
  message: string;
}

export type SceneVarValue = boolean | number | string;

export interface VarSchemaEntry {
  type: 'number' | 'string' | 'bool' | 'color';
  default?: SceneVarValue;
  min?: number;
  max?: number;
  choices?: string[];
  description?: string;
}

export interface QaMarker {
  frame: number;
  kind: string;
  label: string;
}

export interface StudioSnapshot {
  revision: number;
  scene: string;
  main_file: string;
  width: number;
  height: number;
  fps: number;
  total_frames: number;
  duration_seconds: number;
  beat_grid: BeatGrid | null;
  shots: ShotInfo[];
  frame: number;
  pass: string;
  passes: string[];
  guides: boolean;
  playing: boolean;
  vars: Record<string, SceneVarValue>;
  vars_schema?: Record<string, VarSchemaEntry>;
  waveform_peaks: number[];
  qa_markers?: QaMarker[];
  audio_lufs: number | null;
  has_audio: boolean;
  audio_rev: number;
  reload_error: string | null;
  error_line: number | null;
  warnings: string[];
  files: EditableFileEntry[];
  last_export: ExportStatus | null;
  backend: string;
}

export type StudioCommand =
  | { type: 'set_frame'; frame: number }
  | { type: 'step'; delta: number }
  | { type: 'jump_shot'; delta: number }
  | { type: 'set_pass'; pass: string }
  | { type: 'set_guides'; guides: boolean }
  | { type: 'set_playing'; playing: boolean }
  | { type: 'set_var'; key: string; value: SceneVarValue }
  | { type: 'remove_var'; key: string }
  | { type: 'reload' }
  | { type: 'export_png' }
  | { type: 'export_mp4' }
  | { type: 'save_file'; path: string; content: string };
