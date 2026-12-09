//! `audio` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::{
    decode_wav, duration_seconds, encode_wav_pcm16, mixdown_mono, normalize_wav, resample_mono,
    SAMPLE_RATE,
};

fn sine_pcm16(freq_hz: f32, seconds: f32, sample_rate: u32) -> Vec<i16> {
    let len = (seconds * sample_rate as f32) as usize;
    (0..len)
        .map(|i| {
            let value = (i as f32 / sample_rate as f32 * freq_hz * std::f32::consts::TAU).sin()
                * i16::MAX as f32
                * 0.5;
            value as i16
        })
        .collect()
}

#[test]
fn wav_roundtrip_preserves_samples() {
    let samples = sine_pcm16(440.0, 0.01, SAMPLE_RATE);
    let wav = encode_wav_pcm16(&samples, SAMPLE_RATE);
    let decoded = decode_wav(&wav).expect("decode own encoder output");
    assert_eq!(decoded.sample_rate, SAMPLE_RATE);
    assert_eq!(decoded.channels, 1);
    let back: Vec<i16> = decoded
        .samples
        .iter()
        .map(|s| (s * i16::MAX as f32) as i16)
        .collect();
    assert_eq!(back, samples);
}

#[test]
fn resampling_preserves_a_16khz_stream() {
    let input = vec![0.0, 0.5, -0.5];
    assert_eq!(resample_mono(&input, 16_000), input);
}

#[test]
fn resampling_converts_duration() {
    let input = vec![0.0; 48_000];
    assert_eq!(resample_mono(&input, 48_000).len(), 16_000);
}

#[test]
fn mixdown_averages_stereo_frames() {
    let stereo = vec![0.0, 1.0, -1.0, 1.0];
    assert_eq!(mixdown_mono(&stereo, 2), vec![0.5, 0.0]);
}

/// 手工组装 2 声道 PCM16 WAV（主编码器仅面向单声道产物）。
fn encode_stereo_wav(interleaved: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_len = interleaved.len() * 2;
    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    out.extend_from_slice(&2_u16.to_le_bytes()); // stereo
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    out.extend_from_slice(&4_u16.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    for sample in interleaved {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

#[test]
fn normalize_converts_48k_stereo_to_16k_mono_pcm16() {
    // 48kHz 立体声：左右声道同相位正弦。
    let left = sine_pcm16(200.0, 0.05, 48_000);
    let mut interleaved = Vec::with_capacity(left.len() * 2);
    for s in &left {
        interleaved.push(*s);
        interleaved.push(*s);
    }
    let wav = encode_stereo_wav(&interleaved, 48_000);
    let normalized = normalize_wav(&wav).expect("normalize");
    let decoded = decode_wav(&normalized).expect("decode normalized");
    assert_eq!(decoded.sample_rate, SAMPLE_RATE);
    assert_eq!(decoded.channels, 1);
    // 0.05s @48k → 2400 帧 → 16k 下 800 帧。
    assert_eq!(decoded.samples.len(), 800);
    assert!((duration_seconds(decoded.samples.len()) - 0.05).abs() < 1e-9);
}

#[test]
fn decode_rejects_non_wav_input() {
    assert!(decode_wav(b"not a wav").is_err());
    assert!(decode_wav(&[]).is_err());
}

#[test]
fn decode_accepts_truncated_declared_data_length() {
    let samples = vec![100_i16, -100, 200, -200];
    let mut wav = encode_wav_pcm16(&samples, SAMPLE_RATE);
    // 声明比实际更大的 data 长度（模拟截断流），应按剩余量容错解码。
    let declared = (wav.len() as u32) * 2;
    wav[40..44].copy_from_slice(&declared.to_le_bytes());
    let decoded = decode_wav(&wav).expect("tolerant decode");
    assert_eq!(decoded.samples.len(), 4);
}
