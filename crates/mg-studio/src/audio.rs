//! Studio audio waveform preview, integrated LUFS calculation, WAV encoding,
//! QA markers, and optional `cpal` native playback (`--features native-audio`).

use mg_render::assets::AssetRegistry;
use mg_render::audio_mix::encode_wav_pcm16;
use mg_render::lua_rt::SceneRuntime;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct QaMarker {
    pub frame: usize,
    pub kind: String,
    pub label: String,
}

pub(crate) fn compute_studio_audio_preview(
    rt: &SceneRuntime,
    registry: &AssetRegistry,
    width: u32,
    build_wav: bool,
) -> (Vec<f32>, Option<f64>, Option<Vec<u8>>, Vec<QaMarker>) {
    let mut markers = Vec::new();
    if let Some(bg) = rt.info.beat_grid {
        let frames_per_beat = (60.0 / bg.bpm) * rt.info.fps.max(1) as f64;
        for s in &rt.info.shots {
            if !s.cut_in {
                continue;
            }
            let b = bg.beat_at_frame(s.first, rt.info.fps);
            let dist_frames = (b - b.round()).abs() * frames_per_beat;
            if dist_frames > 1.0 {
                markers.push(QaMarker {
                    frame: s.first,
                    kind: "cut_off_beat".to_string(),
                    label: format!("S{:02} cut {:.1}f off beat", s.shot, dist_frames),
                });
            }
        }
    }

    if rt.audio_clips.is_empty() || width == 0 {
        return (Vec::new(), None, None, markers);
    }
    let fps = rt.info.fps.max(1) as f64;
    let dur_sec = rt.info.total_frames as f64 / fps;
    if dur_sec > 120.0 {
        return (Vec::new(), None, None, markers);
    }
    let total_samples = (dur_sec * mg_render::audio_mix::MIX_SAMPLE_RATE as f64).round() as usize;
    if total_samples == 0 {
        return (Vec::new(), None, None, markers);
    }
    let ff = mg_render::video::find_ffmpeg_ffprobe().map(|(f, _)| f).ok();
    let Ok((samples, audit)) = mg_render::audio_mix::mix_audio_clips_with_master(
        &rt.audio_clips,
        registry,
        total_samples,
        ff.as_deref(),
        rt.audio_master.as_ref(),
    ) else {
        return (Vec::new(), None, None, markers);
    };
    let cols = width as usize;
    let mut peaks = Vec::with_capacity(cols);
    for x in 0..cols {
        let s0 = x * samples.len() / cols;
        let s1 = ((x + 1) * samples.len() / cols)
            .max(s0 + 1)
            .min(samples.len());
        let mut pk = 0.0f32;
        for &[l, r] in &samples[s0..s1] {
            let a = l.abs().max(r.abs());
            if a > pk {
                pk = a;
            }
        }
        peaks.push(pk.clamp(0.0, 1.0));
    }
    // Flag sharp inter-sample pops (> 0.65 jump) directly on the timeline.
    let mut last_pop_frame: Option<usize> = None;
    for i in 1..samples.len() {
        let jump = (samples[i][0] - samples[i - 1][0])
            .abs()
            .max((samples[i][1] - samples[i - 1][1]).abs());
        if jump > 0.65 {
            let f =
                ((i as f64 / mg_render::audio_mix::MIX_SAMPLE_RATE as f64) * fps).floor() as usize;
            if last_pop_frame != Some(f) && markers.len() < 64 {
                markers.push(QaMarker {
                    frame: f.min(rt.info.total_frames.saturating_sub(1)),
                    kind: "audio_pop".to_string(),
                    label: format!("Audio pop (Δ={jump:.2})"),
                });
                last_pop_frame = Some(f);
            }
        }
    }
    let lufs = audit.map(|a| a.integrated_lufs).filter(|v| *v > -119.0);
    let wav = build_wav.then(|| encode_wav_pcm16(&samples, mg_render::audio_mix::MIX_SAMPLE_RATE));
    (peaks, lufs, wav, markers)
}

/// Optional native live-audio output player (enabled with `--features native-audio`).
#[cfg(feature = "native-audio")]
#[allow(
    dead_code,
    reason = "optional native-audio helper exposed for native window"
)]
pub struct NativeAudioPlayer {
    _stream: cpal::Stream,
}

#[cfg(feature = "native-audio")]
#[allow(
    dead_code,
    reason = "optional native-audio helper exposed for native window"
)]
impl NativeAudioPlayer {
    pub fn start_loop_pcm16_wav(wav_bytes: &[u8]) -> Option<Self> {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        if wav_bytes.len() <= 44 {
            return None;
        }
        let pcm = Arc::new(
            wav_bytes[44..]
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32767.0)
                .collect::<Vec<f32>>(),
        );
        if pcm.is_empty() {
            return None;
        }
        let host = cpal::default_host();
        let device = host.default_output_device()?;
        let config = device.default_output_config().ok()?;
        let cursor = Arc::new(AtomicUsize::new(0));
        let pcm_c = Arc::clone(&pcm);
        let stream = match config.sample_format() {
            cpal::SampleFormat::F32 => device
                .build_output_stream(
                    &config.into(),
                    move |data: &mut [f32], _| {
                        for s in data.iter_mut() {
                            let idx = cursor.fetch_add(1, Ordering::Relaxed) % pcm_c.len();
                            *s = pcm_c[idx];
                        }
                    },
                    |e| eprintln!("[mg-studio cpal] {e}"),
                    None,
                )
                .ok()?,
            _ => return None,
        };
        stream.play().ok()?;
        Some(Self { _stream: stream })
    }
}
