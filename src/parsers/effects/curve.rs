//! The keyed curves effect files drive over a lifetime, in each of the forms they are written in.

use serde_json::Value;

/// How a key leaves for the next one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ease {
    Linear,
    Smooth,
    Flat,
    Step,
    /// Slopes, in value per unit of time, into and out of the key.
    Slopes(f32, f32),
}

impl Ease {
    fn named(name: &str, left: f32, right: f32) -> Self {
        match name.trim_matches('"').to_ascii_lowercase().as_str() {
            "linear" => Ease::Linear,
            "flat" => Ease::Flat,
            "constant" | "step" => Ease::Step,
            "custom" | "customsmooth" => Ease::Slopes(left, right),
            _ => Ease::Smooth,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    pub time: f32,
    pub value: f32,
    pub ease: Ease,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Curve {
    pub keys: Vec<Key>,
    /// How far each particle's value may stray either side of the curve.
    pub variance: f32,
}

fn number(v: &Value, key: &str) -> Option<f32> {
    v.get(key).and_then(Value::as_f64).map(|n| n as f32)
}

impl Curve {
    pub fn constant(value: f32) -> Self {
        Self { keys: vec![Key { time: 0.0, value, ease: Ease::Linear }], variance: 0.0 }
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// `{"points": [{"time", "value", "type" | "mode"}], "variance"}`, or the same under `"A"`.
    pub fn from_json(v: &Value) -> Option<Self> {
        let v = v.get("A").filter(|a| a.is_object()).unwrap_or(v);
        let points = v.get("points")?.as_array()?;
        let keys: Vec<Key> = points
            .iter()
            .filter_map(|p| {
                let name = p.get("type").or_else(|| p.get("mode")).and_then(Value::as_str).unwrap_or("Linear");
                let dt = number(p, "dt");
                let left = number(p, "left_dt").or(dt).unwrap_or(0.0);
                let right = number(p, "right_dt").or(dt).unwrap_or(0.0);
                Some(Key { time: number(p, "time")?, value: number(p, "value")?, ease: Ease::named(name, left, right) })
            })
            .collect();
        (!keys.is_empty()).then(|| Self { keys, variance: number(v, "variance").unwrap_or(0.0) })
    }

    /// The words after a key in a `.pet` or `.trl` block: `count (time value Ease)*` in a trail,
    /// `width count (time value… "Ease")*` in a particle emitter, or a plain number.
    /// `channel` picks the value when a key holds several (a colour's red, green, blue, alpha).
    pub fn from_words(words: &[&str], channel: usize) -> Option<Self> {
        let nums: Vec<Option<f32>> = words.iter().map(|w| w.trim_matches('"').parse::<f32>().ok()).collect();
        let count = |i: usize| nums.get(i).copied().flatten().filter(|n| n.fract() == 0.0 && *n >= 0.0).map(|n| n as usize);
        let keyed = |width: usize, from: usize, n: usize| -> Option<Self> {
            let stride = width + 2;
            if channel >= width || words.len() != from + n * stride {
                return None;
            }
            let keys: Option<Vec<Key>> = (0..n)
                .map(|k| {
                    let at = from + k * stride;
                    if nums[at + 1 + width].is_some() {
                        return None;
                    }
                    Some(Key { time: nums[at]?, value: nums[at + 1 + channel]?, ease: Ease::named(words[at + 1 + width], 0.0, 0.0) })
                })
                .collect();
            keys.filter(|k| !k.is_empty()).map(|keys| Self { keys, variance: 0.0 })
        };
        if let Some(n) = count(0) {
            if let Some(curve) = keyed(1, 1, n) {
                return Some(curve);
            }
            if let Some(m) = count(1) {
                if let Some(curve) = keyed(n, 2, m) {
                    return Some(curve);
                }
            }
        }
        let all: Option<Vec<f32>> = nums.iter().copied().collect();
        match all.as_deref() {
            Some([value]) => Some(Self::constant(*value)),
            Some(values) if values.len() >= 2 => {
                let last = (values.len() - 1) as f32;
                Some(Self { keys: values.iter().enumerate().map(|(i, v)| Key { time: i as f32 / last, value: *v, ease: Ease::Linear }).collect(), variance: 0.0 })
            }
            _ => None,
        }
    }

    fn slope_between(&self, a: usize, b: usize) -> f32 {
        let (ka, kb) = (&self.keys[a], &self.keys[b]);
        let span = kb.time - ka.time;
        if span.abs() < 1e-6 {
            0.0
        } else {
            (kb.value - ka.value) / span
        }
    }

    /// The slope at key `i`, leaving it when `out` and arriving otherwise.
    fn slope(&self, i: usize, out: bool) -> f32 {
        let last = self.keys.len() - 1;
        match self.keys[i].ease {
            Ease::Flat | Ease::Step => 0.0,
            Ease::Slopes(left, right) => {
                if out {
                    right
                } else {
                    left
                }
            }
            Ease::Linear => {
                if out {
                    self.slope_between(i, (i + 1).min(last))
                } else {
                    self.slope_between(i.saturating_sub(1), i)
                }
            }
            Ease::Smooth => self.slope_between(i.saturating_sub(1), (i + 1).min(last)),
        }
    }

    /// The value at `t`, held flat before the first key and after the last.
    pub fn at(&self, t: f32) -> f32 {
        let Some(first) = self.keys.first() else { return 0.0 };
        if self.keys.len() == 1 || t <= first.time {
            return first.value;
        }
        let last = self.keys.len() - 1;
        if t >= self.keys[last].time {
            return self.keys[last].value;
        }
        let i = self.keys.windows(2).position(|w| t < w[1].time).unwrap_or(last - 1);
        let (a, b) = (&self.keys[i], &self.keys[i + 1]);
        let span = b.time - a.time;
        if span <= 1e-6 || a.ease == Ease::Step {
            return a.value;
        }
        let s = (t - a.time) / span;
        if a.ease == Ease::Linear && b.ease == Ease::Linear {
            return a.value + (b.value - a.value) * s;
        }
        let (m0, m1) = (self.slope(i, true) * span, self.slope(i + 1, false) * span);
        let (s2, s3) = (s * s, s * s * s);
        (2.0 * s3 - 3.0 * s2 + 1.0) * a.value + (s3 - 2.0 * s2 + s) * m0 + (-2.0 * s3 + 3.0 * s2) * b.value + (s3 - s2) * m1
    }

    /// The value at `t` for one particle, whose `luck` in `[-1, 1]` says where in the variance it falls.
    pub fn varied(&self, t: f32, luck: f32) -> f32 {
        self.at(t) + self.variance * luck
    }

    pub fn max(&self) -> f32 {
        self.keys.iter().map(|k| k.value).fold(f32::MIN, f32::max) + self.variance
    }
}

/// A colour curve kept as one curve per channel: red, green, blue and alpha.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ColourCurve(pub [Curve; 4]);

impl ColourCurve {
    /// `{"R": curve, "G": …, "B": …, "A": …}`; a missing channel stays at 1.
    pub fn from_json(v: &Value) -> Option<Self> {
        let channel = |k: &str| v.get(k).and_then(Curve::from_json);
        let found = ["R", "G", "B", "A"].map(channel);
        found.iter().any(Option::is_some).then(|| Self(found.map(|c| c.unwrap_or_else(|| Curve::constant(1.0)))))
    }

    pub fn at(&self, t: f32) -> [f32; 4] {
        std::array::from_fn(|i| self.0[i].at(t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> Vec<&str> {
        s.split_whitespace().collect()
    }

    #[test]
    fn trail_and_emitter_forms_read_the_same_keys() {
        let trail = Curve::from_words(&words("2 0 6 Smooth 1 6 Smooth"), 0).unwrap();
        assert_eq!(trail.keys.len(), 2);
        assert!((trail.at(0.5) - 6.0).abs() < 1e-5);
        let emitter = Curve::from_words(&words(r#"1 3 0 0 "Linear" 0.155462 3.63636 "Smooth" 1 0 "Linear""#), 0).unwrap();
        assert_eq!(emitter.keys.len(), 3);
        assert!((emitter.at(0.155462) - 3.63636).abs() < 1e-4);
        let colour = r#"4 3 0 5 3.41889 2.25543 1 "Linear" 0.144231 1 0.130435 0 1 "Linear" 1 1 0 0 1 "Linear""#;
        assert!((Curve::from_words(&words(colour), 1).unwrap().at(0.0) - 3.41889).abs() < 1e-4);
        assert!((Curve::from_words(&words(colour), 3).unwrap().at(1.0) - 1.0).abs() < 1e-4);
        assert_eq!(Curve::from_words(&words("0.45"), 0), Some(Curve::constant(0.45)));
    }

    #[test]
    fn linear_keys_meet_in_a_line_and_flat_keys_ease() {
        let line = Curve { keys: vec![Key { time: 0.0, value: 0.0, ease: Ease::Linear }, Key { time: 1.0, value: 2.0, ease: Ease::Linear }], variance: 0.0 };
        assert!((line.at(0.25) - 0.5).abs() < 1e-6);
        let eased = Curve { keys: vec![Key { time: 0.0, value: 0.0, ease: Ease::Flat }, Key { time: 1.0, value: 1.0, ease: Ease::Flat }], variance: 0.0 };
        assert!(eased.at(0.1) < 0.1 && (eased.at(0.5) - 0.5).abs() < 1e-6);
        assert_eq!(line.at(-1.0), 0.0);
        assert_eq!(line.at(3.0), 2.0);
    }

    #[test]
    fn json_curves_read_points_under_either_name() {
        let v: Value = serde_json::from_str(r#"{"A":{"points":[{"time":0.0,"type":"Linear","value":1.0},{"time":1.0,"mode":"Linear","value":0.0}],"variance":0.5}}"#).unwrap();
        let c = Curve::from_json(&v).unwrap();
        assert!((c.at(0.5) - 0.5).abs() < 1e-6);
        assert_eq!(c.variance, 0.5);
        let rgb: Value = serde_json::from_str(r#"{"R":{"points":[{"time":0.0,"type":"Linear","value":0.2}]},"B":{"points":[{"time":0.0,"type":"Linear","value":0.7}]}}"#).unwrap();
        assert_eq!(ColourCurve::from_json(&rgb).unwrap().at(0.3), [0.2, 1.0, 0.7, 1.0]);
    }
}
