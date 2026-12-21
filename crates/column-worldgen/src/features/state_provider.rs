//! Поставщики состояний блоков (`BlockStateProvider`).

use serde_json::Value;

use super::FRandom;
use super::level::{BlockData, FeatureLevel};
use super::predicate::BlockPredicate;
use super::providers::IntProvider;
use crate::blocks::StateId;
use crate::data::Result;
use crate::noise::NormalNoise;
use crate::random::{LegacyRandom, Random, WorldgenRandom};

#[derive(Debug, Clone)]
pub struct NoiseParams {
    first_octave: i32,
    amplitudes: Vec<f64>,
}

impl NoiseParams {
    fn parse(v: &Value) -> Result<Self> {
        Ok(Self {
            first_octave: v
                .get("firstOctave")
                .and_then(Value::as_i64)
                .ok_or("нет firstOctave")? as i32,
            amplitudes: v
                .get("amplitudes")
                .and_then(Value::as_array)
                .ok_or("нет amplitudes")?
                .iter()
                .map(|a| a.as_f64().ok_or("amplitudes: не число"))
                .collect::<std::result::Result<_, _>>()?,
        })
    }

    fn noise(&self, seed: i64) -> NormalNoise {
        let mut random = WorldgenRandom::new(LegacyRandom::new(seed));
        NormalNoise::create(&mut random, self.first_octave, &self.amplitudes)
    }
}

pub struct NoiseBase {
    noise: NormalNoise,
    scale: f64,
}

impl std::fmt::Debug for NoiseBase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "NoiseBase(scale={})", self.scale)
    }
}

impl NoiseBase {
    fn parse(v: &Value) -> Result<(Self, i64, NoiseParams)> {
        let seed = v.get("seed").and_then(Value::as_i64).ok_or("нет seed")?;
        let params = NoiseParams::parse(v.get("noise").ok_or("нет noise")?)?;
        let scale = v.get("scale").and_then(Value::as_f64).ok_or("нет scale")? as f32 as f64;
        Ok((
            Self {
                noise: params.noise(seed),
                scale,
            },
            seed,
            params,
        ))
    }

    fn value(&self, x: i32, y: i32, z: i32, scale: f64) -> f64 {
        self.noise
            .get_value(x as f64 * scale, y as f64 * scale, z as f64 * scale)
    }
}

fn pick_noise_state(states: &[StateId], noise_value: f64) -> StateId {
    let placement = ((1.0 + noise_value) / 2.0).clamp(0.0, 0.9999);
    states[(placement * states.len() as f64) as usize]
}

#[derive(Debug)]
pub enum StateProvider {
    Simple(StateId),
    Weighted {
        entries: Vec<(StateId, i32)>,
        total: i32,
    },
    RandomizedInt {
        source: Box<StateProvider>,
        property: String,
        values: IntProvider,
    },
    Rotated(StateId),
    RuleBased {
        fallback: Option<Box<StateProvider>>,
        rules: Vec<(BlockPredicate, StateProvider)>,
    },
    Noise {
        base: NoiseBase,
        states: Vec<StateId>,
    },
    NoiseThreshold {
        base: NoiseBase,
        threshold: f64,
        high_chance: f32,
        default: StateId,
        low: Vec<StateId>,
        high: Vec<StateId>,
    },
    DualNoise {
        base: NoiseBase,
        slow: NoiseBase,
        variety: (i32, i32),
        states: Vec<StateId>,
    },
}

fn state_list(data: &BlockData, v: &Value, key: &str) -> Result<Vec<StateId>> {
    v.get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("нет {key}"))?
        .iter()
        .map(|s| data.state_json(s))
        .collect()
}

