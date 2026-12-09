//! `wav` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use crate::tts::wav::{encode_pcm16, parse_header};

#[test]
fn encode_then_parse_roundtrip() {
    let pcm: Vec<i16> = [100, -200, 300, -400].into_iter().collect();
    let bytes = encode_pcm16(&pcm, 24000, 1);

    assert_eq!(bytes.len(), 44 + pcm.len() * 2);
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
    let meta = parse_header(&bytes).expect("parse roundtrip wav");
    assert_eq!(
        meta,
        crate::tts::wav::WavMeta { channels: 1, sample_rate: 24000, bits_per_sample: 16 }
    );
}

#[test]
fn parse_rejects_non_wav() {
    let err = parse_header(b"not a wav file at all........").expect_err("non-wav must fail");
    assert!(matches!(err, crate::tts::TtsError::InvalidAudio(_)));
}

#[test]
fn parse_rejects_truncated_header() {
    let err = parse_header(&encode_pcm16(&[], 24000, 1)[..20]).expect_err("short bytes must fail");
    assert!(matches!(err, crate::tts::TtsError::InvalidAudio(_)));
}

#[test]
fn encode_empty_pcm_is_valid_wav() {
    let meta = parse_header(&encode_pcm16(&[], 16000, 2)).expect("empty pcm wav");
    assert_eq!(
        meta,
        crate::tts::wav::WavMeta { channels: 2, sample_rate: 16000, bits_per_sample: 16 }
    );
}
