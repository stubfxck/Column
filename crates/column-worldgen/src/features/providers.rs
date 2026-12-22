//! Поставщики значений для фич: целые числа и высоты (`IntProvider`, `HeightProvider`).

use serde_json::Value;

use crate::data::Result;
use crate::random::Random;
use crate::surface::resolve_anchor;

/// Мир по вертикали: нужен якорям высоты (`WorldGenerationContext`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Vertical {
    pub min_y: i32,
    pub height: i32,
}

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a Value> {
    v.get(name).ok_or_else(|| format!("нет поля {name}"))
}

fn int_field(v: &Value, name: &str) -> Result<i32> {
    field(v, name)?
        .as_i64()
        .map(|n| n as i32)
        .ok_or_else(|| format!("{name}: ожидалось целое"))
}

fn kind(v: &Value) -> Result<&str> {
    let t = v
        .get("type")
        .and_then(Value::as_str)
        .ok_or("нет поля type")?;
    Ok(t.strip_prefix("minecraft:").unwrap_or(t))
}

fn randint<R: Random>(random: &mut R, min: i32, max_inclusive: i32) -> i32 {
    random
        .next_int_bounded(max_inclusive.wrapping_sub(min).wrapping_add(1))
        .wrapping_add(min)
}

/// `Mth.nextInt`: при `min >= max` ГСЧ не трогается.
pub fn next_int<R: Random>(random: &mut R, min: i32, max_inclusive: i32) -> i32 {
    if min >= max_inclusive {
        min
    } else {
        random.next_int_bounded(max_inclusive - min + 1) + min
    }
}

#[derive(Debug, Clone)]
pub enum IntProvider {
    Constant(i32),
    Uniform(i32, i32),
    BiasedToBottom(i32, i32),
    Clamped {
        source: Box<IntProvider>,
        min: i32,
        max: i32,
    },
    ClampedNormal {
        mean: f32,
        deviation: f32,
        min: i32,
        max: i32,
    },
    Trapezoid {
        min: i32,
        max: i32,
        plateau: i32,
    },
    Weighted {
        items: Vec<(IntProvider, i32)>,
        total: i32,
    },
}

impl IntProvider {
    pub fn parse(v: &Value) -> Result<Self> {
        if let Some(n) = v.as_i64() {
            return Ok(Self::Constant(n as i32));
        }
        Ok(match kind(v)? {
            "constant" => Self::Constant(int_field(v, "value")?),
            "uniform" => Self::Uniform(
                int_field(v, "min_inclusive")?,
                int_field(v, "max_inclusive")?,
            ),
            "biased_to_bottom" => Self::BiasedToBottom(
                int_field(v, "min_inclusive")?,
                int_field(v, "max_inclusive")?,
            ),
            "clamped" => Self::Clamped {
                source: Box::new(Self::parse(field(v, "source")?)?),
                min: int_field(v, "min_inclusive")?,
                max: int_field(v, "max_inclusive")?,
            },
            "clamped_normal" => Self::ClampedNormal {
                mean: field(v, "mean")?.as_f64().ok_or("mean")? as f32,
                deviation: field(v, "deviation")?.as_f64().ok_or("deviation")? as f32,
                min: int_field(v, "min_inclusive")?,
                max: int_field(v, "max_inclusive")?,
            },
            "trapezoid" => Self::Trapezoid {
                min: int_field(v, "min")?,
                max: int_field(v, "max")?,
                plateau: int_field(v, "plateau")?,
            },
            "weighted_list" => {
                let list = field(v, "distribution")?
                    .as_array()
                    .ok_or("distribution: ожидался список")?;
                let mut items = Vec::new();
                let mut total = 0;
                for e in list {
                    let weight = int_field(e, "weight")?;
                    total += weight;
                    items.push((Self::parse(field(e, "data")?)?, weight));
                }
                Self::Weighted { items, total }
            }
            other => return Err(format!("int provider {other} не поддержан")),
        })
    }

    /// `getMinValue` для видов, которым оно нужно.
    pub fn min_value(&self) -> i32 {
        match self {
            Self::Constant(c) => *c,
            Self::Uniform(min, _) | Self::BiasedToBottom(min, _) => *min,
            Self::Clamped { min, .. } | Self::ClampedNormal { min, .. } => *min,
            _ => panic!("min_value не определен"),
        }
    }

    pub fn max_value(&self) -> i32 {
        match self {
            Self::Constant(c) => *c,
            Self::Uniform(_, max) | Self::BiasedToBottom(_, max) => *max,
            Self::Clamped { max, .. } | Self::ClampedNormal { max, .. } => *max,
            _ => panic!("max_value не определен"),
        }
    }

    pub fn sample<R: Random>(&self, random: &mut R) -> i32 {
        match self {
            Self::Constant(c) => *c,
            Self::Uniform(min, max) => randint(random, *min, *max),
            Self::BiasedToBottom(min, max) => {
                let inner = random.next_int_bounded(max - min + 1) + 1;
                min + random.next_int_bounded(inner)
            }
            Self::Clamped { source, min, max } => source.sample(random).clamp(*min, *max),
            Self::ClampedNormal {
                mean,
                deviation,
                min,
                max,
            } => {
                let n = mean + random.next_gaussian() as f32 * deviation;
                (n.clamp(*min as f32, *max as f32)) as i32
            }
            Self::Trapezoid { min, max, plateau } => {
                if *plateau == 0 && *max == -*min {
                    return random.next_int_bounded(max + 1) - random.next_int_bounded(max + 1);
                }
                let range = max - min;
                if *plateau == range {
                    return randint(random, *min, *max);
                }
                let plateau_start = (range - plateau) / 2;
                let plateau_end = range - plateau_start;
                let a = randint(random, 0, plateau_end);
                let b = randint(random, 0, plateau_start);
                min + a + b
            }
            Self::Weighted { items, total } => {
                let mut selection = random.next_int_bounded(*total);
                for (item, weight) in items {
                    selection -= weight;
                    if selection < 0 {
                        return item.sample(random);
                    }
                }
                unreachable!("выбор вне суммы весов")
            }
        }
    }
}

