//! FFmpeg discovery, hardware encoder probing, streaming MP4 writer, and `ffprobe` verification.

mod discover;
mod probe;
mod reader;
mod writer;

pub use discover::{
    FfmpegStatus, HwAccel, VideoCodec, find_ffmpeg_ffprobe, probe_ffmpeg, resolve_video_encoder,
    resolve_video_encoder_for_codec,
};
pub(crate) use probe::verify_mp4_ext;
pub use probe::{InputVideoMeta, VideoProbeMeta, probe_audio_media, probe_input_video};
pub use reader::{MaskVideoConfig, VideoReader, VideoReaderConfig, decode_single_frame};
pub(crate) use writer::spawn_stderr_reader;
pub use writer::{AudioPassthrough, VideoConfig, VideoPixelFormat, VideoWriter};

#[cfg(test)]
mod tests {
    use super::discover::{
        SelectedEncoder, VideoCodec, has_encoder_token, libx264_threads_for_concurrent,
        parse_hw_encoders,
    };

    #[test]
    fn parses_hw_encoders_cleanly() {
        let sample = "\
Encoders:
 V....D libx264              libx264 H.264
 V....D libx265              libx265 H.265 / HEVC
 V....D h264_nvenc           NVIDIA NVENC H.264 encoder
 V....D hevc_nvenc           NVIDIA NVENC hevc encoder
 V....D h264_vaapi           H.264/AVC (VAAPI)
 V....D hevc_vaapi           H.265/HEVC (VAAPI)
 V....D av1_nvenc            NVIDIA NVENC av1 encoder
 V....D h264_videotoolbox    VideoToolbox H.264 Encoder
";
        let hw = parse_hw_encoders(sample);
        assert_eq!(
            hw,
            vec![
                "h264_nvenc",
                "hevc_nvenc",
                "h264_vaapi",
                "hevc_vaapi",
                "h264_videotoolbox",
            ]
        );
        assert!(has_encoder_token(sample, "libx264"));
        assert!(has_encoder_token(sample, "libx265"));
        assert!(!has_encoder_token(sample, "h264_qsv"));
        assert_eq!(
            SelectedEncoder::Libx264.ffmpeg_encoder_name(VideoCodec::Hevc),
            "libx265"
        );
        assert_eq!(
            SelectedEncoder::Vaapi.ffmpeg_encoder_name(VideoCodec::Hevc),
            "hevc_vaapi"
        );
        assert_eq!(
            SelectedEncoder::Nvenc.ffmpeg_encoder_name(VideoCodec::H264),
            "h264_nvenc"
        );
    }

    #[test]
    fn libx264_threads_capped_for_concurrent_writers() {
        assert_eq!(libx264_threads_for_concurrent(0), None);
        assert_eq!(libx264_threads_for_concurrent(1), None);
        let t = libx264_threads_for_concurrent(5).expect("expected thread cap");
        assert!((2..=4).contains(&t), "unexpected cap: {t}");
    }

    #[test]
    fn alpha_codec_metadata_and_ffmpeg_args_work() {
        assert!(VideoCodec::Vp9Alpha.is_alpha());
        assert!(VideoCodec::Prores4444.requires_rgba());
        assert!(VideoCodec::Gif.requires_rgba());
        assert!(VideoCodec::PngSeq.is_png_seq());
        assert!(!VideoCodec::H264.requires_rgba());
        assert!(!VideoCodec::Hevc.is_alpha());
        assert_eq!(VideoCodec::Vp9Alpha.default_extension(), "webm");
        assert_eq!(VideoCodec::Prores4444.default_extension(), "mov");
        assert_eq!(VideoCodec::Gif.default_extension(), "gif");
        assert_eq!(VideoCodec::Vp9Alpha.ffprobe_codec_name(), "vp9");
        assert_eq!(VideoCodec::Prores4444.ffprobe_codec_name(), "prores");

        let mut cmd = std::process::Command::new("ffmpeg");
        super::discover::configure_encoder_args_full(
            &mut cmd,
            SelectedEncoder::Libx264,
            VideoCodec::Vp9Alpha,
            None,
            false,
            None,
            true,
            false,
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"libvpx-vp9".to_string()));
        assert!(args.contains(&"yuva420p".to_string()));

        let mut mov = std::process::Command::new("ffmpeg");
        super::discover::configure_encoder_args_full(
            &mut mov,
            SelectedEncoder::Libx264,
            VideoCodec::Prores4444,
            None,
            false,
            None,
            true,
            false,
        );
        let mov_args: Vec<String> = mov
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(mov_args.contains(&"prores_ks".to_string()));
        assert!(mov_args.contains(&"yuva444p10le".to_string()));
    }
}
