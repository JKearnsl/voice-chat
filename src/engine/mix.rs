//! Microphone resampling and spatial gains for voice sources.

/// Converts any rate to 48 kHz, for the microphone.
pub struct Resampler {
    rate: u32,
    phase: f64,
    prev: f32,
}

impl Resampler {
    pub fn new(rate: u32) -> Self {
        Self {
            rate,
            phase: 0.0,
            prev: 0.0,
        }
    }

    pub fn push(&mut self, sample: f32, out: &mut impl Extend<f32>) {
        if self.rate == crate::opus::SAMPLE_RATE {
            out.extend([sample]);
            return;
        }
        let step = f64::from(self.rate) / f64::from(crate::opus::SAMPLE_RATE);
        while self.phase < 1.0 {
            let t = self.phase as f32;
            out.extend([self.prev + (sample - self.prev) * t]);
            self.phase += step;
        }
        self.phase -= 1.0;
        self.prev = sample;
    }
}

/// Where the player hears from: the eyes and the way they look.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Listener {
    pub eye: [f64; 3],
    /// Degrees; 0 faces south (+Z), 90 west.
    pub yaw: f32,
}

pub fn attenuation(distance: f32, max_distance: f32) -> Option<f32> {
    (distance <= max_distance + 1.0)
        .then(|| (1.0 - distance / max_distance.max(0.001)).clamp(0.0, 1.0))
}

/// Left and right gains for a voice at `at`, heard up to `max_distance`:
/// none past it, full at the listener, linear between, and panned with equal
/// power by the side it comes from. None when out of reach.
pub fn spatial(listener: &Listener, at: [f64; 3], max_distance: f32) -> Option<[f32; 2]> {
    let d = [
        at[0] - listener.eye[0],
        at[1] - listener.eye[1],
        at[2] - listener.eye[2],
    ];
    let distance = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() as f32;
    let gain = attenuation(distance, max_distance)?;
    let yaw = listener.yaw.to_radians();
    // Facing south, the right hand points west (-X).
    let right = [-yaw.cos() as f64, -yaw.sin() as f64];
    let flat = (d[0] * d[0] + d[2] * d[2]).sqrt();
    let pan = if flat < 1e-6 {
        0.0
    } else {
        ((d[0] * right[0] + d[2] * right[1]) / flat) as f32
    };
    // A source straight ahead sounds as loud as one heard without panning.
    let angle = (pan.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
    let norm = std::f32::consts::SQRT_2;
    Some([gain * angle.cos() * norm, gain * angle.sin() * norm])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_fades_linearly_and_pans_by_side() {
        let l = Listener {
            eye: [0.0, 64.0, 0.0],
            yaw: 0.0,
        };
        let ahead = spatial(&l, [0.0, 64.0, 24.0], 48.0).unwrap();
        assert!((ahead[0] - 0.5).abs() < 1e-4 && (ahead[1] - 0.5).abs() < 1e-4);
        // Facing south, west (-X) is on the right.
        let west = spatial(&l, [-10.0, 64.0, 0.0], 48.0).unwrap();
        assert!(west[1] > 0.9 && west[0] < 1e-3);
        assert!(spatial(&l, [0.0, 64.0, 60.0], 48.0).is_none());
        let close = spatial(&l, [0.0, 64.0, 0.0], 48.0).unwrap();
        assert!((close[0] - 1.0).abs() < 1e-4);
    }

    #[test]
    fn resamples_to_48k() {
        let mut r = Resampler::new(44_100);
        let mut out = Vec::new();
        for _ in 0..44_100 {
            r.push(0.1, &mut out);
        }
        assert!((out.len() as i64 - 48_000).abs() <= 2, "{}", out.len());
    }
}
