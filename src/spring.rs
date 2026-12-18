/// Closed-form under-damped spring (ported from Lume's DockSpring).
/// Changing the target preserves velocity so hovers and drags retarget smoothly.
#[derive(Debug, Clone, Copy)]
pub struct DockSpring {
    pub value: f32,
    pub velocity: f32,
}

impl Default for DockSpring {
    fn default() -> Self {
        Self {
            value: 0.0,
            velocity: 0.0,
        }
    }
}

impl DockSpring {
    pub const fn new(value: f32) -> Self {
        Self {
            value,
            velocity: 0.0,
        }
    }

    /// Advances the spring by `dt` seconds. Returns `true` while still moving.
    pub fn step(&mut self, target: f32, dt: f32, omega: f32, zeta: f32, epsilon: f32) -> bool {
        if dt <= 0.0 {
            return (self.value - target).abs() > epsilon;
        }
        let dt = dt.min(0.05);
        let decay = zeta * omega;
        let freq = omega * (1.0 - zeta * zeta).sqrt();
        let disp = self.value - target;
        let atten = (-decay * dt).exp();
        let (sine, cosine) = (freq * dt).sin_cos();
        let v = self.velocity;

        self.value = target + atten * (disp * cosine + (v + decay * disp) * sine / freq);
        self.velocity =
            atten * (v * cosine - (decay * v + omega * omega * disp) * sine / freq);

        if (self.value - target).abs() <= epsilon && self.velocity.abs() <= epsilon * omega {
            self.value = target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }
}

pub const MAGNIFY_OMEGA: f32 = 24.0;
pub const MAGNIFY_ZETA: f32 = 0.68;
pub const SLIDE_OMEGA: f32 = 26.0;
pub const SLIDE_ZETA: f32 = 0.78;
