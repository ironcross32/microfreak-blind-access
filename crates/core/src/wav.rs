//! WAV files: reading any common PCM or float WAV and converting it to the
//! synth's format (16-bit mono at [`samples::RATE`]), and writing that format.

use crate::samples::{self, FileError, Sample};

/// Reads a WAV file and converts it for the synth: channels mixed to mono,
/// resampled, rounded to 16 bits.
pub fn import(bytes: &[u8], name: &str) -> Result<Sample, FileError> {
    let (rate, mono) = decode(bytes).map_err(FileError::Wav)?;
    if mono.is_empty() {
        return Err(FileError::Empty);
    }
    let seconds = mono.len() as f64 / rate as f64;
    let max = samples::MAX_DATA as f64 / 2.0 / samples::RATE as f64;
    if seconds > max {
        return Err(FileError::TooLong { seconds });
    }
    let out = resample(&mono, rate, samples::RATE);
    let mut data = Vec::with_capacity(out.len() * 2);
    for v in out {
        let s = (v * 32768.0).round().clamp(-32768.0, 32767.0) as i16;
        data.extend_from_slice(&s.to_le_bytes());
    }
    data.truncate(samples::MAX_DATA & !1);
    Sample { name: samples::clean_name(name), data }.check()
}

/// A 16-bit mono WAV at the synth's rate.
pub fn export(s: &Sample) -> Vec<u8> {
    let len = s.data.len() as u32 & !1;
    let mut w = Vec::with_capacity(44 + len as usize);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + len).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&samples::RATE.to_le_bytes());
    w.extend_from_slice(&(samples::RATE * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&len.to_le_bytes());
    w.extend_from_slice(&s.data[..len as usize]);
    w
}

/// The sample rate and the mono signal in -1..1.
pub fn decode(b: &[u8]) -> Result<(u32, Vec<f32>), String> {
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let mut fmt: Option<&[u8]> = None;
    let mut data: Option<&[u8]> = None;
    let mut at = 12;
    while at + 8 <= b.len() {
        let id = &b[at..at + 4];
        let size = u32::from_le_bytes([b[at + 4], b[at + 5], b[at + 6], b[at + 7]]) as usize;
        let start = at + 8;
        let end = start.saturating_add(size).min(b.len());
        match id {
            b"fmt " => fmt = Some(&b[start..end]),
            b"data" => data = Some(&b[start..end]),
            _ => {}
        }
        at = start.saturating_add(size).saturating_add(size & 1);
    }
    let fmt = fmt.filter(|f| f.len() >= 16).ok_or("the WAV file has no format section")?;
    let data = data.ok_or("the WAV file has no audio")?;
    let u16_at = |i: usize| u16::from_le_bytes([fmt[i], fmt[i + 1]]);
    let mut format = u16_at(0);
    let channels = u16_at(2) as usize;
    let rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
    let bits = u16_at(14) as usize;
    if format == 0xfffe && fmt.len() >= 26 {
        format = u16_at(24);
    }
    if channels == 0 || rate == 0 || !(1_000..=768_000).contains(&rate) {
        return Err("the WAV file's format is damaged".into());
    }
    let width = bits.div_ceil(8);
    let read: fn(&[u8]) -> f32 = match (format, width) {
        (1, 1) => |s| (s[0] as f32 - 128.0) / 128.0,
        (1, 2) => |s| i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0,
        (1, 3) => |s| (i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8) as f32 / 8_388_608.0,
        (1, 4) => |s| i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0,
        (3, 4) => |s| f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
        (3, 8) => |s| f64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]) as f32,
        _ => return Err(format!("this WAV format is not supported (format {format}, {bits} bits)")),
    };
    let frame = width * channels;
    let mono = data
        .chunks_exact(frame)
        .map(|f| f.chunks_exact(width).map(read).sum::<f32>() / channels as f32)
        .collect();
    Ok((rate, mono))
}

