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

//! Hardware renegotiation state machine (BRIEF.md section 4).
//!
//! This is a PURE function: give it the current state and an event, it
//! returns the next state plus a list of things the engine must do.
//! Because it does no real I/O, it can be fully unit-tested on a laptop.

use crate::api::{AudioFormat, PlaybackState};

/// How long we wait for the hardware to lock a new rate.
pub const RENEGOTIATION_TIMEOUT_MS: u64 = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The next track has a different sample rate / bit depth.
    FormatChange { target: AudioFormat },
    /// Hardware accepted the new format.
    HardwareLocked,
    /// Hardware refused, or we waited RENEGOTIATION_TIMEOUT_MS.
    HardwareFailed { fallback_available: bool },
    /// User pressed Stop, or the USB DAC was unplugged.
    StopOrDisconnect,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    PauseBufferDrain,
    TearDownOutput,
    RequestFormat(AudioFormat),
    ReevaluateFidelity,
    ResumeBufferDrain,
    /// Fallback output (Tier C): software resampling, so status = Processing.
    UseFallbackOutput,
    EmitError(&'static str),
    SetStatusIdle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transition {
    pub next: PlaybackState,
    pub effects: Vec<Effect>,
}

pub fn transition(state: &PlaybackState, event: &Event) -> Transition {
    use Effect::*;
    use PlaybackState::*;

    match (state, event) {
        (
            Playing {
                position_ms,
                duration_ms,
            },
            Event::FormatChange { target },
        ) => Transition {
            next: RenegotiatingHardware {
                target_format: *target,
                position_ms: *position_ms,
                duration_ms: *duration_ms,
            },
            effects: vec![PauseBufferDrain, TearDownOutput, RequestFormat(*target)],
        },
        (
            RenegotiatingHardware {
                position_ms,
                duration_ms,
                ..
            },
            Event::HardwareLocked,
        ) => Transition {
            next: Playing {
                position_ms: *position_ms,
                duration_ms: *duration_ms,
            },
            effects: vec![ReevaluateFidelity, ResumeBufferDrain],
        },
        (
            RenegotiatingHardware {
                position_ms,
                duration_ms,
                ..
            },
            Event::HardwareFailed {
                fallback_available: true,
            },
        ) => Transition {
            next: Playing {
                position_ms: *position_ms,
                duration_ms: *duration_ms,
            },
            effects: vec![UseFallbackOutput, ReevaluateFidelity, ResumeBufferDrain],
        },
        (
            RenegotiatingHardware { .. },
            Event::HardwareFailed {
                fallback_available: false,
            },
        ) => Transition {
            next: Stopped,
            effects: vec![
                EmitError("output failed during renegotiation"),
                SetStatusIdle,
            ],
        },
        (RenegotiatingHardware { .. }, Event::StopOrDisconnect) => Transition {
            next: Stopped,
            effects: vec![SetStatusIdle],
        },
        // Any other combination is not a legal move: do nothing.
        (other, _) => Transition {
            next: other.clone(),
            effects: vec![],
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hi() -> AudioFormat {
        AudioFormat {
            sample_rate: 96_000,
            bit_depth: 24,
            channels: 2,
        }
    }
    fn playing() -> PlaybackState {
        PlaybackState::Playing {
            position_ms: 1000,
            duration_ms: 200_000,
        }
    }
    fn renegotiating() -> PlaybackState {
        PlaybackState::RenegotiatingHardware {
            target_format: hi(),
            position_ms: 1000,
            duration_ms: 200_000,
        }
    }

    #[test]
    fn format_change_starts_renegotiation() {
        let t = transition(&playing(), &Event::FormatChange { target: hi() });
        assert_eq!(t.next, renegotiating());
        assert_eq!(
            t.effects,
            vec![
                Effect::PauseBufferDrain,
                Effect::TearDownOutput,
                Effect::RequestFormat(hi())
            ]
        );
    }

    #[test]
    fn hardware_lock_resumes_playing() {
        let t = transition(&renegotiating(), &Event::HardwareLocked);
        assert!(matches!(
            t.next,
            PlaybackState::Playing {
                position_ms: 1000,
                duration_ms: 200_000,
            }
        ));
        assert_eq!(
            t.effects,
            vec![Effect::ReevaluateFidelity, Effect::ResumeBufferDrain]
        );
    }

    #[test]
    fn failure_with_fallback_keeps_playing_as_processing() {
        let t = transition(
            &renegotiating(),
            &Event::HardwareFailed {
                fallback_available: true,
            },
        );
        assert!(matches!(
            t.next,
            PlaybackState::Playing {
                position_ms: 1000,
                duration_ms: 200_000,
            }
        ));
        assert!(t.effects.contains(&Effect::UseFallbackOutput));
        assert!(t.effects.contains(&Effect::ReevaluateFidelity));
    }

    #[test]
    fn failure_without_fallback_stops_with_error() {
        let t = transition(
            &renegotiating(),
            &Event::HardwareFailed {
                fallback_available: false,
            },
        );
        assert_eq!(t.next, PlaybackState::Stopped);
        assert!(t.effects.contains(&Effect::SetStatusIdle));
        assert!(t.effects.iter().any(|e| matches!(e, Effect::EmitError(_))));
    }

    #[test]
    fn stop_aborts_renegotiation() {
        let t = transition(&renegotiating(), &Event::StopOrDisconnect);
        assert_eq!(t.next, PlaybackState::Stopped);
        assert_eq!(t.effects, vec![Effect::SetStatusIdle]);
    }

    #[test]
    fn illegal_moves_do_nothing() {
        let t = transition(&PlaybackState::Stopped, &Event::HardwareLocked);
        assert_eq!(t.next, PlaybackState::Stopped);
        assert!(t.effects.is_empty());
    }
}
