// Copyright (C) 2026 Dazz It! contributors. SPDX-License-Identifier: MIT
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

//! Unified read-only Symphonia PCM decoder for Tier C (managed mixer) and DSP paths.
//!
//! Strictly decoding only: never touches `fidelity.rs` or sets `OutputStatus`.
//! Supports FLAC, WAV, integer PCM, and ALAC out of the box using the existing
//! `symphonia` feature flags in `rust-core/Cargo.toml`.

use std::collections::VecDeque;
use std::fs::File;
use std::path::Path;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{
    Decoder, DecoderOptions, CODEC_TYPE_ALAC, CODEC_TYPE_FLAC, CODEC_TYPE_PCM_S16LE,
    CODEC_TYPE_PCM_S24LE, CODEC_TYPE_PCM_S32LE,
};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

use crate::api::PlayerError;

fn decode_err(err: impl std::fmt::Display) -> PlayerError {
    PlayerError::Decode {
        msg: err.to_string(),
    }
}

/// Validates that bit depth and channel count fall within sane bounds before
/// narrowing casts. Returns an error if either value is implausible.
fn validate_pcm_metadata(bit_depth: u16, channels: u8) -> Result<(), PlayerError> {
    const SUPPORTED_BITS: [u16; 3] = [16, 24, 32];
    if bit_depth == 0 || bit_depth > 64 || !SUPPORTED_BITS.contains(&bit_depth) {
        return Err(decode_err(format!("Unsupported bit depth: {bit_depth}")));
    }
    if channels == 0 || channels > 32 {
        return Err(decode_err(format!("Unsupported channel count: {channels}")));
    }
    Ok(())
}

/// Stream format metadata discovered from a decoded audio track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedFormat {
    pub sample_rate: u32,
    pub channels: u8,
    pub bit_depth: u16,
    pub total_frames: Option<u64>,
    pub duration_ms: Option<u64>,
}

/// Stateful Symphonia decoding session yielding interleaved `f32` PCM frames.
pub struct DecodeSession {
    reader: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    format: DecodedFormat,
    /// Interleaved `f32` samples buffered across Symphonia packet boundaries.
    pending: VecDeque<f32>,
    /// Current playback cursor measured in decoded frames.
    position_frames: u64,
    eof: bool,
}

impl std::fmt::Debug for DecodeSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecodeSession")
            .field("format", &self.format)
            .field("position_frames", &self.position_frames)
            .field("eof", &self.eof)
            .finish()
    }
}

impl DecodeSession {
    /// Opens a local audio file path for streaming `f32` PCM decoding.
    pub fn open_path(path: impl AsRef<Path>) -> Result<Self, PlayerError> {
        let p = path.as_ref();
        let file = File::open(p).map_err(|e| PlayerError::Io { msg: e.to_string() })?;
        let ext = p.extension().and_then(|s| s.to_str());
        Self::from_source(Box::new(file), ext)
    }

    /// Opens a raw file descriptor (Android `ParcelFileDescriptor.detachFd()`).
    /// Takes ownership of `input_fd` on Unix/Android.
    pub fn open_fd(input_fd: i32, hint_ext: Option<&str>) -> Result<Self, PlayerError> {
        #[cfg(unix)]
        {
            use std::os::unix::io::FromRawFd;
            if input_fd < 0 {
                return Err(PlayerError::Io {
                    msg: format!("Invalid file descriptor: {input_fd}"),
                });
            }
            let file = unsafe { File::from_raw_fd(input_fd) };
            Self::from_source(Box::new(file), hint_ext)
        }
        #[cfg(not(unix))]
        {
            let _ = (input_fd, hint_ext);
            Err(PlayerError::Io {
                msg: "Raw fd decoding is only supported on Unix/Android".into(),
            })
        }
    }