/// `FloatProvider`: постоянное, равномерное и ограниченное нормальное распределения.
#[derive(Debug, Clone)]
pub enum FloatProvider {
    Constant(f32),
    Uniform(f32, f32),
    ClampedNormal {
        mean: f32,
        deviation: f32,
        min: f32,
        max: f32,
    },
}

impl FloatProvider {
    pub fn parse(v: &Value) -> Result<Self> {
        if let Some(n) = v.as_f64() {
            return Ok(Self::Constant(n as f32));
        }
        let num = |name: &str| -> Result<f32> {
            Ok(field(v, name)?.as_f64().ok_or_else(|| name.to_string())? as f32)
        };
        Ok(match kind(v)? {
            "constant" => Self::Constant(num("value")?),
            "uniform" => Self::Uniform(num("min_inclusive")?, num("max_exclusive")?),
            "clamped_normal" => Self::ClampedNormal {
                mean: num("mean")?,
                deviation: num("deviation")?,
                min: num("min")?,
                max: num("max")?,
            },
            other => return Err(format!("float provider {other} не поддержан")),
        })
    }

    pub fn sample<R: Random>(&self, random: &mut R) -> f32 {
        match self {
            Self::Constant(c) => *c,
            // `Mth.randomBetween`.
            Self::Uniform(min, max) => random.next_float() * (max - min) + min,
            Self::ClampedNormal {
                mean,
                deviation,
                min,
                max,
            } => {
                let n = mean + random.next_gaussian() as f32 * deviation;
                if n < *min { *min } else { n.min(*max) }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub enum HeightProvider {
    Constant(i32),
    Uniform(i32, i32),
    Trapezoid {
        min: i32,
        max: i32,
        plateau: i32,
    },
    BiasedToBottom {
        min: i32,
        max: i32,
        inner: i32,
    },
    VeryBiasedToBottom {
        min: i32,
        max: i32,
        inner: i32,
    },
    Weighted {
        items: Vec<(HeightProvider, i32)>,
        total: i32,
    },
}

impl HeightProvider {
    pub fn parse(v: &Value, vert: Vertical) -> Result<Self> {
        let anchor = |name: &str| resolve_anchor(field(v, name)?, vert.min_y, vert.height);
        if v.get("type").is_none() {
            return Ok(Self::Constant(resolve_anchor(v, vert.min_y, vert.height)?));
        }
        Ok(match kind(v)? {
            "constant" => Self::Constant(anchor("value")?),
            "uniform" => Self::Uniform(anchor("min_inclusive")?, anchor("max_inclusive")?),
            "trapezoid" => Self::Trapezoid {
                min: anchor("min_inclusive")?,
                max: anchor("max_inclusive")?,
                plateau: v.get("plateau").and_then(Value::as_i64).unwrap_or(0) as i32,
            },
            "biased_to_bottom" => Self::BiasedToBottom {
                min: anchor("min_inclusive")?,
                max: anchor("max_inclusive")?,
                inner: v.get("inner").and_then(Value::as_i64).unwrap_or(1) as i32,
            },
            "very_biased_to_bottom" => Self::VeryBiasedToBottom {
                min: anchor("min_inclusive")?,
                max: anchor("max_inclusive")?,
                inner: v.get("inner").and_then(Value::as_i64).unwrap_or(1) as i32,
            },
            "weighted_list" => {
                let list = field(v, "distribution")?
                    .as_array()
                    .ok_or("distribution: ожидался список")?;
                let mut items = Vec::new();
                let mut total = 0;
                for e in list {
                    let weight = int_field(e, "weight")?;
                    total += weight;
                    items.push((Self::parse(field(e, "data")?, vert)?, weight));
                }
                Self::Weighted { items, total }
            }
            other => return Err(format!("height provider {other} не поддержан")),
        })
    }

    pub fn sample<R: Random>(&self, random: &mut R) -> i32 {
        match self {
            Self::Constant(y) => *y,
            Self::Uniform(min, max) => {
                if min > max {
                    *min
                } else {
                    randint(random, *min, *max)
                }
            }
            Self::Trapezoid { min, max, plateau } => {
                if min > max {
                    return *min;
                }
                let range = max - min;
                if *plateau >= range {
                    return randint(random, *min, *max);
                }
                let plateau_start = (range - plateau) / 2;
                let plateau_end = range - plateau_start;
                let a = randint(random, 0, plateau_end);
                let b = randint(random, 0, plateau_start);
                min + a + b
            }
            Self::BiasedToBottom { min, max, inner } => {
                if max - min - inner < 0 {
                    return *min;
                }
                let limit = random.next_int_bounded(max - min - inner + 1);
                random.next_int_bounded(limit + inner) + min
            }
            Self::VeryBiasedToBottom { min, max, inner } => {
                if max - min - inner < 0 {
                    return *min;
                }
                let upper = next_int(random, min + inner, *max);
                let biased = next_int(random, *min, upper - 1);
                next_int(random, *min, biased - 1 + inner)
            }
            Self::Weighted { items, total } => {
                let mut selection = random.next_int_bounded(*total);
                for (item, weight) in items {
                    selection -= weight;
                    if selection < 0 {
                        return item.sample(random);
                    }
                }
                unreachable!("выбор вне суммы весов")
            }
        }
    }
}
