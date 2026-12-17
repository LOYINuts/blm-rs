//! 10-band graphic equalizer with biquad filters and smooth coefficient updates.

use serde::{Deserialize, Serialize};
use std::f32::consts::PI;

pub const EQ_BANDS: usize = 10;
const MAX_EQ_CHANNELS: usize = 16;
pub const EQ_FREQS: [f32; EQ_BANDS] = [
    31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];
pub const EQ_LABELS: [&str; EQ_BANDS] = [
    "31Hz", "62Hz", "125Hz", "250Hz", "500Hz", "1kHz", "2kHz", "4kHz", "8kHz", "16kHz",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EqConfig {
    pub enabled: bool,
    pub gains_db: [f32; EQ_BANDS],
}

impl Default for EqConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            gains_db: [0.0; EQ_BANDS],
        }
    }
}

impl EqConfig {
    /// 10-band gain presets (localized names live in `locales/*/app.ftl` as `eq-preset-0..6`).
    pub const fn presets() -> &'static [[f32; EQ_BANDS]] {
        &[
            [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            [6.0, 5.0, 4.0, 2.0, 0.0, 0.0, 0.0, 1.0, 2.0, 2.0],
            [-2.0, -1.0, 0.0, 2.0, 4.0, 4.5, 3.0, 1.5, 0.0, -1.0],
            [3.0, 2.0, 1.0, 0.0, 1.5, 2.5, 3.5, 4.0, 3.5, 2.5],
            [-1.0, 1.5, 3.0, 2.0, 0.0, -0.5, 1.0, 2.5, 3.0, 2.0],
            [4.5, 3.5, 1.5, -1.0, -1.5, 0.5, 2.5, 3.5, 4.0, 3.5],
            [2.5, 1.5, 0.0, 1.0, 2.5, 3.0, 2.5, 3.5, 4.0, 3.0],
        ]
    }
}