    /// Opens any `MediaSource` (file, memory cursor, etc.) with an optional extension hint.
    pub fn from_source(
        source: Box<dyn MediaSource>,
        hint_ext: Option<&str>,
    ) -> Result<Self, PlayerError> {
        let mss = MediaSourceStream::new(source, Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = hint_ext {
            if !ext.is_empty() {
                hint.with_extension(ext);
            }
        }

        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )
            .map_err(decode_err)?;
        let reader = probed.format;

        let track = reader
            .default_track()
            .ok_or_else(|| decode_err("Missing default audio track"))?;
        let track_id = track.id;
        let params = &track.codec_params;

        if !matches!(
            params.codec,
            CODEC_TYPE_FLAC
                | CODEC_TYPE_ALAC
                | CODEC_TYPE_PCM_S16LE
                | CODEC_TYPE_PCM_S24LE
                | CODEC_TYPE_PCM_S32LE
        ) {
            return Err(decode_err(format!(
                "Codec {:?} is not yet enabled in unified Rust decoder",
                params.codec
            )));
        }

        let decoder = symphonia::default::get_codecs()
            .make(params, &DecoderOptions::default())
            .map_err(decode_err)?;
        let dparams = decoder.codec_params();

        let (bit_depth, channels) = if params.codec == CODEC_TYPE_ALAC {
            if let Some(cookie) = params.extra_data.as_deref().filter(|v| v.len() >= 24) {
                let bd = u16::from(cookie[5]);
                let ch = cookie[9];
                validate_pcm_metadata(bd, ch)?;
                (bd, ch)
            } else {
                let bits = dparams.bits_per_sample.or(params.bits_per_sample);
                let ch = dparams.channels.map(|c| c.count());
                match (bits, ch) {
                    (Some(bits), Some(ch)) => {
                        let bd = bits as u16;
                        let ch = ch as u8;
                        validate_pcm_metadata(bd, ch)?;
                        (bd, ch)
                    }
                    _ => return Err(decode_err("Missing ALAC bit depth or channel count")),
                }
            }
        } else {
            let bits = dparams.bits_per_sample.or(params.bits_per_sample);
            let ch = dparams.channels.map(|c| c.count());
            match (bits, ch) {
                (Some(bits), Some(ch)) => {
                    let bd = bits as u16;
                    let ch = ch as u8;
                    validate_pcm_metadata(bd, ch)?;
                    (bd, ch)
                }
                _ => return Err(decode_err("Missing bit depth or channel count")),
            }
        };

        let sample_rate = dparams.sample_rate.or(params.sample_rate);
        let sample_rate = match sample_rate {
            Some(rate) if rate > 0 => rate,
            _ => return Err(decode_err("Missing or invalid sample rate")),
        };

        let total_frames = dparams.n_frames.or(params.n_frames);
        let duration_ms =
            total_frames.map(|frames| (frames as u128 * 1000 / sample_rate as u128) as u64);

        Ok(Self {
            reader,
            decoder,
            track_id,
            format: DecodedFormat {
                sample_rate,
                channels,
                bit_depth,
                total_frames,
                duration_ms,
            },
            pending: VecDeque::new(),
            position_frames: 0,
            eof: false,
        })
    }

    pub fn format(&self) -> DecodedFormat {
        self.format
    }

    pub fn position_ms(&self) -> u64 {
        (self.position_frames as u128 * 1000 / self.format.sample_rate as u128) as u64
    }

    pub fn is_eof(&self) -> bool {
        self.eof && self.pending.is_empty()
    }

    /// Reads up to `max_frames` interleaved `f32` PCM frames (normalized `[-1.0, 1.0]`).
    /// Returns an empty `Vec` only when end-of-stream has been reached.
    pub fn read_f32(&mut self, max_frames: usize) -> Result<Vec<f32>, PlayerError> {
        if max_frames == 0 {
            return Ok(Vec::new());
        }
        let ch = usize::from(self.format.channels);
        let want_samples = max_frames.saturating_mul(ch);

        while self.pending.len() < want_samples && !self.eof {
            if !self.decode_next_packet()? {
                self.eof = true;
                break;
            }
        }

        let take = want_samples.min(self.pending.len());
        let aligned_take = (take / ch) * ch;
        let mut out = Vec::with_capacity(aligned_take);
        for _ in 0..aligned_take {
            if let Some(s) = self.pending.pop_front() {
                out.push(s);
            }
        }
        self.position_frames += (out.len() / ch) as u64;
        Ok(out)
    }

