//! Studio audio waveform preview, integrated LUFS calculation, and WAV encoding.

use mg_render::assets::AssetRegistry;
use mg_render::audio_mix::encode_wav_pcm16;
use mg_render::lua_rt::SceneRuntime;

pub(crate) fn compute_studio_audio_preview(
    rt: &SceneRuntime,
    registry: &AssetRegistry,
    width: u32,
    build_wav: bool,
) -> (Vec<f32>, Option<f64>, Option<Vec<u8>>) {
    if rt.audio_clips.is_empty() || width == 0 {
        return (Vec::new(), None, None);
    }
    let fps = rt.info.fps.max(1) as f64;
    let dur_sec = rt.info.total_frames as f64 / fps;
    if dur_sec > 120.0 {
        return (Vec::new(), None, None);
    }
    let total_samples = (dur_sec * mg_render::audio_mix::MIX_SAMPLE_RATE as f64).round() as usize;
    if total_samples == 0 {
        return (Vec::new(), None, None);
    }
    let ff = mg_render::video::find_ffmpeg_ffprobe().map(|(f, _)| f).ok();
    let Ok((samples, audit)) = mg_render::audio_mix::mix_audio_clips_with_master(
        &rt.audio_clips,
        registry,
        total_samples,
        ff.as_deref(),
        rt.audio_master.as_ref(),
    ) else {
        return (Vec::new(), None, None);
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
    let lufs = audit.map(|a| a.integrated_lufs).filter(|v| *v > -119.0);
    let wav = build_wav.then(|| encode_wav_pcm16(&samples, mg_render::audio_mix::MIX_SAMPLE_RATE));
    (peaks, lufs, wav)
}