impl StateProvider {
    pub fn parse(data: &BlockData, v: &Value) -> Result<Self> {
        let t = v
            .get("type")
            .and_then(Value::as_str)
            .ok_or("поставщик без type")?;
        let t = t.strip_prefix("minecraft:").unwrap_or(t);
        Ok(match t {
            "simple_state_provider" => {
                Self::Simple(data.state_json(v.get("state").ok_or("нет state")?)?)
            }
            "weighted_state_provider" => {
                let mut entries = Vec::new();
                let mut total = 0;
                for e in v
                    .get("entries")
                    .and_then(Value::as_array)
                    .ok_or("нет entries")?
                {
                    let w = e
                        .get("weight")
                        .and_then(Value::as_i64)
                        .ok_or("нет weight")? as i32;
                    total += w;
                    entries.push((data.state_json(e.get("data").ok_or("нет data")?)?, w));
                }
                if entries.is_empty() {
                    return Err("пустой weighted_state_provider".into());
                }
                Self::Weighted { entries, total }
            }
            "randomized_int_state_provider" => Self::RandomizedInt {
                source: Box::new(Self::parse(data, v.get("source").ok_or("нет source")?)?),
                property: v
                    .get("property")
                    .and_then(Value::as_str)
                    .ok_or("нет property")?
                    .to_string(),
                values: IntProvider::parse(v.get("values").ok_or("нет values")?)?,
            },
            "rotated_block_provider" => {
                Self::Rotated(data.state_json(v.get("state").ok_or("нет state")?)?)
            }
            "rule_based_state_provider" => {
                let fallback = match v.get("fallback") {
                    Some(f) => Some(Box::new(Self::parse(data, f)?)),
                    None => None,
                };
                let mut rules = Vec::new();
                for r in v
                    .get("rules")
                    .and_then(Value::as_array)
                    .ok_or("нет rules")?
                {
                    rules.push((
                        BlockPredicate::parse(data, r.get("if_true").ok_or("нет if_true")?)?,
                        Self::parse(data, r.get("then").ok_or("нет then")?)?,
                    ));
                }
                Self::RuleBased { fallback, rules }
            }
            "noise_provider" => Self::Noise {
                base: NoiseBase::parse(v)?.0,
                states: state_list(data, v, "states")?,
            },
            "noise_threshold_provider" => Self::NoiseThreshold {
                base: NoiseBase::parse(v)?.0,
                threshold: v
                    .get("threshold")
                    .and_then(Value::as_f64)
                    .ok_or("нет threshold")? as f32 as f64,
                high_chance: v
                    .get("high_chance")
                    .and_then(Value::as_f64)
                    .ok_or("нет high_chance")? as f32,
                default: data.state_json(v.get("default_state").ok_or("нет default_state")?)?,
                low: state_list(data, v, "low_states")?,
                high: state_list(data, v, "high_states")?,
            },
            "dual_noise_provider" => {
                let (base, seed, _) = NoiseBase::parse(v)?;
                let slow_params = NoiseParams::parse(v.get("slow_noise").ok_or("нет slow_noise")?)?;
                let variety = v.get("variety").ok_or("нет variety")?;
                let (lo, hi) = match variety {
                    Value::Array(a) if a.len() == 2 => (
                        a[0].as_i64().ok_or("variety")? as i32,
                        a[1].as_i64().ok_or("variety")? as i32,
                    ),
                    _ => {
                        return Err("variety: ожидался диапазон [min, max]".into());
                    }
                };
                Self::DualNoise {
                    slow: NoiseBase {
                        noise: slow_params.noise(seed),
                        scale: v
                            .get("slow_scale")
                            .and_then(Value::as_f64)
                            .ok_or("нет slow_scale")? as f32 as f64,
                    },
                    base,
                    variety: (lo, hi),
                    states: state_list(data, v, "states")?,
                }
            }
            other => return Err(format!("поставщик {other} не поддержан")),
        })
    }

