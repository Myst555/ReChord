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
    if bit_depth == 0 || bit_depth > 64 {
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
                        let bd = u16::try_from(bits)
                            .map_err(|_| decode_err("Invalid ALAC bit depth"))?;
                        let ch = u8::try_from(ch)
                            .map_err(|_| decode_err("Invalid ALAC channel count"))?;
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
                    let bd = u16::try_from(bits).map_err(|_| decode_err("Invalid bit depth"))?;
                    let ch = u8::try_from(ch).map_err(|_| decode_err("Invalid channel count"))?;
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

    /// Seeks directly to `target_frame` using accurate packet seeking and clears
    /// buffered samples. Returns the actual frame position landed on.
    ///
    /// Because Symphonia's seek API is time-based, the requested frame is first
    /// converted to seconds (including fractional seconds) without truncating
    /// to integer milliseconds, preserving sub-millisecond precision. If the
    /// seek lands before `target_frame`, intervening frames are decoded and
    /// discarded until the cursor reaches or passes the target. Each read is
    /// limited to the remaining frame count so the decoder never overshoots.
    pub fn seek_frame(&mut self, target_frame: u64) -> Result<u64, PlayerError> {
        let sample_rate = self.format.sample_rate as f64;
        let duration_frames = self.format.total_frames.unwrap_or(u64::MAX);

        // Clamp target to the stream's duration if known.
        let target = target_frame.min(duration_frames);

        // Convert frame position to seconds with fractional precision, avoiding
        // integer-millisecond truncation that would collapse distinct frame
        // positions at higher sample rates (e.g. 44.1 kHz).
        let total_seconds = if sample_rate > 0.0 {
            target as f64 / sample_rate
        } else {
            0.0
        };
        let seconds = total_seconds as u64;
        let frac = total_seconds - seconds as f64;

        self.decoder.reset();
        self.pending.clear();
        self.eof = false;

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
        self.position_frames = seeked.actual_ts;

        // If Symphonia landed before the requested frame, decode and discard
        // frames until we reach or pass the target. read_f32() already advances
        // position_frames, so do not increment it again here. Limit each read
        // to the remaining frame count (and a 1024-frame cap to stay within
        // usize on 32-bit targets) so the decoder never overshoots.
        while self.position_frames < target && !self.is_eof() {
            let remaining = target.saturating_sub(self.position_frames);
            let frames_to_discard = remaining.min(1024) as usize;
            let chunk = self.read_f32(frames_to_discard)?;
            if chunk.is_empty() {
                break;
            }
        }

        Ok(self.position_frames)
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

    fn flac_path() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("audio")
            .join("tiny.flac")
    }

    fn alac_path() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("audio")
            .join("tiny.m4a")
    }

    #[test]
    fn flac_seek_repositions_accurately() {
        let path = flac_path();
        let mut session = DecodeSession::open_path(&path).expect("failed to open test FLAC");
        let fmt = session.format();
        assert!(fmt.sample_rate > 0, "FLAC must report a sample rate");
        assert!(fmt.channels > 0, "FLAC must report a channel count");

        let duration_ms = fmt.duration_ms.expect("FLAC must report duration");
        let mid_ms = duration_ms / 2;

        // Seek to the middle of the track.
        let landed_ms = session.seek_ms(mid_ms).unwrap();
        assert!(
            (landed_ms as i64 - mid_ms as i64).abs() <= 100,
            "FLAC seek landed at {landed_ms}ms, expected ~{mid_ms}ms"
        );
        assert!(!session.is_eof());

        // Reading should produce frames.
        let after = session.read_f32(512).unwrap();
        assert!(!after.is_empty(), "FLAC should produce frames after seek");

        // Seek to the beginning.
        let landed_ms = session.seek_ms(0).unwrap();
        assert_eq!(landed_ms, 0);
        assert_eq!(session.position_ms(), 0);
    }

    #[test]
    fn alac_seek_repositions_accurately() {
        let path = alac_path();
        let mut session = DecodeSession::open_path(&path).expect("failed to open test ALAC");
        let fmt = session.format();
        assert!(fmt.sample_rate > 0, "ALAC must report a sample rate");
        assert!(fmt.channels > 0, "ALAC must report a channel count");

        let duration_ms = fmt.duration_ms.expect("ALAC must report duration");
        let mid_ms = duration_ms / 2;

        // Seek to the middle of the track.
        let landed_ms = session.seek_ms(mid_ms).unwrap();
        assert!(
            (landed_ms as i64 - mid_ms as i64).abs() <= 100,
            "ALAC seek landed at {landed_ms}ms, expected ~{mid_ms}ms"
        );
        assert!(!session.is_eof());

        // Reading should produce frames.
        let after = session.read_f32(512).unwrap();
        assert!(!after.is_empty(), "ALAC should produce frames after seek");

        // Seek to the beginning.
        let landed_ms = session.seek_ms(0).unwrap();
        assert_eq!(landed_ms, 0);
        assert_eq!(session.position_ms(), 0);
    }

    #[test]
    fn unsupported_codec_is_rejected() {
        // Build a WAV with an unsupported PCM codec tag (Microsoft ADPCM = 2).
        // Construct a well-formed header so the failure is specifically about the
        // unsupported codec, not a malformed container.
        //
        // Microsoft ADPCM extended format: WAVEFORMATEX (18 bytes) + cbSize (32)
        // + wSamplesPerBlock (2 bytes) + coefficient table (30 bytes padding)
        // = 50-byte fmt chunk.
        let sample_rate = 44_100u32;
        let channels = 2u16;
        let bits = 4u16;
        let block_align = 256u16;
        let samples_per_block =
            ((block_align as u32 - 7) * 8 / (bits as u32 * channels as u32) + 1) * channels as u32;
        let avg_bytes_per_sec = sample_rate * u32::from(block_align) / samples_per_block;
        let data_len = block_align as u32 * 100; // 100 blocks

        // WAVEFORMATEX (18 bytes) + 32 bytes extra data = 50-byte fmt chunk.
        let fmt_chunk_size = 50u32;
        let cb_size = 32u16; // 32 bytes of MS ADPCM-specific extra data follows

        // RIFF size = 4("WAVE") + 4("fmt ") + 4(fmt size) + 50(fmt data)
        //           + 4("data") + 4(data size) + data_len
        //         = 70 + data_len
        let mut buf = Vec::with_capacity(70 + data_len as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&(70 + data_len).to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        // fmt chunk
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&fmt_chunk_size.to_le_bytes());
        buf.extend_from_slice(&2u16.to_le_bytes()); // wFormatTag = Microsoft ADPCM (unsupported)
        buf.extend_from_slice(&channels.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&avg_bytes_per_sec.to_le_bytes());
        buf.extend_from_slice(&block_align.to_le_bytes());
        buf.extend_from_slice(&bits.to_le_bytes());
        buf.extend_from_slice(&cb_size.to_le_bytes());
        // Extra data: wSamplesPerBlock (2 bytes) + coefficient table (30 bytes).
        buf.extend_from_slice(&(samples_per_block as u16).to_le_bytes()); // wSamplesPerBlock
        buf.extend(&[0u8; 30]); // coefficient table + padding (30 bytes)
                                // data chunk
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_len.to_le_bytes());
        buf.resize(buf.len() + data_len as usize, 0);

        let err = DecodeSession::from_source(Box::new(Cursor::new(buf)), Some("wav")).unwrap_err();
        let msg = err.to_string();
        // The error must specifically identify the unsupported codec, not a
        // malformed container or EOF.
        assert!(
            msg.contains("not yet enabled") || msg.contains("unsupported") || msg.contains("codec"),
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

    // ==================== Frame-accurate seek_frame tests ====================

    #[test]
    fn seek_frame_to_frame_one() {
        let wav = make_wav_bytes(44_100, 44_100); // 1 second stereo

        // Reference: read sequentially to frame 1.
        let mut ref_session =
            DecodeSession::from_source(Box::new(Cursor::new(wav.clone())), Some("wav")).unwrap();
        let _ = ref_session.read_f32(1).unwrap(); // discard frame 0
        let ref_frame = ref_session.read_f32(1).unwrap();

        // Reference: read frame 0 from a fresh decoder.
        let mut ref_start =
            DecodeSession::from_source(Box::new(Cursor::new(wav.clone())), Some("wav")).unwrap();
        let expected_frame0 = ref_start.read_f32(1).unwrap();

        // Seek directly to frame 1 and compare against the reference.
        let mut seek_session =
            DecodeSession::from_source(Box::new(Cursor::new(wav)), Some("wav")).unwrap();
        let landed = seek_session.seek_frame(1).unwrap();
        assert_eq!(
            landed, 1,
            "seek_frame(1) should land exactly on frame 1, got {landed}"
        );
        let frame_via_seek = seek_session.read_f32(1).unwrap();
        assert_eq!(
            frame_via_seek, ref_frame,
            "frame 1 via seek_frame should match sequential read"
        );

        // Seek back to frame 0 and verify exact landing and samples.
        let landed = seek_session.seek_frame(0).unwrap();
        assert_eq!(landed, 0);
        let frame0 = seek_session.read_f32(1).unwrap();
        assert_eq!(
            frame0, expected_frame0,
            "frame 0 via seek_frame should match sequential read from the start"
        );
    }

    #[test]
    fn seek_frame_to_frame_100() {
        let wav = make_wav_bytes(44_100, 44_100);

        // Reference: read sequentially to frame 100.
        let mut ref_session =
            DecodeSession::from_source(Box::new(Cursor::new(wav.clone())), Some("wav")).unwrap();
        let mut discarded = 0;
        while discarded < 100 {
            let chunk = ref_session.read_f32(100 - discarded).unwrap();
            if chunk.is_empty() {
                break;
            }
            discarded += chunk.len() / 2;
        }
        let ref_frame = ref_session.read_f32(1).unwrap();

        // Seek directly to frame 100 and compare.
        let mut seek_session =
            DecodeSession::from_source(Box::new(Cursor::new(wav)), Some("wav")).unwrap();
        let landed = seek_session.seek_frame(100).unwrap();
        assert_eq!(
            landed, 100,
            "seek_frame(100) should land exactly on frame 100, got {landed}"
        );
        let after = seek_session.read_f32(1).unwrap();
        assert_eq!(after.len(), 2);
        assert_eq!(
            after, ref_frame,
            "seek_frame(100) should produce the same samples as sequential read to frame 100"
        );
    }

    #[test]
    fn seek_frame_at_44100_hz_exact_frame() {
        let wav = make_wav_bytes(44_100, 44_100); // 1 second

        // Reference: read sequentially to frame 22,050 (half second).
        let mut ref_session =
            DecodeSession::from_source(Box::new(Cursor::new(wav.clone())), Some("wav")).unwrap();
        let mut discarded = 0;
        while discarded < 22_050 {
            let chunk = ref_session.read_f32(22_050 - discarded).unwrap();
            if chunk.is_empty() {
                break;
            }
            discarded += chunk.len() / 2;
        }
        let ref_samples = ref_session.read_f32(512).unwrap();

        // Seek directly to frame 22,050 and compare.
        let mut seek_session =
            DecodeSession::from_source(Box::new(Cursor::new(wav)), Some("wav")).unwrap();
        let landed = seek_session.seek_frame(22_050).unwrap();
        assert_eq!(
            landed, 22_050,
            "seek_frame(22050) should land exactly on frame 22050, got {landed}"
        );
        let after = seek_session.read_f32(512).unwrap();
        assert_eq!(
            after, ref_samples,
            "seek_frame(22050) should produce the same samples as sequential read"
        );
    }

    #[test]
    fn seek_frame_within_packet_boundary() {
        let wav = make_wav_bytes(48_000, 48_000); // 1 second
        let target: u64 = 12_345;

        // Reference: read sequentially to frame 12,345.
        let mut ref_session =
            DecodeSession::from_source(Box::new(Cursor::new(wav.clone())), Some("wav")).unwrap();
        let mut discarded = 0u64;
        while discarded < target {
            let chunk = ref_session.read_f32((target - discarded) as usize).unwrap();
            if chunk.is_empty() {
                break;
            }
            discarded += chunk.len() as u64 / 2;
        }
        let ref_samples = ref_session.read_f32(512).unwrap();

        // Seek directly to frame 12,345 and compare.
        let mut seek_session =
            DecodeSession::from_source(Box::new(Cursor::new(wav)), Some("wav")).unwrap();
        let landed = seek_session.seek_frame(target).unwrap();
        assert_eq!(
            landed, target,
            "seek_frame({target}) should land exactly on frame {target}, got {landed}"
        );
        let after = seek_session.read_f32(512).unwrap();
        assert_eq!(
            after, ref_samples,
            "seek_frame({target}) should produce the same samples as sequential read"
        );
    }

    #[test]
    fn seek_frame_to_end_and_beyond_duration() {
        let wav = make_wav_bytes(44_100, 44_100); // 1 second

        // Reference: read all the way to the last frame.
        let mut ref_session =
            DecodeSession::from_source(Box::new(Cursor::new(wav.clone())), Some("wav")).unwrap();
        let mut discarded = 0;
        while discarded < 44_099 {
            let chunk = ref_session.read_f32(44_099 - discarded).unwrap();
            if chunk.is_empty() {
                break;
            }
            discarded += chunk.len() / 2;
        }
        let ref_last = ref_session.read_f32(1).unwrap();

        // Seek directly to frame 44,099 and compare.
        let mut seek_session =
            DecodeSession::from_source(Box::new(Cursor::new(wav)), Some("wav")).unwrap();
        let landed = seek_session.seek_frame(44_099).unwrap();
        assert_eq!(
            landed, 44_099,
            "seek_frame(44099) should land exactly on frame 44099, got {landed}"
        );
        let after = seek_session.read_f32(1).unwrap();
        assert_eq!(after.len() <= 2, true);
        assert_eq!(after, ref_last);

        // Seek beyond duration should clamp.
        let landed = seek_session.seek_frame(99_999_999).unwrap();
        assert!(landed <= 44_100);
        let after = seek_session.read_f32(512).unwrap();
        assert!(after.is_empty() || seek_session.is_eof());
    }

    #[test]
    fn seek_frame_repeated_without_decoding() {
        let wav = make_wav_bytes(48_000, 48_000 * 2); // 2 seconds

        // Reference: seek to frame 30,000 then read.
        let mut ref_session =
            DecodeSession::from_source(Box::new(Cursor::new(wav.clone())), Some("wav")).unwrap();
        ref_session.seek_frame(30_000).unwrap();
        let ref_after = ref_session.read_f32(512).unwrap();

        // Seek directly without reading in between.
        let mut seek_session =
            DecodeSession::from_source(Box::new(Cursor::new(wav)), Some("wav")).unwrap();
        let first = seek_session.seek_frame(10_000).unwrap();
        assert_eq!(
            first, 10_000,
            "seek_frame(10000) should land exactly on frame 10000"
        );
        let second = seek_session.seek_frame(30_000).unwrap();
        assert_eq!(
            second, 30_000,
            "seek_frame(30000) should land exactly on frame 30000"
        );
        let after = seek_session.read_f32(512).unwrap();
        assert_eq!(after.len(), 512 * 2);
        assert_eq!(
            after, ref_after,
            "repeated seeks without decoding should match direct seek"
        );
    }

    #[test]
    fn seek_frame_lands_before_target_decodes_intervening() {
        // Verify that if seek_frame lands before the target, intervening frames
        // are decoded and discarded so the cursor reaches the target exactly.
        let wav = make_wav_bytes(44_100, 44_100);

        // Reference: read sequentially to frame 22,050.
        let mut ref_session =
            DecodeSession::from_source(Box::new(Cursor::new(wav.clone())), Some("wav")).unwrap();
        let mut discarded = 0;
        while discarded < 22_050 {
            let chunk = ref_session.read_f32(22_050 - discarded).unwrap();
            if chunk.is_empty() {
                break;
            }
            discarded += chunk.len() / 2;
        }
        let ref_samples = ref_session.read_f32(512).unwrap();

        // Seek to a later frame first, then back to 22,050.
        let mut seek_session =
            DecodeSession::from_source(Box::new(Cursor::new(wav)), Some("wav")).unwrap();
        let _ = seek_session.seek_frame(40_000).unwrap();
        let landed = seek_session.seek_frame(22_050).unwrap();
        assert_eq!(
            landed, 22_050,
            "seek_frame(22050) after prior seek should land exactly on frame 22050"
        );
        let after = seek_session.read_f32(512).unwrap();
        assert_eq!(
            after, ref_samples,
            "seek_frame after prior seek should produce same samples as sequential read"
        );
    }

    #[test]
    fn seek_frame_does_not_overshoot() {
        // Verify that seek_frame never decodes past the requested frame.
        let wav = make_wav_bytes(44_100, 44_100);

        // Reference: read exactly 1 frame at frame 100.
        let mut ref_session =
            DecodeSession::from_source(Box::new(Cursor::new(wav.clone())), Some("wav")).unwrap();
        let mut discarded = 0;
        while discarded < 100 {
            let chunk = ref_session.read_f32(100 - discarded).unwrap();
            if chunk.is_empty() {
                break;
            }
            discarded += chunk.len() / 2;
        }
        let ref_frame = ref_session.read_f32(1).unwrap();

        // Seek directly to frame 100 and compare.
        let mut seek_session =
            DecodeSession::from_source(Box::new(Cursor::new(wav)), Some("wav")).unwrap();
        let landed = seek_session.seek_frame(100).unwrap();
        assert_eq!(
            landed, 100,
            "seek_frame(100) should land exactly on frame 100, got {landed}"
        );
        let frame = seek_session.read_f32(1).unwrap();
        assert_eq!(frame.len(), 2);
        assert_eq!(
            frame, ref_frame,
            "frame 100 via seek_frame should match sequential read"
        );
    }
}