#[derive(Clone, Copy, Default)]
struct BiquadCoeffs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl BiquadCoeffs {
    fn peaking(freq: f32, sample_rate: f32, q: f32, gain_db: f32) -> Self {
        if gain_db.abs() < 0.05 || freq >= sample_rate * 0.45 {
            return Self {
                b0: 1.0,
                b1: 0.0,
                b2: 0.0,
                a1: 0.0,
                a2: 0.0,
            };
        }
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct BiquadState {
    z1: f32,
    z2: f32,
}

impl BiquadState {
    #[inline]
    fn process(&mut self, x: f32, c: &BiquadCoeffs) -> f32 {
        let x = if x.is_finite() { x } else { 0.0 };
        let y = c.b0 * x + self.z1;
        let z1 = c.b1 * x - c.a1 * y + self.z2;
        let z2 = c.b2 * x - c.a2 * y;
        if y.is_finite() && z1.is_finite() && z2.is_finite() {
            self.z1 = z1;
            self.z2 = z2;
            y
        } else {
            *self = Self::default();
            0.0
        }
    }
}

pub struct EqProcessor {
    sample_rate: u32,
    config: EqConfig,
    active_bands: [usize; EQ_BANDS],
    active_coeffs: [BiquadCoeffs; EQ_BANDS],
    active_count: usize,
    /// Per-channel delay lines compacted to `0..active_count` in active-band order so the hot
    /// loop can zip coefficients and state without per-band bounds checks.
    states: Vec<[BiquadState; EQ_BANDS]>,
}

impl EqProcessor {
    pub fn new(sample_rate: u32, config: EqConfig) -> Self {
        let mut proc = Self {
            sample_rate: sample_rate.max(8000),
            config: EqConfig::default(),
            active_bands: [0; EQ_BANDS],
            active_coeffs: [BiquadCoeffs::default(); EQ_BANDS],
            active_count: 0,
            // Preallocate the maximum supported channel count so multichannel packets never
            // allocate on the realtime audio path.
            states: vec![[BiquadState::default(); EQ_BANDS]; MAX_EQ_CHANNELS],
        };
        proc.update_config(sample_rate, config);
        proc
    }

    pub fn update_config(&mut self, sample_rate: u32, config: EqConfig) {
        let sr = sample_rate.max(8000);
        if sr == self.sample_rate && config == self.config {
            return;
        }
        let sample_rate_changed = sr != self.sample_rate;
        let enabling_from_bypass = !self.config.enabled && config.enabled;
        let old_bands = self.active_bands;
        let old_count = self.active_count;
        self.sample_rate = sr;
        self.config = config;
        self.active_count = 0;
        let max_freq = sr as f32 * 0.45;
        for i in 0..EQ_BANDS {
            let gain = self.config.gains_db[i].clamp(-12.0, 12.0);
            let coeffs = BiquadCoeffs::peaking(EQ_FREQS[i], sr as f32, 1.41, gain);
            if gain.abs() >= 0.05 && EQ_FREQS[i] < max_freq {
                self.active_bands[self.active_count] = i;
                self.active_coeffs[self.active_count] = coeffs;
                self.active_count += 1;
            }
        }
        // Transposed direct-form II is designed to change coefficients smoothly with its delay
        // lines intact, so continuous gain tweaks must NOT zero every band (that step
        // discontinuity is an audible click). Build new compact state arrays and only carry over
        // delay lines for bands that stayed active; a new sample rate or enabling from bypass
        // starts every filter clean.
        for ch_state in &mut self.states {
            let mut next = [BiquadState::default(); EQ_BANDS];
            if !sample_rate_changed && !enabling_from_bypass {
                for (new_slot, &band) in self.active_bands[..self.active_count].iter().enumerate() {
                    if let Some(old_slot) =
                        old_bands[..old_count].iter().position(|&old| old == band)
                    {
                        next[new_slot] = ch_state[old_slot];
                    }
                }
            }
            *ch_state = next;
        }
    }

    pub fn reset(&mut self) {
        for ch_state in &mut self.states {
            *ch_state = [BiquadState::default(); EQ_BANDS];
        }
    }

    /// Processes an interleaved PCM buffer in-place across all active EQ bands.
    /// Specialized stereo path avoids runtime modulo/bounds checks on the hot audio thread.
    pub fn process_interleaved(&mut self, samples: &mut [f32], channels: usize) {
        if !self.config.enabled || self.active_count == 0 || channels == 0 || samples.is_empty() {
            return;
        }
        if channels > MAX_EQ_CHANNELS {
            return;
        }
        let ch_count = channels;
        let active_len = self.active_count;
        let active = &self.active_coeffs[..active_len];
        if ch_count == 2 {
            let [left_states, right_states, ..] = self.states.as_mut_slice() else {
                return;
            };
            let left = &mut left_states[..active_len];
            let right = &mut right_states[..active_len];
            let (frames, remainder) = samples.as_chunks_mut::<2>();
            for frame in frames {
                let mut l = frame[0];
                let mut r = frame[1];
                for ((c, ls), rs) in active.iter().zip(left.iter_mut()).zip(right.iter_mut()) {
                    l = ls.process(l, c);
                    r = rs.process(r, c);
                }
                frame[0] = soft_limit(l);
                frame[1] = soft_limit(r);
            }
            if let Some(sample) = remainder.first_mut() {
                let mut l = *sample;
                for (c, ls) in active.iter().zip(left.iter_mut()) {
                    l = ls.process(l, c);
                }
                *sample = soft_limit(l);
            }
            return;
        }
        for frame in samples.chunks_exact_mut(channels) {
            for (ch, slot) in frame.iter_mut().enumerate() {
                let state = &mut self.states[ch][..active_len];
                let mut x = *slot;
                for (c, band_state) in active.iter().zip(state.iter_mut()) {
                    x = band_state.process(x, c);
                }
                *slot = soft_limit(x);
            }
        }
        let done = samples.len() / channels * channels;
        for (ch, slot) in samples[done..].iter_mut().enumerate() {
            let state = &mut self.states[ch][..active_len];
            let mut x = *slot;
            for (c, band_state) in active.iter().zip(state.iter_mut()) {
                x = band_state.process(x, c);
            }
            *slot = soft_limit(x);
        }
    }

    #[cfg(test)]
    fn state_for_band(&self, channel: usize, band: usize) -> BiquadState {
        self.active_bands[..self.active_count]
            .iter()
            .position(|&b| b == band)
            .map(|slot| self.states[channel][slot])
            .unwrap_or_default()
    }
}

/// Transparent below 0.95 full scale, smoothly saturating above it instead of hard clipping.
#[must_use]
fn soft_limit(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    const KNEE: f32 = 0.95;
    const HEADROOM: f32 = 1.0 - KNEE;
    let mag = x.abs();
    if mag <= KNEE {
        x
    } else {
        x.signum() * (KNEE + HEADROOM * ((mag - KNEE) / HEADROOM).tanh())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_soft_limit_replaces_non_finite_samples() {
        assert_eq!(soft_limit(f32::NAN), 0.0);
        assert_eq!(soft_limit(f32::INFINITY), 0.0);
        assert_eq!(soft_limit(f32::NEG_INFINITY), 0.0);
        assert!((soft_limit(0.5) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn test_eq_keeps_odd_trailing_stereo_sample() {
        let mut gains = [0.0; EQ_BANDS];
        gains[0] = 6.0;
        let cfg = EqConfig {
            enabled: true,
            gains_db: gains,
        };
        let mut eq = EqProcessor::new(44100, cfg);
        let mut buf = [0.25_f32, -0.25, 0.5];
        eq.process_interleaved(&mut buf, 2);
        assert!(buf[2] != 0.0);
        assert!(buf.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn test_eq_bypass_and_boost() {
        let mut eq = EqProcessor::new(44100, EqConfig::default());
        let mut passthrough = [0.5_f32, -0.5];
        eq.process_interleaved(&mut passthrough, 2);
        assert!((passthrough[0] - 0.5).abs() < 1e-6);
        assert!((passthrough[1] + 0.5).abs() < 1e-6);

        let boosted = EqConfig {
            enabled: true,
            gains_db: [6.0; EQ_BANDS],
        };
        eq.update_config(44100, boosted);
        let mut stereo = Vec::with_capacity(512);
        for i in 0..256 {
            let s = (2.0 * PI * 1000.0 * i as f32 / 44100.0).sin() * 0.2;
            stereo.push(s);
            stereo.push(s);
        }
        eq.process_interleaved(&mut stereo, 2);
        let max_out = stereo.iter().fold(0.0_f32, |acc, &v| {
            assert!(v.is_finite());
            acc.max(v.abs())
        });
        assert!(max_out > 0.25, "boosted EQ should amplify 1kHz sine wave");

        // Flat enabled EQ skips all 0 dB bands (exact passthrough)
        let flat_enabled = EqConfig {
            enabled: true,
            gains_db: [0.0; EQ_BANDS],
        };
        eq.update_config(44100, flat_enabled);
        assert_eq!(eq.active_count, 0);
        let mut flat_buf = [0.42_f32, -0.42];
        eq.process_interleaved(&mut flat_buf, 2);
        assert!((flat_buf[0] - 0.42).abs() < 1e-6);
    }

    #[test]
    fn test_eq_state_preserved_on_gain_tweak_but_cleared_on_topology_change() {
        let mut eq = EqProcessor::new(44100, EqConfig::default());
        let boosted = EqConfig {
            enabled: true,
            gains_db: [6.0; EQ_BANDS],
        };
        eq.update_config(44100, boosted);
        let mut buf = [0.8_f32, -0.8, 0.5, -0.5];
        eq.process_interleaved(&mut buf, 2);
        assert!(
            eq.states
                .iter()
                .flatten()
                .any(|s| s.z1 != 0.0 || s.z2 != 0.0),
            "processing should charge filter state"
        );

        // Continuous gain tweak with the same active bands keeps delay lines charged: zeroing
        // them mid-playback is a step discontinuity that clicks.
        let other = EqConfig {
            enabled: true,
            gains_db: [-3.0; EQ_BANDS],
        };
        eq.update_config(44100, other.clone());
        assert!(
            eq.states
                .iter()
                .flatten()
                .any(|s| s.z1 != 0.0 || s.z2 != 0.0),
            "gain tweaks must not clear delay lines"
        );

        // A sample-rate change invalidates every state.
        eq.update_config(48000, other.clone());
        assert!(
            eq.states
                .iter()
                .flatten()
                .all(|s| s.z1 == 0.0 && s.z2 == 0.0),
            "sample-rate change must clear state"
        );
        let mut fresh = EqProcessor::new(48000, other.clone());
        let mut a = [0.3_f32, -0.2, 0.1, 0.4];
        let mut b = a;
        eq.process_interleaved(&mut a, 2);
        fresh.process_interleaved(&mut b, 2);
        assert_eq!(a, b, "reset processor matches a fresh one");

        // Disabling and re-enabling must not resume stale state.
        eq.process_interleaved(&mut buf, 2);
        assert!(eq.states.iter().flatten().any(|s| s.z1 != 0.0));
        eq.update_config(
            48000,
            EqConfig {
                enabled: false,
                ..other.clone()
            },
        );
        eq.update_config(48000, other.clone());
        assert!(
            eq.states
                .iter()
                .flatten()
                .all(|s| s.z1 == 0.0 && s.z2 == 0.0),
            "re-enabling from bypass must clear stale state"
        );

        // A band leaving the active set drops its frozen delay line so re-entry starts clean.
        eq.process_interleaved(&mut buf, 2);
        let charged = eq.state_for_band(0, 0);
        assert!(charged.z1 != 0.0 || charged.z2 != 0.0);
        let mut muted_low = other.clone();
        muted_low.gains_db[0] = 0.0;
        eq.update_config(48000, muted_low.clone());
        let cleared = eq.state_for_band(0, 0);
        assert!(
            cleared.z1 == 0.0 && cleared.z2 == 0.0,
            "deactivating a band clears its state"
        );
        eq.process_interleaved(&mut buf, 2);
        eq.update_config(48000, other.clone());
        let reentered = eq.state_for_band(0, 0);
        assert!(
            reentered.z1 == 0.0 && reentered.z2 == 0.0,
            "band re-entry must start from a clean state"
        );
        assert!(
            (1..EQ_BANDS).any(|band| {
                let state = eq.state_for_band(0, band);
                state.z1 != 0.0 || state.z2 != 0.0
            }),
            "unaffected bands keep their state"
        );
    }

    #[test]
    fn test_eq_non_finite_input_does_not_poison_state() {
        let boosted = EqConfig {
            enabled: true,
            gains_db: [6.0; EQ_BANDS],
        };
        let mut eq = EqProcessor::new(44100, boosted);
        let mut poisoned = [f32::NAN, f32::INFINITY, 0.25, -0.25];
        eq.process_interleaved(&mut poisoned, 2);
        assert!(poisoned.iter().all(|s| s.is_finite()));
        let mut later = [0.2_f32; 64];
        eq.process_interleaved(&mut later, 2);
        assert!(later.iter().all(|s| s.is_finite() && *s != 0.0));
    }
}
