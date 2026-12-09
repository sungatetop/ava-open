//! 音频工具：WAV（PCM16）编解码、线性插值重采样、多声道混音与归一。
//!
//! 采集层约定（design §3.1）：前端经 `getUserMedia + AudioWorklet` 采集，重采样到
//! 16kHz 单声道 PCM16 后编码 WAV 上传；本模块负责服务端侧的解码与归一，
//! 归一化算法与 ocw-stt（openworker/stt）保持一致。

use crate::stt::SttError;

fn le_u16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn le_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// 本地与云端 ASR 的统一采样率。
pub const SAMPLE_RATE: u32 = 16_000;

/// 解码后的 WAV 内容：采样率与单声道混音前的交错样本（f32，-1.0..=1.0）。
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedWav {
    pub sample_rate: u32,
    pub channels: u16,
    /// 交错样本（frame0_ch0, frame0_ch1, ...），已归一为 f32。
    pub samples: Vec<f32>,
}

/// 解析 RIFF/WAVE 容器，支持 PCM16（格式码 1）与 IEEE float32（格式码 3）。
///
/// 仅取第一个 `fmt ` 与 `data` 块；`data` 按头部长度截断（容忍尾部 RIFF 填充差异）。
pub fn decode_wav(bytes: &[u8]) -> Result<DecodedWav, SttError> {
    let invalid = |msg: &str| SttError::InvalidAudio(msg.to_owned());
    // RIFF 头：4s "RIFF" + u32 size + 4s "WAVE"。
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(invalid("not a RIFF/WAVE container"));
    }

    let mut fmt: Option<(u16, u16, u32)> = None; // (format_tag, channels, sample_rate)
    let mut data: Option<&[u8]> = None;
    let mut offset = 12usize;
    while offset + 8 <= bytes.len() {
        let chunk_id = &bytes[offset..offset + 4];
        let chunk_len = u32::from_le_bytes(
            bytes[offset + 4..offset + 8]
                .try_into()
                .map_err(|_| invalid("truncated chunk header"))?,
        ) as usize;
        let body_start = offset + 8;
        // data 声明的长度超出实际剩余（裁剪过的流），按剩余量取用。
        let body_end = body_start.saturating_add(chunk_len).min(bytes.len());
        match chunk_id {
            b"fmt " => {
                if body_end - body_start < 16 {
                    return Err(invalid("fmt chunk too small"));
                }
                let fmt_body = &bytes[body_start..body_end];
                let format_tag = le_u16(&fmt_body[0..2]);
                let channels = le_u16(&fmt_body[2..4]);
                let sample_rate = le_u32(&fmt_body[4..8]);
                fmt = Some((format_tag, channels, sample_rate));
            }
            b"data" => data = Some(&bytes[body_start..body_end]),
            _ => {}
        }
        // 块按 2 字节对齐推进。
        offset = body_start
            .checked_add(chunk_len)
            .and_then(|next| next.checked_add(chunk_len & 1))
            .ok_or_else(|| invalid("chunk length overflow"))?;
    }

    let (format_tag, channels, sample_rate) =
        fmt.ok_or_else(|| invalid("missing fmt chunk"))?;
    let data = data.ok_or_else(|| invalid("missing data chunk"))?;
    if channels == 0 {
        return Err(invalid("zero channels"));
    }
    if sample_rate == 0 {
        return Err(invalid("zero sample rate"));
    }

    let samples = match format_tag {
        1 => {
            let (pairs, remainder) = data.as_chunks::<2>();
            if !remainder.is_empty() {
                return Err(invalid("pcm16 data length not frame aligned"));
            }
            pairs
                .iter()
                .map(|pair| i16::from_le_bytes(*pair) as f32 / i16::MAX as f32)
                .collect()
        }
        3 => {
            let (quads, remainder) = data.as_chunks::<4>();
            if !remainder.is_empty() {
                return Err(invalid("f32 data length not frame aligned"));
            }
            quads.iter().map(|quad| f32::from_le_bytes(*quad)).collect()
        }
        other => {
            return Err(invalid(&format!("unsupported wav format tag {other}")));
        }
    };
    Ok(DecodedWav {
        sample_rate,
        channels,
        samples,
    })
}

/// 编码 PCM16 单声道 WAV（RIFF/WAVE，44 字节头）。
pub fn encode_wav_pcm16(samples: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_len = samples.len() * 2;
    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes()); // fmt 块长度（PCM）
    out.extend_from_slice(&1_u16.to_le_bytes()); // format tag: PCM
    out.extend_from_slice(&1_u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate = rate * block_align
    out.extend_from_slice(&2_u16.to_le_bytes()); // block align = channels * 2
    out.extend_from_slice(&16_u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

/// 线性插值重采样为 [`SAMPLE_RATE`]（移植 ocw-stt `resample_mono`）。
pub fn resample_mono(input: &[f32], source_rate: u32) -> Vec<f32> {
    if source_rate == SAMPLE_RATE {
        return input.to_vec();
    }
    let output_len = (input.len() as u64 * SAMPLE_RATE as u64 / source_rate as u64) as usize;
    let ratio = source_rate as f64 / SAMPLE_RATE as f64;
    (0..output_len)
        .map(|i| {
            let position = i as f64 * ratio;
            let left = position.floor() as usize;
            let right = (left + 1).min(input.len().saturating_sub(1));
            let fraction = (position - left as f64) as f32;
            input[left] * (1.0 - fraction) + input[right] * fraction
        })
        .collect()
}

/// 多声道交错样本混音为单声道（帧内平均）。
pub fn mixdown_mono(interleaved: &[f32], channels: u16) -> Vec<f32> {
    let channels = channels.max(1) as usize;
    if channels == 1 {
        return interleaved.to_vec();
    }
    interleaved
        .chunks(channels)
        .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32)
        .collect()
}

/// 归一入口：任意受支持 WAV → 16kHz 单声道 PCM16 WAV 字节。
///
/// 这是 [`crate::stt::TranscribeAudio`] 的标准形态；本地适配器再由其转 f32，
/// 云端适配器直接 base64 该 WAV。
pub fn normalize_wav(wav_bytes: &[u8]) -> Result<Vec<u8>, SttError> {
    let decoded = decode_wav(wav_bytes)?;
    let mono = mixdown_mono(&decoded.samples, decoded.channels);
    let resampled = resample_mono(&mono, decoded.sample_rate);
    let pcm16: Vec<i16> = resampled.iter().map(|s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).collect();
    Ok(encode_wav_pcm16(&pcm16, SAMPLE_RATE))
}

/// 归一后音频的时长（秒）。
pub fn duration_seconds(pcm16_len: usize) -> f64 {
    pcm16_len as f64 / SAMPLE_RATE as f64
}

#[cfg(test)]
#[path = "audio_tests.rs"]
mod tests;