/// Band-limited resampling with a Blackman-windowed sinc kernel.
pub fn resample(x: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || x.is_empty() {
        return x.to_vec();
    }
    let ratio = to as f64 / from as f64;
    let cutoff = ratio.min(1.0) * 0.95;
    let half = (16.0 / cutoff).ceil() as i64;
    let out_len = ((x.len() as f64) * ratio).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    for n in 0..out_len {
        let t = n as f64 / ratio;
        let centre = t.floor() as i64;
        let mut acc = 0.0f64;
        for k in centre - half + 1..=centre + half {
            if k < 0 || k as usize >= x.len() {
                continue;
            }
            let d = t - k as f64;
            let w = d / half as f64;
            if w.abs() >= 1.0 {
                continue;
            }
            let window = 0.42 + 0.5 * (std::f64::consts::PI * w).cos() + 0.08 * (2.0 * std::f64::consts::PI * w).cos();
            let arg = std::f64::consts::PI * cutoff * d;
            let sinc = if arg.abs() < 1e-9 { 1.0 } else { arg.sin() / arg };
            acc += x[k as usize] as f64 * cutoff * sinc * window;
        }
        out.push(acc as f32);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(format: u16, channels: u16, rate: u32, bits: u16, data: &[u8]) -> Vec<u8> {
        let mut w = b"RIFF\0\0\0\0WAVE".to_vec();
        w.extend_from_slice(b"LIST\x04\0\0\0abcd");
        w.extend_from_slice(b"fmt \x10\0\0\0");
        w.extend_from_slice(&format.to_le_bytes());
        w.extend_from_slice(&channels.to_le_bytes());
        w.extend_from_slice(&rate.to_le_bytes());
        w.extend_from_slice(&(rate * channels as u32 * bits as u32 / 8).to_le_bytes());
        w.extend_from_slice(&(channels * bits / 8).to_le_bytes());
        w.extend_from_slice(&bits.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&(data.len() as u32).to_le_bytes());
        w.extend_from_slice(data);
        w
    }

    #[test]
    fn same_rate_16_bit_is_unchanged() {
        let pcm: Vec<u8> = [0i16, 1000, -1000, 32767, -32768].iter().flat_map(|s| s.to_le_bytes()).collect();
        let s = import(&wav(1, 1, 32_000, 16, &pcm), "Test tone file").unwrap();
        assert_eq!(s.data, pcm);
        assert_eq!(s.name, "Test tone fi");
        let again = import(&export(&s), "x").unwrap();
        assert_eq!(again.data, pcm);
    }

    #[test]
    fn stereo_24_bit_and_float_mix_to_mono() {
        // Left full positive half, right zero: the mix is a quarter scale.
        let frame = [0x00, 0x00, 0x40, 0x00, 0x00, 0x00];
        let s = import(&wav(1, 2, 32_000, 24, &frame), "a").unwrap();
        assert_eq!(i16::from_le_bytes([s.data[0], s.data[1]]), 8192);
        let f: Vec<u8> = [0.5f32, -0.5].iter().flat_map(|v| v.to_le_bytes()).collect();
        let s = import(&wav(3, 1, 32_000, 32, &f), "b").unwrap();
        assert_eq!(i16::from_le_bytes([s.data[2], s.data[3]]), -16384);
    }

    #[test]
    fn resampling_keeps_length_and_pitch() {
        let from = 44_100;
        let tone: Vec<f32> =
            (0..from).map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / from as f32).sin() * 0.5).collect();
        let out = resample(&tone, from, 32_000);
        assert_eq!(out.len(), 32_000);
        // Compare with an ideal 440 Hz tone at 32 kHz away from the edges.
        let err = (1000..31_000)
            .map(|i| (out[i] - (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 32_000.0).sin() * 0.5).abs())
            .fold(0.0f32, f32::max);
        assert!(err < 0.01, "error {err}");
    }

    #[test]
    fn errors() {
        assert!(matches!(import(b"RIFF....AVI ", "x"), Err(FileError::Wav(_))));
        assert!(matches!(import(&wav(2, 1, 32_000, 4, &[0; 8]), "x"), Err(FileError::Wav(_))));
        let long = vec![0u8; 32_000 * 2 * 25];
        assert!(matches!(import(&wav(1, 1, 32_000, 16, &long), "x"), Err(FileError::TooLong { .. })));
        assert_eq!(import(&wav(1, 1, 32_000, 16, &[]), "x"), Err(FileError::Empty));
    }
}
