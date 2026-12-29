//! FFmpeg discovery, hardware encoder probing, streaming MP4 writer, and `ffprobe` verification.

mod discover;
mod probe;
mod reader;
mod writer;

pub use discover::{
    FfmpegStatus, HwAccel, VideoCodec, find_ffmpeg_ffprobe, probe_ffmpeg, resolve_video_encoder,
};
pub(crate) use probe::verify_mp4_ext;
pub use probe::{InputVideoMeta, VideoProbeMeta, probe_audio_media, probe_input_video};
pub use reader::{MaskVideoConfig, VideoReader, VideoReaderConfig, decode_single_frame};
pub(crate) use writer::spawn_stderr_reader;
pub use writer::{AudioPassthrough, VideoConfig, VideoPixelFormat, VideoWriter};

#[cfg(test)]
mod tests {
    use super::discover::{has_encoder_token, libx264_threads_for_concurrent, parse_hw_encoders};

    #[test]
    fn parses_hw_encoders_cleanly() {
        let sample = "\
Encoders:
 V....D libx264              libx264 H.264
 V....D h264_nvenc           NVIDIA NVENC H.264 encoder
 V....D h264_vaapi           H.264/AVC (VAAPI)
 V....D av1_nvenc            NVIDIA NVENC av1 encoder
 V....D h264_videotoolbox    VideoToolbox H.264 Encoder
";
        let hw = parse_hw_encoders(sample);
        assert_eq!(hw, vec!["h264_nvenc", "h264_vaapi", "h264_videotoolbox"]);
        assert!(has_encoder_token(sample, "libx264"));
        assert!(!has_encoder_token(sample, "h264_qsv"));
    }

    #[test]
    fn libx264_threads_capped_for_concurrent_writers() {
        assert_eq!(libx264_threads_for_concurrent(0), None);
        assert_eq!(libx264_threads_for_concurrent(1), None);
        let t = libx264_threads_for_concurrent(5).expect("expected thread cap");
        assert!((2..=4).contains(&t), "unexpected cap: {t}");
    }
}