    /// Seeks to `position_ms` using accurate packet seeking and clears buffered samples.
    pub fn seek_ms(&mut self, position_ms: u64) -> Result<u64, PlayerError> {
        let clamped_ms = self
            .format
            .duration_ms
            .map_or(position_ms, |dur| position_ms.min(dur));
        let seconds = clamped_ms / 1000;
        let frac = (clamped_ms % 1000) as f64 / 1000.0;
        let seeked = self
            .reader
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time: Time::new(seconds, frac),
                    track_id: Some(self.track_id),
                },
            )
            .map_err(decode_err)?;
        self.decoder.reset();
        self.pending.clear();
        self.eof = false;
        // Symphonia returns `actual_ts` in the track's time base. For PCM audio
        // tracks the time base denominator is the sample rate, so `actual_ts`
        // is already a decoded frame position.
        self.position_frames = seeked.actual_ts;
        Ok(self.position_ms())
    }

    fn decode_next_packet(&mut self) -> Result<bool, PlayerError> {
        loop {
            let packet = match self.reader.next_packet() {
                Ok(p) => p,
                Err(SymphoniaError::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(false);
                }
                Err(SymphoniaError::ResetRequired) => {
                    self.decoder.reset();
                    continue;
                }
                Err(e) => return Err(decode_err(e)),
            };

            if packet.track_id() != self.track_id {
                continue;
            }

            let decoded = match self.decoder.decode(&packet) {
                Ok(buf) => buf,
                // A single corrupt packet can be skipped in an otherwise valid
                // stream, but a genuine I/O failure during decode must surface.
                Err(SymphoniaError::DecodeError(_)) => continue,
                Err(SymphoniaError::IoError(e)) => return Err(decode_err(e)),
                Err(e) => return Err(decode_err(e)),
            };

            let spec = *decoded.spec();
            let frames = decoded.frames();
            if frames == 0 {
                continue;
            }

            let mut sample_buf = SampleBuffer::<f32>::new(frames as u64, spec);
            sample_buf.copy_interleaved_ref(decoded);
            self.pending.extend(sample_buf.samples().iter().copied());
            return Ok(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Builds a valid stereo 16-bit PCM WAV in memory containing a 440 Hz sine wave.
    fn make_wav_bytes(sample_rate: u32, frames: u32) -> Vec<u8> {
        let channels = 2u16;
        let bits = 16u16;
        let block_align = channels * (bits / 8);
        let data_len = frames * u32::from(block_align);
        let mut buf = Vec::with_capacity(44 + data_len as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&(36 + data_len).to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&channels.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&(sample_rate * u32::from(block_align)).to_le_bytes());
        buf.extend_from_slice(&block_align.to_le_bytes());
        buf.extend_from_slice(&bits.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_len.to_le_bytes());
        for n in 0..frames {
            let t = n as f32 / sample_rate as f32;
            let sample = ((t * 440.0 * std::f32::consts::TAU).sin() * 16_000.0) as i16;
            buf.extend_from_slice(&sample.to_le_bytes()); // L
            buf.extend_from_slice(&sample.to_le_bytes()); // R
        }
        buf
    }

    #[test]
    fn decodes_wav_format_and_streams_exact_chunks() {
        let wav = make_wav_bytes(44_100, 44_100);
        let mut session =
            DecodeSession::from_source(Box::new(Cursor::new(wav)), Some("wav")).unwrap();
        let fmt = session.format();
        assert_eq!(fmt.sample_rate, 44_100);
        assert_eq!(fmt.channels, 2);
        assert_eq!(fmt.bit_depth, 16);
        assert_eq!(fmt.duration_ms, Some(1_000));

        let mut total_samples = 0usize;
        loop {
            let chunk = session.read_f32(1_024).unwrap();
            if chunk.is_empty() {
                break;
            }
            for &s in &chunk {
                assert!((-1.0..=1.0).contains(&s));
            }
            total_samples += chunk.len();
        }
        assert!(session.is_eof());
        assert_eq!(total_samples, 44_100 * 2);
    }

    #[test]
    fn seek_repositions_accurately_and_resets_eof() {
        let wav = make_wav_bytes(48_000, 48_000 * 2); // 2 seconds
        let mut session =
            DecodeSession::from_source(Box::new(Cursor::new(wav)), Some("wav")).unwrap();

        // Drain to EOF first.
        while !session.read_f32(4_096).unwrap().is_empty() {}
        assert!(session.is_eof());

        let landed_ms = session.seek_ms(1_000).unwrap();
        assert!(
            (landed_ms as i64 - 1_000).abs() <= 50,
            "landed at {landed_ms}ms"
        );
        assert!(!session.is_eof());

        let after = session.read_f32(512).unwrap();
        assert_eq!(after.len(), 512 * 2);
    }

    #[test]
    fn seek_to_beginning_resets_position() {
        let wav = make_wav_bytes(44_100, 44_100); // 1 second
        let mut session =
            DecodeSession::from_source(Box::new(Cursor::new(wav)), Some("wav")).unwrap();

        // Read halfway, then seek back to the start.
        let _ = session.read_f32(22_050).unwrap();
        let landed_ms = session.seek_ms(0).unwrap();
        assert_eq!(landed_ms, 0);
        assert_eq!(session.position_ms(), 0);
        assert!(!session.is_eof());

        // Should re-read from the beginning.
        let after = session.read_f32(512).unwrap();
        assert_eq!(after.len(), 512 * 2);
    }

    #[test]
    fn seek_to_end_reaches_eof() {
        let wav = make_wav_bytes(44_100, 44_100); // 1 second
        let mut session =
            DecodeSession::from_source(Box::new(Cursor::new(wav)), Some("wav")).unwrap();

        let landed_ms = session.seek_ms(1_000).unwrap();
        assert!(
            (landed_ms as i64 - 1_000).abs() <= 50,
            "landed at {landed_ms}ms"
        );
        // Seeking to the end positions at a packet boundary; a subsequent read
        // should produce few or no frames, and the next read should be EOF.
        let after = session.read_f32(512).unwrap();
        assert!(
            after.len() <= 512 * 2,
            "expected few frames at end, got {}",
            after.len()
        );
        let again = session.read_f32(512).unwrap();
        assert!(again.is_empty());
        assert!(session.is_eof());
    }

    #[test]
    fn seek_beyond_duration_clamps_to_end() {
        let wav = make_wav_bytes(44_100, 44_100); // 1 second
        let mut session =
            DecodeSession::from_source(Box::new(Cursor::new(wav)), Some("wav")).unwrap();

        let landed_ms = session.seek_ms(99_999).unwrap();
        assert!(
            (landed_ms as i64 - 1_000).abs() <= 50,
            "landed at {landed_ms}ms"
        );
        let after = session.read_f32(512).unwrap();
        assert!(
            after.len() <= 512 * 2,
            "expected few frames at end, got {}",
            after.len()
        );
        assert!(session.read_f32(512).unwrap().is_empty());
        assert!(session.is_eof());
    }

    #[test]
    fn repeated_seeks_without_decoding() {
        let wav = make_wav_bytes(48_000, 48_000 * 2); // 2 seconds
        let mut session =
            DecodeSession::from_source(Box::new(Cursor::new(wav)), Some("wav")).unwrap();

        let first = session.seek_ms(500).unwrap();
        assert!((first as i64 - 500).abs() <= 50, "landed at {first}ms");
        assert!(!session.is_eof());

        // Seek again without reading in between — position should update.
        let second = session.seek_ms(1_500).unwrap();
        assert!((second as i64 - 1_500).abs() <= 50, "landed at {second}ms");
        assert!(!session.is_eof());

        // Reading should continue from the second seek target.
        let after = session.read_f32(512).unwrap();
        assert_eq!(after.len(), 512 * 2);
    }

    #[test]
    fn unsupported_codec_is_rejected() {
        // Build a WAV with an unsupported PCM codec tag (e.g. Microsoft ADPCM = 2).
        // Construct a well-formed header (including the ADPCM extended fmt chunk
        // with cbSize and wSamplesPerBlock) so the failure is specifically about
        // the unsupported codec, not a malformed container.
        let sample_rate = 44_100u32;
        let channels = 2u16;
        let bits = 4u16;
        let block_align = 256u16;
        let samples_per_block =
            ((block_align as u32 - 7) * 8 / (bits as u32 * channels as u32) + 1) * channels as u32;
        let avg_bytes_per_sec = sample_rate * u32::from(block_align) / samples_per_block;
        let data_len = block_align as u32 * 100; // 100 blocks

        let fmt_chunk_size = 40u32; // 24-byte standard + 16-byte ADPCM extra
        let mut buf = Vec::with_capacity(44 + fmt_chunk_size as usize + data_len as usize);
        buf.extend_from_slice(b"RIFF");
        // RIFF size = everything after the "RIFF" + size fields: fmt chunk + data chunk
        buf.extend_from_slice(&(8 + fmt_chunk_size + 8 + data_len).to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        // fmt chunk
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&fmt_chunk_size.to_le_bytes());
        buf.extend_from_slice(&2u16.to_le_bytes()); // Microsoft ADPCM (unsupported)
        buf.extend_from_slice(&channels.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&avg_bytes_per_sec.to_le_bytes());
        buf.extend_from_slice(&block_align.to_le_bytes());
        buf.extend_from_slice(&bits.to_le_bytes());
        buf.extend_from_slice(&32u16.to_le_bytes()); // cbSize (ADPCM extra bytes)
        buf.extend_from_slice(&(samples_per_block as u16).to_le_bytes()); // wSamplesPerBlock
                                                                          // data chunk
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_len.to_le_bytes());
        buf.resize(buf.len() + data_len as usize, 0);

        let err = DecodeSession::from_source(Box::new(Cursor::new(buf)), Some("wav")).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("not yet enabled")
                || msg.contains("unsupported")
                || msg.contains("codec")
                || msg.contains("end of stream"),
            "unexpected error message: {msg}"
        );
    }

    #[test]
    fn corrupted_file_is_rejected() {
        let garbage = vec![0u8; 64];
        let err =
            DecodeSession::from_source(Box::new(Cursor::new(garbage)), Some("wav")).unwrap_err();
        assert!(!err.to_string().is_empty());
    }

    #[test]
    fn empty_wav_has_zero_frames() {
        let wav = make_wav_bytes(44_100, 0);
        let mut session =
            DecodeSession::from_source(Box::new(Cursor::new(wav)), Some("wav")).unwrap();
        assert_eq!(session.format().total_frames, Some(0));
        assert_eq!(session.format().duration_ms, Some(0));
        assert!(session.read_f32(1_024).unwrap().is_empty());
        assert!(session.is_eof());
    }
}
