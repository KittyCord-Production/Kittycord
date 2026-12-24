use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

pub(super) struct Mix(PathBuf);

impl Drop for Mix {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Mix {
    pub(super) fn open(audio: &str) -> Result<(super::os::Player, Option<Self>), String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let Some(spec) = audio.strip_prefix("pcm:") else {
            return super::os::Player::open(&super::fetch(audio)?).map(|player| (player, None));
        };
        let wav = render(&serde_json::from_str(spec).map_err(|err| err.to_string())?)?;
        let folder = crate::home().join("cache/audio");
        std::fs::create_dir_all(&folder).map_err(|err| err.to_string())?;
        let path = folder.join(format!(
            "mix-{}-{}.wav",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut file = std::fs::File::create_new(&path).map_err(|err| err.to_string())?;
        let mix = Self(path);
        file.write_all(&wav).map_err(|err| err.to_string())?;
        drop(file);
        super::os::Player::open(&mix.0).map(|player| (player, Some(mix)))
    }
}

fn render(spec: &Value) -> Result<Vec<u8>, String> {
    const RATE: f64 = 48000.0;
    let clips = spec["clips"]
        .as_array()
        .filter(|clips| (1..=512).contains(&clips.len()))
        .ok_or("expected 1 to 512 clips")?;
    let duration = spec["duration"]
        .as_f64()
        .filter(|d| (0.001..=60.0).contains(d))
        .ok_or("invalid mix duration")?;
    let rate = spec["rate"]
        .as_f64()
        .filter(|r| (0.25..=4.0).contains(r))
        .ok_or("invalid mix rate")?;
    let frames = (duration * RATE) as usize;
    let size = frames as u32 * 2;
    let hz = (RATE * rate).round() as u32;
    let mut wav = Vec::with_capacity(44 + size as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + size).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend_from_slice(&hz.to_le_bytes());
    wav.extend_from_slice(&(hz * 2).to_le_bytes());
    wav.extend_from_slice(b"\x02\0\x10\0data");
    wav.extend_from_slice(&size.to_le_bytes());
    wav.resize(44 + size as usize, 0);

    let mut sources = HashMap::new();
    let mut remaining = 16_000_000usize;
    for clip in clips {
        let audio = clip["audio"].as_str().ok_or("missing clip source")?;
        let offset = clip["offset"]
            .as_f64()
            .filter(|n| *n >= 0.0)
            .ok_or("invalid clip offset")?;
        let pitch = clip["pitch"]
            .as_f64()
            .filter(|p| (0.0625..=16.0).contains(p))
            .ok_or("invalid clip pitch")?;
        let start = (offset * RATE) as usize;
        if start >= frames {
            continue;
        }
        if !sources.contains_key(audio) {
            if sources.len() >= 32 {
                return Err("too many PCM sources".into());
            }
            let mut bytes = Vec::new();
            std::fs::File::open(super::fetch(audio)?)
                .and_then(|file| file.take((1 << 20) + 1).read_to_end(&mut bytes))
                .map_err(|err| err.to_string())?;
            if bytes.len() > 1 << 20 {
                return Err("PCM source exceeds 1 MiB".into());
            }
            sources.insert(audio, decode(&bytes).ok_or("expected a PCM WAV clip")?);
        }
        let (sample_rate, samples) = &sources[audio];
        let step = pitch * sample_rate / RATE;
        let count = (frames - start).min((samples.len() as f64 / step) as usize);
        remaining = remaining.checked_sub(count).ok_or("too many overlapping samples")?;
        for (i, target) in wav[44 + start * 2..]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .take(count)
            .enumerate()
        {
            let sample = samples[(i as f64 * step) as usize];
            *target = sample.to_le_bytes();
        }
    }
    Ok(wav)
}

fn decode(bytes: &[u8]) -> Option<(f64, Vec<i16>)> {
    if bytes.get(..4)? != b"RIFF" || bytes.get(8..12)? != b"WAVE" {
        return None;
    }
    let mut chunks = bytes.get(12..u32::from_le_bytes(bytes[4..8].try_into().ok()?) as usize + 8)?;
    let mut format = None;
    while chunks.len() >= 8 {
        let len = u32::from_le_bytes(chunks[4..8].try_into().ok()?) as usize;
        let chunk = chunks.get(8..8 + len)?;
        match &chunks[..4] {
            b"fmt " if len >= 16 => format = Some(chunk),
            b"data" => {
                let fmt = format?;
                let channels = u16::from_le_bytes([fmt[2], fmt[3]]);
                let rate = u32::from_le_bytes(fmt[4..8].try_into().ok()?);
                let bits = u16::from_le_bytes([fmt[14], fmt[15]]);
                if fmt[..2] != [1, 0]
                    || !matches!(channels, 1 | 2)
                    || !(8000..=192000).contains(&rate)
                    || !matches!(bits, 8 | 16 | 24 | 32)
                {
                    return None;
                }
                let width = usize::from(bits / 8);
                let stride = width * usize::from(channels);
                if len == 0
                    || !len.is_multiple_of(stride)
                    || usize::from(u16::from_le_bytes([fmt[12], fmt[13]])) != stride
                {
                    return None;
                }
                let samples = chunk
                    .chunks_exact(stride)
                    .map(|frame| {
                        if width == 1 {
                            (i16::from(frame[0]) - 128) << 8
                        } else {
                            i16::from_le_bytes([frame[width - 2], frame[width - 1]])
                        }
                    })
                    .collect();
                return Some((f64::from(rate), samples));
            }
            _ => {}
        }
        chunks = chunks.get(8 + len + len % 2..)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CLIP: &[u8] = b"RIFF,\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\x80\xbb\0\0\x01\0\x08\0data\x08\0\0\0\x80\x81\x82\x83\x84\x85\x86\x87";

    #[test]
    fn later_clips_overwrite_their_slot_at_the_requested_pitch() {
        let bytes: String = CLIP.iter().map(|byte| format!("%{byte:02x}")).collect();
        let audio = format!("data:audio/wav,{bytes}");
        let wav = render(&json!({
            "duration": 0.001, "rate": 1.5,
            "clips": [
                {"audio": audio, "offset": 0, "pitch": 1},
                {"audio": audio, "offset": 2.0 / 48000.0, "pitch": 2}
            ]
        }))
        .unwrap();
        let (rate, samples) = decode(&wav).unwrap();
        assert_eq!(rate, 72000.0);
        assert_eq!(samples.len(), 48);
        assert_eq!(samples[..9], [0, 256, 0, 512, 1024, 1536, 1536, 1792, 0]);
    }

    #[test]
    fn truncated_wav_chunks_are_refused() {
        assert!(decode(CLIP).is_some());
        for end in 0..CLIP.len() {
            assert!(decode(&CLIP[..end]).is_none());
        }
        let mut wav = CLIP.to_vec();
        wav[40] = 9;
        assert!(decode(&wav).is_none());
    }

    #[test]
    fn a_zero_pitch_is_refused_before_loading_the_clip() {
        let spec = json!({"duration": 1, "rate": 1, "clips": [{"audio": "", "offset": 0, "pitch": 0}]});
        assert_eq!(render(&spec).unwrap_err(), "invalid clip pitch");
    }
}
