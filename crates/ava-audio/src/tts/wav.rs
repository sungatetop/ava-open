//! WAV 封装小工具：i16 PCM → WAV 编码（写入侧）与 WAV 头校验 / 元数据提取。

use crate::tts::TtsError;

/// WAV 元数据（fmt 块关键字段）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavMeta {
    /// 声道数。
    pub channels: u16,
    /// 采样率（Hz）。
    pub sample_rate: u32,
    /// 位深。
    pub bits_per_sample: u16,
}

/// 解析 WAV 头：校验 RIFF/WAVE 标识，遍历 chunk 提取 fmt 块元数据。
///
/// 仅支持 PCM（audio_format = 1）；不校验 data 块长度与实际字节的一致性。
pub fn parse_header(bytes: &[u8]) -> Result<WavMeta, TtsError> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(TtsError::InvalidAudio("missing RIFF/WAVE header".into()));
    }
    let mut pos = 12;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(
            bytes[pos + 4..pos + 8].try_into().map_err(|_| TtsError::InvalidAudio("bad chunk size".into()))?,
        ) as usize;
        if id == b"fmt " {
            let fmt = bytes
                .get(pos + 8..pos + 8 + 16)
                .ok_or_else(|| TtsError::InvalidAudio("truncated fmt chunk".into()))?;
            let u16_at = |off: usize| -> u16 {
                u16::from_le_bytes([fmt[off], fmt[off + 1]])
            };
            let audio_format = u16_at(0);
            if audio_format != 1 {
                return Err(TtsError::InvalidAudio(format!("unsupported wav format {audio_format}")));
            }
            let channels = u16_at(2);
            let sample_rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
            return Ok(WavMeta { channels, sample_rate, bits_per_sample: u16_at(14) });
        }
        pos += 8 + size + (size & 1);
    }
    Err(TtsError::InvalidAudio("fmt chunk not found".into()))
}

/// i16 PCM → WAV 字节（44 字节标准 PCM 头 + 小端样本数据）。
pub fn encode_pcm16(pcm: &[i16], sample_rate: u32, channels: u16) -> Vec<u8> {
    let data_len = pcm.len() * 2;
    let byte_rate = sample_rate * u32::from(channels) * 2;
    let block_align = channels * 2;
    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice((36 + data_len as u32).to_le_bytes().as_slice());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(16u32.to_le_bytes().as_slice());
    out.extend_from_slice(1u16.to_le_bytes().as_slice());
    out.extend_from_slice(channels.to_le_bytes().as_slice());
    out.extend_from_slice(sample_rate.to_le_bytes().as_slice());
    out.extend_from_slice(byte_rate.to_le_bytes().as_slice());
    out.extend_from_slice(block_align.to_le_bytes().as_slice());
    out.extend_from_slice(16u16.to_le_bytes().as_slice());
    out.extend_from_slice(b"data");
    out.extend_from_slice((data_len as u32).to_le_bytes().as_slice());
    out.extend(pcm.iter().flat_map(|s| s.to_le_bytes()));
    out
}

#[cfg(test)]
#[path = "wav_tests.rs"]
mod tests;