    /// Все состояния, которые поставщик может выдать (для проверки поддержки блоков).
    pub fn possible_states(&self, out: &mut Vec<StateId>) {
        match self {
            Self::Simple(s) | Self::Rotated(s) => out.push(*s),
            Self::Weighted { entries, .. } => out.extend(entries.iter().map(|e| e.0)),
            Self::RandomizedInt { source, .. } => source.possible_states(out),
            Self::RuleBased { fallback, rules } => {
                if let Some(f) = fallback {
                    f.possible_states(out);
                }
                for (_, p) in rules {
                    p.possible_states(out);
                }
            }
            Self::Noise { states, .. } | Self::DualNoise { states, .. } => {
                out.extend(states.iter().copied())
            }
            Self::NoiseThreshold {
                default, low, high, ..
            } => {
                out.push(*default);
                out.extend(low.iter().copied());
                out.extend(high.iter().copied());
            }
        }
    }

    /// `getOptionalState`: правила могут ничего не вернуть.
    pub fn get_optional(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        pos: (i32, i32, i32),
    ) -> Option<StateId> {
        match self {
            Self::RuleBased { fallback, rules } => {
                for (cond, then) in rules {
                    if cond.test(level, pos.0, pos.1, pos.2) {
                        return Some(then.get(level, random, pos));
                    }
                }
                fallback.as_ref().map(|f| f.get(level, random, pos))
            }
            _ => Some(self.get(level, random, pos)),
        }
    }

    /// `getState`.
    pub fn get(
        &self,
        level: &mut FeatureLevel,
        random: &mut FRandom,
        pos: (i32, i32, i32),
    ) -> StateId {
        match self {
            Self::Simple(s) => *s,
            Self::Weighted { entries, total } => {
                let mut selection = random.next_int_bounded(*total);
                for (state, weight) in entries {
                    selection -= weight;
                    if selection < 0 {
                        return *state;
                    }
                }
                unreachable!("выбор вне суммы весов")
            }
            Self::RandomizedInt {
                source,
                property,
                values,
            } => {
                let state = source.get(level, random, pos);
                let reg = &level.data.reg;
                if !reg.has_property(state, property) {
                    return state;
                }
                let v = values.sample(random);
                reg.with_property(state, property, &v.to_string())
                    .expect("значение свойства вне диапазона")
            }
            Self::Rotated(s) => {
                let axis = ["x", "y", "z"][random.next_int_bounded(3) as usize];
                level.data.reg.with_property(*s, "axis", axis).unwrap_or(*s)
            }
            Self::RuleBased { .. } => self
                .get_optional(level, random, pos)
                .unwrap_or_else(|| level.get(pos.0, pos.1, pos.2)),
            Self::Noise { base, states } => {
                pick_noise_state(states, base.value(pos.0, pos.1, pos.2, base.scale))
            }
            Self::NoiseThreshold {
                base,
                threshold,
                high_chance,
                default,
                low,
                high,
            } => {
                let local = base.value(pos.0, pos.1, pos.2, base.scale);
                if local < *threshold {
                    low[random.next_int_bounded(low.len() as i32) as usize]
                } else if random.next_float() < *high_chance {
                    high[random.next_int_bounded(high.len() as i32) as usize]
                } else {
                    *default
                }
            }
            Self::DualNoise {
                base,
                slow,
                variety,
                states,
            } => {
                let slow_value = |x: i32, y: i32, z: i32| slow.value(x, y, z, slow.scale);
                let variety_noise = slow_value(pos.0, pos.1, pos.2);
                let local = crate::jmath::clamped_map(
                    variety_noise,
                    -1.0,
                    1.0,
                    variety.0 as f64,
                    (variety.1 + 1) as f64,
                ) as i32;
                let mut possible = Vec::with_capacity(local.max(0) as usize);
                for i in 0..local {
                    let v = slow_value(
                        pos.0.wrapping_add(i.wrapping_mul(54545)),
                        pos.1,
                        pos.2.wrapping_add(i.wrapping_mul(34234)),
                    );
                    possible.push(pick_noise_state(states, v));
                }
                pick_noise_state(&possible, base.value(pos.0, pos.1, pos.2, base.scale))
            }
        }
    }
}
