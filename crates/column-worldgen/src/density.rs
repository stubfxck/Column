//! Граф density functions и его вычисление в одной точке (`specs/density-functions.md`).
//!
//! Граф строится из JSON данных мира и не зависит от зерна. Шумы привязываются к
//! зерну отдельно (`Noises`). Здесь нет кэшей и интерполяции чанка: маркеры
//! (`interpolated`, `flat_cache` и т. п.) пропускают значение как есть, так же как
//! в ванили при вычислении вне `NoiseChunk`.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::data::{DataDir, Result, full_id};
use crate::jmath::{clamp, clamped_lerp, clamped_map, floor, max_f64, min_f64};
use crate::noise::{NormalNoise, PerlinNoise};
use crate::random::{LegacyRandom, PositionalRandom, Random, XoroshiroRandom};
use crate::spline::{Multipoint, Spline};

pub type NodeId = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MappedKind {
    Abs,
    Square,
    Cube,
    HalfNegative,
    QuarterNegative,
    Invert,
    Squeeze,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerKind {
    Interpolated,
    FlatCache,
    Cache2D,
    CacheOnce,
    CacheAllInCell,
    BlendDensity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShiftKind {
    Shift,
    ShiftA,
    ShiftB,
}

#[derive(Debug, Clone)]
pub enum Node {
    Constant(f64),
    Add(NodeId, NodeId),
    Mul(NodeId, NodeId),
    Min(NodeId, NodeId),
    Max(NodeId, NodeId),
    /// `input + arg` (сложение с константой).
    AddConst {
        input: NodeId,
        arg: f64,
    },
    /// `input * arg` (умножение на константу).
    MulConst {
        input: NodeId,
        arg: f64,
    },
    Mapped {
        kind: MappedKind,
        input: NodeId,
    },
    Clamp {
        input: NodeId,
        min: f64,
        max: f64,
    },
    YGradient {
        from_y: i32,
        to_y: i32,
        from_value: f64,
        to_value: f64,
    },
    Noise {
        noise: u32,
        xz_scale: f64,
        y_scale: f64,
    },
    Shift {
        kind: ShiftKind,
        noise: u32,
    },
    ShiftedNoise {
        shift_x: NodeId,
        shift_y: NodeId,
        shift_z: NodeId,
        xz_scale: f64,
        y_scale: f64,
        noise: u32,
    },
    RangeChoice {
        input: NodeId,
        min_inclusive: f64,
        max_exclusive: f64,
        in_range: NodeId,
        out_of_range: NodeId,
    },
    IntervalSelect {
        input: NodeId,
        thresholds: Vec<f64>,
        functions: Vec<NodeId>,
    },
    Spline(u32),
    FindTopSurface {
        density: NodeId,
        upper_bound: NodeId,
        lower_bound: i32,
        cell_height: i32,
    },
    Marker {
        kind: MarkerKind,
        wrapped: NodeId,
    },
    /// Ссылка на именованную функцию (`HolderHolder`).
    Reference(NodeId),
    BlendAlpha,
    BlendOffset,
    BlendedNoise(u32),
    EndIslands,
    Beardifier,
}

#[derive(Debug, Clone)]
pub struct NoiseDef {
    pub id: String,
    pub first_octave: i32,
    pub amplitudes: Vec<f64>,
    pub max_value: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct BlendedDef {
    pub xz_scale: f64,
    pub y_scale: f64,
    pub xz_factor: f64,
    pub y_factor: f64,
    pub smear_scale_multiplier: f64,
    pub max_value: f64,
}

/// Корни `noise_router`.
#[derive(Debug, Clone, Copy)]
pub struct Router {
    pub barrier: NodeId,
    pub fluid_level_floodedness: NodeId,
    pub fluid_level_spread: NodeId,
    pub lava: NodeId,
    pub temperature: NodeId,
    pub vegetation: NodeId,
    pub continents: NodeId,
    pub erosion: NodeId,
    pub depth: NodeId,
    pub ridges: NodeId,
    pub preliminary_surface_level: NodeId,
    pub final_density: NodeId,
    pub vein_toggle: NodeId,
    pub vein_ridged: NodeId,
    pub vein_gap: NodeId,
}

#[derive(Debug, Clone)]
pub struct Graph {
    nodes: Vec<Node>,
    min: Vec<f64>,
    max: Vec<f64>,
    noises: Vec<NoiseDef>,
    blended: Vec<BlendedDef>,
    splines: Vec<Spline>,
    /// Значение узла не зависит от `y` (для общего кэша колонки).
    y_free: Vec<bool>,
    /// Значение узла в точке стоит запомнить: он дорогой или общий для корней.
    memoize: Vec<bool>,
}

impl Graph {
    pub fn min_value(&self, id: NodeId) -> f64 {
        self.min[id as usize]
    }

    pub fn max_value(&self, id: NodeId) -> f64 {
        self.max[id as usize]
    }

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id as usize]
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn noise_defs(&self) -> &[NoiseDef] {
        &self.noises
    }
}

// ---------------------------------------------------------------------------
// Построение графа
// ---------------------------------------------------------------------------

pub struct Builder<'a> {
    data: &'a DataDir,
    g: Graph,
    by_name: HashMap<String, NodeId>,
    noise_by_name: HashMap<String, u32>,
    resolving: HashSet<String>,
}

fn field<'v>(v: &'v Value, key: &str) -> Result<&'v Value> {
    v.get(key).ok_or_else(|| format!("нет поля `{key}`"))
}

fn num(v: &Value, key: &str) -> Result<f64> {
    field(v, key)?
        .as_f64()
        .ok_or_else(|| format!("поле `{key}` не число"))
}

fn int(v: &Value, key: &str) -> Result<i32> {
    field(v, key)?
        .as_i64()
        .and_then(|i| i32::try_from(i).ok())
        .ok_or_else(|| format!("поле `{key}` не целое"))
}

impl<'a> Builder<'a> {
    pub fn new(data: &'a DataDir) -> Self {
        Self {
            data,
            g: Graph {
                nodes: Vec::new(),
                min: Vec::new(),
                max: Vec::new(),
                noises: Vec::new(),
                blended: Vec::new(),
                splines: Vec::new(),
                y_free: Vec::new(),
                memoize: Vec::new(),
            },
            by_name: HashMap::new(),
            noise_by_name: HashMap::new(),
            resolving: HashSet::new(),
        }
    }

    pub fn finish(mut self) -> Graph {
        // Дочерние узлы всегда создаются раньше родителя, поэтому хватает одного прохода.
        let mut y_free = Vec::with_capacity(self.g.nodes.len());
        let mut memoize = Vec::with_capacity(self.g.nodes.len());
        for (i, node) in self.g.nodes.iter().enumerate() {
            let children = self.g.children(i as NodeId);
            let kids_free = children
                .iter()
                .all(|&c| (c as usize) < i && y_free[c as usize]);
            let own_free = match node {
                Node::Constant(_) | Node::BlendAlpha | Node::BlendOffset => true,
                Node::Noise { y_scale, .. } => *y_scale == 0.0,
                Node::Shift { kind, .. } => !matches!(kind, ShiftKind::Shift),
                Node::ShiftedNoise { y_scale, .. } => *y_scale == 0.0,
                Node::YGradient { .. }
                | Node::FindTopSurface { .. }
                | Node::BlendedNoise(_)
                | Node::EndIslands
                | Node::Beardifier => false,
                _ => true,
            };
            y_free.push(own_free && kids_free);
            memoize.push(matches!(
                node,
                Node::Noise { .. }
                    | Node::Shift { .. }
                    | Node::ShiftedNoise { .. }
                    | Node::Spline(_)
                    | Node::BlendedNoise(_)
                    | Node::Reference(_)
            ));
        }
        self.g.y_free = y_free;
        self.g.memoize = memoize;
        self.g
    }

    fn push(&mut self, node: Node, min: f64, max: f64) -> NodeId {
        self.g.nodes.push(node);
        self.g.min.push(min);
        self.g.max.push(max);
        (self.g.nodes.len() - 1) as NodeId
    }

    fn bounds(&self, id: NodeId) -> (f64, f64) {
        (self.g.min[id as usize], self.g.max[id as usize])
    }

    fn constant_value(&self, id: NodeId) -> Option<f64> {
        match self.g.nodes[id as usize] {
            Node::Constant(c) => Some(c),
            _ => None,
        }
    }

    /// Функция из значения JSON: число, ссылка на именованную или встроенное описание.
    pub fn function(&mut self, v: &Value) -> Result<NodeId> {
        match v {
            Value::Number(n) => {
                let c = n.as_f64().ok_or("число вне диапазона")?;
                Ok(self.push(Node::Constant(c), c, c))
            }
            Value::String(name) => self.reference(name),
            Value::Object(_) => self.typed(v),
            _ => Err(format!("не density function: {v}")),
        }
    }

    /// Именованная функция реестра; один узел на имя.
    pub fn reference(&mut self, name: &str) -> Result<NodeId> {
        let name = full_id(name);
        if let Some(&id) = self.by_name.get(&name) {
            return Ok(id);
        }
        if !self.resolving.insert(name.clone()) {
            return Err(format!("цикл в density function {name}"));
        }
        let json = self.data.worldgen("density_function", &name)?;
        let inner = self.function(&json).map_err(|e| format!("{name}: {e}"))?;
        self.resolving.remove(&name);
        let (min, max) = self.bounds(inner);
        let id = self.push(Node::Reference(inner), min, max);
        self.by_name.insert(name, id);
        Ok(id)
    }

    fn noise_ref(&mut self, v: &Value) -> Result<u32> {
        let name = v
            .as_str()
            .ok_or("шум должен быть ссылкой на запись noise")?;
        let name = full_id(name);
        if let Some(&i) = self.noise_by_name.get(&name) {
            return Ok(i);
        }
        let def = read_noise_def(self.data, &name)?;
        let i = self.g.noises.len() as u32;
        self.g.noises.push(def);
        self.noise_by_name.insert(name, i);
        Ok(i)
    }

    fn two_arg(&mut self, kind: &str, a: NodeId, b: NodeId) -> NodeId {
        let (min1, max1) = self.bounds(a);
        let (min2, max2) = self.bounds(b);
        if kind == "add" || kind == "mul" {
            // Если один из аргументов — встроенная константа, узел превращается в
            // «операция с числом» (сначала проверяется первый аргумент).
            let folded = match (self.constant_value(a), self.constant_value(b)) {
                (Some(c), _) => Some((b, c)),
                (None, Some(c)) => Some((a, c)),
                _ => None,
            };
            if let Some((input, arg)) = folded {
                let (min, max) = self.bounds(input);
                return if kind == "add" {
                    self.push(Node::AddConst { input, arg }, min + arg, max + arg)
                } else if arg >= 0.0 {
                    self.push(Node::MulConst { input, arg }, min * arg, max * arg)
                } else {
                    self.push(Node::MulConst { input, arg }, max * arg, min * arg)
                };
            }
        }
        match kind {
            "add" => self.push(Node::Add(a, b), min1 + min2, max1 + max2),
            "mul" => {
                let lo = if min1 > 0.0 && min2 > 0.0 {
                    min1 * min2
                } else if max1 < 0.0 && max2 < 0.0 {
                    max1 * max2
                } else {
                    min_f64(min1 * max2, max1 * min2)
                };
                let hi = if min1 > 0.0 && min2 > 0.0 {
                    max1 * max2
                } else if max1 < 0.0 && max2 < 0.0 {
                    min1 * min2
                } else {
                    max_f64(min1 * min2, max1 * max2)
                };
                self.push(Node::Mul(a, b), lo, hi)
            }
            "min" => self.push(Node::Min(a, b), min_f64(min1, min2), min_f64(max1, max2)),
            _ => self.push(Node::Max(a, b), max_f64(min1, min2), max_f64(max1, max2)),
        }
    }

    fn mapped(&mut self, kind: MappedKind, input: NodeId) -> NodeId {
        let (min, max) = self.bounds(input);
        let min_image = map_value(kind, min);
        let max_image = map_value(kind, max);
        let (lo, hi) = match kind {
            MappedKind::Invert => {
                if min < 0.0 && max > 0.0 {
                    (f64::NEG_INFINITY, f64::INFINITY)
                } else {
                    (max_image, min_image)
                }
            }
            MappedKind::Abs | MappedKind::Square => {
                (max_f64(0.0, min), max_f64(min_image, max_image))
            }
            _ => (min_image, max_image),
        };
        self.push(Node::Mapped { kind, input }, lo, hi)
    }

    fn typed(&mut self, v: &Value) -> Result<NodeId> {
        let ty = field(v, "type")?.as_str().ok_or("type не строка")?;
        let ty = ty.strip_prefix("minecraft:").unwrap_or(ty);
        match ty {
            "add" | "mul" | "min" | "max" => {
                let a = self.function(field(v, "argument1")?)?;
                let b = self.function(field(v, "argument2")?)?;
                Ok(self.two_arg(ty, a, b))
            }
            "abs" | "square" | "cube" | "half_negative" | "quarter_negative" | "invert"
            | "squeeze" => {
                let kind = match ty {
                    "abs" => MappedKind::Abs,
                    "square" => MappedKind::Square,
                    "cube" => MappedKind::Cube,
                    "half_negative" => MappedKind::HalfNegative,
                    "quarter_negative" => MappedKind::QuarterNegative,
                    "invert" => MappedKind::Invert,
                    _ => MappedKind::Squeeze,
                };
                let input = self.function(field(v, "argument")?)?;
                Ok(self.mapped(kind, input))
            }
            "clamp" => {
                let input = self.function(field(v, "input")?)?;
                let (min, max) = (num(v, "min")?, num(v, "max")?);
                Ok(self.push(Node::Clamp { input, min, max }, min, max))
            }
            "constant" => {
                let c = num(v, "argument")?;
                Ok(self.push(Node::Constant(c), c, c))
            }
            "y_clamped_gradient" => {
                let (from_y, to_y) = (int(v, "from_y")?, int(v, "to_y")?);
                let (from_value, to_value) = (num(v, "from_value")?, num(v, "to_value")?);
                Ok(self.push(
                    Node::YGradient {
                        from_y,
                        to_y,
                        from_value,
                        to_value,
                    },
                    min_f64(from_value, to_value),
                    max_f64(from_value, to_value),
                ))
            }
            "noise" => {
                let noise = self.noise_ref(field(v, "noise")?)?;
                let max = self.g.noises[noise as usize].max_value;
                Ok(self.push(
                    Node::Noise {
                        noise,
                        xz_scale: num(v, "xz_scale")?,
                        y_scale: num(v, "y_scale")?,
                    },
                    -max,
                    max,
                ))
            }
            "shift" | "shift_a" | "shift_b" => {
                let kind = match ty {
                    "shift" => ShiftKind::Shift,
                    "shift_a" => ShiftKind::ShiftA,
                    _ => ShiftKind::ShiftB,
                };
                let noise = self.noise_ref(field(v, "argument")?)?;
                let max = self.g.noises[noise as usize].max_value * 4.0;
                Ok(self.push(Node::Shift { kind, noise }, -max, max))
            }
            "shifted_noise" => {
                let shift_x = self.function(field(v, "shift_x")?)?;
                let shift_y = self.function(field(v, "shift_y")?)?;
                let shift_z = self.function(field(v, "shift_z")?)?;
                let noise = self.noise_ref(field(v, "noise")?)?;
                let max = self.g.noises[noise as usize].max_value;
                Ok(self.push(
                    Node::ShiftedNoise {
                        shift_x,
                        shift_y,
                        shift_z,
                        xz_scale: num(v, "xz_scale")?,
                        y_scale: num(v, "y_scale")?,
                        noise,
                    },
                    -max,
                    max,
                ))
            }
            "range_choice" => {
                let input = self.function(field(v, "input")?)?;
                let in_range = self.function(field(v, "when_in_range")?)?;
                let out_of_range = self.function(field(v, "when_out_of_range")?)?;
                let (a_min, a_max) = self.bounds(in_range);
                let (b_min, b_max) = self.bounds(out_of_range);
                Ok(self.push(
                    Node::RangeChoice {
                        input,
                        min_inclusive: num(v, "min_inclusive")?,
                        max_exclusive: num(v, "max_exclusive")?,
                        in_range,
                        out_of_range,
                    },
                    min_f64(a_min, b_min),
                    max_f64(a_max, b_max),
                ))
            }
            "interval_select" => {
                let input = self.function(field(v, "input")?)?;
                let thresholds = field(v, "thresholds")?
                    .as_array()
                    .ok_or("thresholds не массив")?
                    .iter()
                    .map(|t| t.as_f64().ok_or("порог не число"))
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                let functions = field(v, "functions")?
                    .as_array()
                    .ok_or("functions не массив")?
                    .iter()
                    .map(|f| self.function(f))
                    .collect::<Result<Vec<_>>>()?;
                if functions.len() < 2 || thresholds.len() != functions.len() - 1 {
                    return Err(
                        "interval_select: число порогов должно быть на 1 меньше числа функций"
                            .into(),
                    );
                }
                let mut min = f64::MAX;
                let mut max = -f64::MAX;
                for &f in &functions {
                    let (lo, hi) = self.bounds(f);
                    min = min_f64(lo, min);
                    max = max_f64(hi, max);
                }
                Ok(self.push(
                    Node::IntervalSelect {
                        input,
                        thresholds,
                        functions,
                    },
                    min,
                    max,
                ))
            }
            "find_top_surface" => {
                let density = self.function(field(v, "density")?)?;
                let upper_bound = self.function(field(v, "upper_bound")?)?;
                let lower_bound = int(v, "lower_bound")?;
                let cell_height = int(v, "cell_height")?;
                let (_, upper_max) = self.bounds(upper_bound);
                Ok(self.push(
                    Node::FindTopSurface {
                        density,
                        upper_bound,
                        lower_bound,
                        cell_height,
                    },
                    lower_bound as f64,
                    max_f64(lower_bound as f64, upper_max),
                ))
            }
            "spline" => {
                let spline = self.spline(field(v, "spline")?)?;
                let (min, max) = (spline.min_value() as f64, spline.max_value() as f64);
                self.g.splines.push(spline);
                Ok(self.push(Node::Spline((self.g.splines.len() - 1) as u32), min, max))
            }
            "interpolated" | "flat_cache" | "cache_2d" | "cache_once" | "cache_all_in_cell"
            | "blend_density" => {
                let kind = match ty {
                    "interpolated" => MarkerKind::Interpolated,
                    "flat_cache" => MarkerKind::FlatCache,
                    "cache_2d" => MarkerKind::Cache2D,
                    "cache_once" => MarkerKind::CacheOnce,
                    "cache_all_in_cell" => MarkerKind::CacheAllInCell,
                    _ => MarkerKind::BlendDensity,
                };
                let wrapped = self.function(field(v, "argument")?)?;
                let (min, max) = if kind == MarkerKind::BlendDensity {
                    (f64::NEG_INFINITY, f64::INFINITY)
                } else {
                    self.bounds(wrapped)
                };
                Ok(self.push(Node::Marker { kind, wrapped }, min, max))
            }
            "blend_alpha" => Ok(self.push(Node::BlendAlpha, 1.0, 1.0)),
            "blend_offset" => Ok(self.push(Node::BlendOffset, 0.0, 0.0)),
            "beardifier" => Ok(self.push(Node::Beardifier, 0.0, 0.0)),
            "end_islands" => Ok(self.push(Node::EndIslands, -0.84375, 0.5625)),
            "old_blended_noise" => {
                let xz_scale = num(v, "xz_scale")?;
                let y_scale = num(v, "y_scale")?;
                let y_multiplier = 684.412 * y_scale;
                let max_value = PerlinNoise::max_broken_value_of(&[1.0; 16], y_multiplier);
                let def = BlendedDef {
                    xz_scale,
                    y_scale,
                    xz_factor: num(v, "xz_factor")?,
                    y_factor: num(v, "y_factor")?,
                    smear_scale_multiplier: num(v, "smear_scale_multiplier")?,
                    max_value,
                };
                self.g.blended.push(def);
                Ok(self.push(
                    Node::BlendedNoise((self.g.blended.len() - 1) as u32),
                    -max_value,
                    max_value,
                ))
            }
            other => Err(format!("неизвестный тип density function: {other}")),
        }
    }

    fn spline(&mut self, v: &Value) -> Result<Spline> {
        if let Some(n) = v.as_f64() {
            return Ok(Spline::Constant(n as f32));
        }
        let coordinate = self.function(field(v, "coordinate")?)?;
        let (min, max) = self.bounds(coordinate);
        let mut locations = Vec::new();
        let mut values = Vec::new();
        let mut derivatives = Vec::new();
        for p in field(v, "points")?.as_array().ok_or("points не массив")? {
            locations.push(num(p, "location")? as f32);
            derivatives.push(num(p, "derivative")? as f32);
            values.push(self.spline(field(p, "value")?)?);
        }
        let m = Multipoint::new(
            coordinate,
            min as f32,
            max as f32,
            locations,
            values,
            derivatives,
        )?;
        Ok(Spline::Multipoint(Box::new(m)))
    }

    /// Строит корни `noise_router` из записи `noise_settings`.
    pub fn router(&mut self, settings: &Value) -> Result<Router> {
        let r = field(settings, "noise_router")?;
        let mut get = |key: &str| -> Result<NodeId> { self.function(field(r, key)?) };
        Ok(Router {
            barrier: get("barrier")?,
            fluid_level_floodedness: get("fluid_level_floodedness")?,
            fluid_level_spread: get("fluid_level_spread")?,
            lava: get("lava")?,
            temperature: get("temperature")?,
            vegetation: get("vegetation")?,
            continents: get("continents")?,
            erosion: get("erosion")?,
            depth: get("depth")?,
            ridges: get("ridges")?,
            preliminary_surface_level: get("preliminary_surface_level")?,
            final_density: get("final_density")?,
            vein_toggle: get("vein_toggle")?,
            vein_ridged: get("vein_ridged")?,
            vein_gap: get("vein_gap")?,
        })
    }
}

fn map_value(kind: MappedKind, x: f64) -> f64 {
    match kind {
        MappedKind::Abs => x.abs(),
        MappedKind::Square => x * x,
        MappedKind::Cube => x * x * x,
        MappedKind::HalfNegative => {
            if x > 0.0 {
                x
            } else {
                x * 0.5
            }
        }
        MappedKind::QuarterNegative => {
            if x > 0.0 {
                x
            } else {
                x * 0.25
            }
        }
        MappedKind::Invert => 1.0 / x,
        MappedKind::Squeeze => {
            let c = clamp(x, -1.0, 1.0);
            c / 2.0 - c * c * c / 24.0
        }
    }
}

// ---------------------------------------------------------------------------
// Шумы, привязанные к зерну
// ---------------------------------------------------------------------------

/// Старый смешанный шум рельефа (`old_blended_noise`).
pub struct BlendedNoise {
    min_limit: PerlinNoise,
    max_limit: PerlinNoise,
    main: PerlinNoise,
    def: BlendedDef,
    xz_multiplier: f64,
    y_multiplier: f64,
}

impl BlendedNoise {
    fn new<R: Random>(random: &mut R, def: BlendedDef) -> Self {
        let min_limit = PerlinNoise::create_legacy_blended(random, 16);
        let max_limit = PerlinNoise::create_legacy_blended(random, 16);
        let main = PerlinNoise::create_legacy_blended(random, 8);
        Self {
            min_limit,
            max_limit,
            main,
            def,
            xz_multiplier: 684.412 * def.xz_scale,
            y_multiplier: 684.412 * def.y_scale,
        }
    }

    fn compute(&self, x: i32, y: i32, z: i32) -> f64 {
        use crate::noise::wrap;
        let limit_x = x as f64 * self.xz_multiplier;
        let limit_y = y as f64 * self.y_multiplier;
        let limit_z = z as f64 * self.xz_multiplier;
        let main_x = limit_x / self.def.xz_factor;
        let main_y = limit_y / self.def.y_factor;
        let main_z = limit_z / self.def.xz_factor;
        let limit_smear = self.y_multiplier * self.def.smear_scale_multiplier;
        let main_smear = limit_smear / self.def.y_factor;
        let mut blend_min = 0.0;
        let mut blend_max = 0.0;
        let mut main_value = 0.0;
        let mut pow = 1.0;
        for i in 0..8 {
            if let Some(noise) = self.main.octave_noise(i) {
                main_value += noise.noise_scaled(
                    wrap(main_x * pow),
                    wrap(main_y * pow),
                    wrap(main_z * pow),
                    main_smear * pow,
                    main_y * pow,
                ) / pow;
            }
            pow /= 2.0;
        }
        let factor = (main_value / 10.0 + 1.0) / 2.0;
        let is_max = factor >= 1.0;
        let is_min = factor <= 0.0;
        pow = 1.0;
        for i in 0..16 {
            let wx = wrap(limit_x * pow);
            let wy = wrap(limit_y * pow);
            let wz = wrap(limit_z * pow);
            let y_scale_pow = limit_smear * pow;
            if !is_max {
                if let Some(noise) = self.min_limit.octave_noise(i) {
                    blend_min += noise.noise_scaled(wx, wy, wz, y_scale_pow, limit_y * pow) / pow;
                }
            }
            if !is_min {
                if let Some(noise) = self.max_limit.octave_noise(i) {
                    blend_max += noise.noise_scaled(wx, wy, wz, y_scale_pow, limit_y * pow) / pow;
                }
            }
            pow /= 2.0;
        }
        clamped_lerp(factor, blend_min / 512.0, blend_max / 512.0) / 128.0
    }
}

/// `mth.sqrt(float)`: корень в double, результат во float.
fn sqrt_f(v: f32) -> f32 {
    (v as f64).sqrt() as f32
}

/// `EndIslandDensityFunction.getHeightValue`: вся арифметика во float, как в ванили.
fn end_height_value(noise: &crate::simplex::SimplexNoise, section_x: i32, section_z: i32) -> f32 {
    let chunk_x = section_x / 2;
    let chunk_z = section_z / 2;
    let sub_x = section_x % 2;
    let sub_z = section_z % 2;
    let mut doffs = 100.0f32 - sqrt_f((section_x * section_x + section_z * section_z) as f32) * 8.0;
    doffs = doffs.clamp(-100.0, 80.0);
    for xo in -12i32..=12 {
        for zo in -12i32..=12 {
            let total_x = (chunk_x + xo) as i64;
            let total_z = (chunk_z + zo) as i64;
            if total_x * total_x + total_z * total_z > 4096
                && noise.value2(total_x as f64, total_z as f64) < -0.9f32 as f64
            {
                let island_size =
                    ((total_x as f32).abs() * 3439.0 + (total_z as f32).abs() * 147.0) % 13.0 + 9.0;
                let xd = (sub_x - xo * 2) as f32;
                let zd = (sub_z - zo * 2) as f32;
                let new_doffs =
                    (100.0f32 - sqrt_f(xd * xd + zd * zd) * island_size).clamp(-100.0, 80.0);
                doffs = doffs.max(new_doffs);
            }
        }
    }
    doffs
}

/// Значение `end_islands` в блоковой точке.
fn end_islands_value(noise: &crate::simplex::SimplexNoise, x: i32, z: i32) -> f64 {
    (end_height_value(noise, x / 8, z / 8) as f64 - 8.0) / 128.0
}

/// Все шумы мира для одного зерна.
pub struct Noises {
    pub(crate) normal: Vec<NormalNoise>,
    pub(crate) blended: Vec<BlendedNoise>,
    /// Шум островов Энда (`EndIslandDensityFunction`), если он есть в графе.
    pub(crate) end_islands: Option<crate::simplex::SimplexNoise>,
}

impl Noises {
    /// `legacy` — `legacy_random_source` из настроек шума (Нижний мир, Энд).
    pub fn new(graph: &Graph, seed: i64, legacy: bool) -> Result<Self> {
        let mut normal = Vec::with_capacity(graph.noises.len());
        let mut blended = Vec::with_capacity(graph.blended.len());
        // Шумы биомов Нижнего мира инициализируются по-старому из зерна и зерна + 1 (RandomState).
        let legacy_nether = |id: &str| match id {
            "minecraft:nether/temperature" => Some(0),
            "minecraft:nether/vegetation" => Some(1),
            _ => None,
        };
        if legacy {
            let root = LegacyRandom::new(seed).fork_positional();
            for def in &graph.noises {
                if let Some(offset) = legacy_nether(&def.id) {
                    normal.push(NormalNoise::create_legacy_nether(
                        &mut LegacyRandom::new(seed.wrapping_add(offset)),
                        def.first_octave,
                        &def.amplitudes,
                    ));
                    continue;
                }
                normal.push(NormalNoise::create(
                    &mut root.named(&def.id),
                    def.first_octave,
                    &def.amplitudes,
                ));
            }
            for def in &graph.blended {
                blended.push(BlendedNoise::new(&mut LegacyRandom::new(seed), *def));
            }
        } else {
            let root = XoroshiroRandom::new(seed).fork_positional();
            for def in &graph.noises {
                if let Some(offset) = legacy_nether(&def.id) {
                    normal.push(NormalNoise::create_legacy_nether(
                        &mut LegacyRandom::new(seed.wrapping_add(offset)),
                        def.first_octave,
                        &def.amplitudes,
                    ));
                    continue;
                }
                normal.push(NormalNoise::create(
                    &mut root.named(&def.id),
                    def.first_octave,
                    &def.amplitudes,
                ));
            }
            for def in &graph.blended {
                blended.push(BlendedNoise::new(
                    &mut root.named("minecraft:terrain"),
                    *def,
                ));
            }
        }
        let end_islands = graph
            .nodes
            .iter()
            .any(|n| matches!(n, Node::EndIslands))
            .then(|| {
                let mut random = LegacyRandom::new(seed);
                random.consume_count(17292);
                crate::simplex::SimplexNoise::new(&mut random)
            });
        Ok(Self {
            normal,
            blended,
            end_islands,
        })
    }
}

// ---------------------------------------------------------------------------
// Вычисление
// ---------------------------------------------------------------------------

/// Контекст вычисления: точка и признак «это контекст самого NoiseChunk».
/// В ванили кэши и интерполяторы ведут себя по-разному для контекста чанка и
/// для отдельной точки (`SinglePointContext`).
#[derive(Clone, Copy, Debug)]
pub struct Cx {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub chunk: bool,
}

impl Cx {
    pub fn point(x: i32, y: i32, z: i32) -> Self {
        Self {
            x,
            y,
            z,
            chunk: false,
        }
    }
}

/// Окружение вычисления: шумы и поведение маркеров (кэшей/интерполяции).
pub trait Env {
    /// Окружение запоминает значения узлов в точке (`recall`/`remember`).
    const MEMO: bool = false;

    fn noises(&self) -> &Noises;

    fn recall(&mut self, _id: NodeId, _y_free: bool, _cx: &Cx) -> Option<f64> {
        None
    }

    fn remember(&mut self, _id: NodeId, _y_free: bool, _cx: &Cx, _value: f64) {}
    /// Значение маркера `kind` (узел `id` оборачивает `wrapped`).
    fn marker(
        &mut self,
        graph: &Graph,
        id: NodeId,
        kind: MarkerKind,
        wrapped: NodeId,
        cx: Cx,
    ) -> f64;
}

/// Окружение отдельной точки: маркеры не меняют значение.
struct PointEnv<'a>(&'a Noises);

impl Env for PointEnv<'_> {
    fn noises(&self) -> &Noises {
        self.0
    }

    fn marker(
        &mut self,
        graph: &Graph,
        _id: NodeId,
        _kind: MarkerKind,
        wrapped: NodeId,
        cx: Cx,
    ) -> f64 {
        graph.eval(self, wrapped, cx)
    }
}

/// Память значений узлов для выборок в точках одной колонки: общие подвыражения считаются один раз,
/// а не зависящие от `y` — один раз на колонку (`x`, `z`).
pub struct PointMemo {
    values: Vec<f64>,
    stamp_point: Vec<u32>,
    stamp_column: Vec<u32>,
    epoch_point: u32,
    epoch_column: u32,
    point: Option<(i32, i32, i32)>,
}

impl PointMemo {
    /// Переход к точке: память точки сбрасывается, память колонки — при смене `(x, z)`.
    pub fn advance(&mut self, x: i32, y: i32, z: i32) {
        let cur = (x, y, z);
        if self.point != Some(cur) {
            if self.point.is_none_or(|(px, _, pz)| (px, pz) != (x, z)) {
                self.epoch_column = self.epoch_column.wrapping_add(1);
            }
            self.epoch_point = self.epoch_point.wrapping_add(1);
            self.point = Some(cur);
        }
    }

    pub fn recall(&self, id: NodeId, y_free: bool) -> Option<f64> {
        let i = id as usize;
        if y_free {
            (self.stamp_column[i] == self.epoch_column).then(|| self.values[i * 2 + 1])
        } else {
            (self.stamp_point[i] == self.epoch_point).then(|| self.values[i * 2])
        }
    }

    pub fn remember(&mut self, id: NodeId, y_free: bool, value: f64) {
        let i = id as usize;
        if y_free {
            self.stamp_column[i] = self.epoch_column;
            self.values[i * 2 + 1] = value;
        } else {
            self.stamp_point[i] = self.epoch_point;
            self.values[i * 2] = value;
        }
    }

    pub fn new(graph: &Graph) -> Self {
        let n = graph.len();
        Self {
            values: vec![0.0; n * 2],
            stamp_point: vec![0; n],
            stamp_column: vec![0; n],
            epoch_point: 0,
            epoch_column: 0,
            point: None,
        }
    }
}

struct MemoEnv<'a> {
    noises: &'a Noises,
    memo: &'a mut PointMemo,
    cur: (i32, i32, i32),
}

impl Env for MemoEnv<'_> {
    const MEMO: bool = true;

    fn noises(&self) -> &Noises {
        self.noises
    }

    fn recall(&mut self, id: NodeId, y_free: bool, cx: &Cx) -> Option<f64> {
        // Вычисления в других точках (FindTopSurface) память обходят.
        if (cx.x, cx.y, cx.z) != self.cur {
            return None;
        }
        let i = id as usize;
        if y_free {
            (self.memo.stamp_column[i] == self.memo.epoch_column)
                .then(|| self.memo.values[i * 2 + 1])
        } else {
            (self.memo.stamp_point[i] == self.memo.epoch_point).then(|| self.memo.values[i * 2])
        }
    }

    fn remember(&mut self, id: NodeId, y_free: bool, cx: &Cx, value: f64) {
        if (cx.x, cx.y, cx.z) != self.cur {
            return;
        }
        let i = id as usize;
        if y_free {
            self.memo.stamp_column[i] = self.memo.epoch_column;
            self.memo.values[i * 2 + 1] = value;
        } else {
            self.memo.stamp_point[i] = self.memo.epoch_point;
            self.memo.values[i * 2] = value;
        }
    }

    fn marker(
        &mut self,
        graph: &Graph,
        _id: NodeId,
        _kind: MarkerKind,
        wrapped: NodeId,
        cx: Cx,
    ) -> f64 {
        graph.eval(self, wrapped, cx)
    }
}

impl Graph {
    /// Как `compute`, но с памятью узлов между вызовами для близких точек.
    pub fn compute_memo(
        &self,
        noises: &Noises,
        memo: &mut PointMemo,
        id: NodeId,
        x: i32,
        y: i32,
        z: i32,
    ) -> f64 {
        let cur = (x, y, z);
        if memo.point != Some(cur) {
            if memo.point.is_none_or(|(px, _, pz)| (px, pz) != (x, z)) {
                memo.epoch_column = memo.epoch_column.wrapping_add(1);
            }
            memo.epoch_point = memo.epoch_point.wrapping_add(1);
            memo.point = Some(cur);
        }
        self.eval(&mut MemoEnv { noises, memo, cur }, id, Cx::point(x, y, z))
    }
}

impl Graph {
    /// Значение узла в точке (аналог `compute(SinglePointContext)`).
    pub fn compute(&self, noises: &Noises, id: NodeId, x: i32, y: i32, z: i32) -> f64 {
        self.eval(&mut PointEnv(noises), id, Cx::point(x, y, z))
    }

    /// Границы значения узла во всех точках ячейки: `hull` даёт их для интерполируемых маркеров
    /// (трилинейная интерполяция лежит между углами ячейки), дальше интервальная арифметика. Узел
    /// без правила, в том числе кэш по колонке (его значение берётся из другой точки), границ не
    /// имеет: `(-∞, +∞)`. Концы считаются в `f64`, поэтому проверять их надо с допуском.
    pub fn interval(&self, id: NodeId, hull: &dyn Fn(NodeId) -> Option<(f64, f64)>) -> (f64, f64) {
        const UNKNOWN: (f64, f64) = (f64::NEG_INFINITY, f64::INFINITY);
        // `0 * ∞` даёт `NaN`: такой конец означает «ничего не известно».
        let checked = |v: (f64, f64)| {
            if v.0.is_nan() || v.1.is_nan() {
                UNKNOWN
            } else {
                v
            }
        };
        let rec = |n: NodeId| self.interval(n, hull);
        let span = |v: &[f64]| {
            if v.iter().any(|x| x.is_nan()) {
                return UNKNOWN;
            }
            (
                v.iter().copied().fold(f64::INFINITY, f64::min),
                v.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            )
        };
        match &self.nodes[id as usize] {
            Node::Constant(c) => (*c, *c),
            Node::Add(a, b) => {
                let (a, b) = (rec(*a), rec(*b));
                checked((a.0 + b.0, a.1 + b.1))
            }
            Node::Mul(a, b) => {
                let (a, b) = (rec(*a), rec(*b));
                span(&[a.0 * b.0, a.0 * b.1, a.1 * b.0, a.1 * b.1])
            }
            Node::Min(a, b) => {
                let (a, b) = (rec(*a), rec(*b));
                (a.0.min(b.0), a.1.min(b.1))
            }
            Node::Max(a, b) => {
                let (a, b) = (rec(*a), rec(*b));
                (a.0.max(b.0), a.1.max(b.1))
            }
            Node::AddConst { input, arg } => {
                let a = rec(*input);
                checked((a.0 + arg, a.1 + arg))
            }
            Node::MulConst { input, arg } => {
                let a = rec(*input);
                span(&[a.0 * arg, a.1 * arg])
            }
            Node::Mapped { kind, input } => {
                let a = rec(*input);
                let (f0, f1) = (map_value(*kind, a.0), map_value(*kind, a.1));
                match kind {
                    MappedKind::Cube
                    | MappedKind::HalfNegative
                    | MappedKind::QuarterNegative
                    | MappedKind::Squeeze => (f0, f1),
                    MappedKind::Abs | MappedKind::Square => {
                        if a.0 >= 0.0 {
                            (f0, f1)
                        } else if a.1 <= 0.0 {
                            (f1, f0)
                        } else {
                            (0.0, f0.max(f1))
                        }
                    }
                    MappedKind::Invert => UNKNOWN,
                }
            }
            Node::Clamp { input, min, max } => {
                let a = rec(*input);
                (clamp(a.0, *min, *max), clamp(a.1, *min, *max))
            }
            Node::RangeChoice {
                input,
                min_inclusive,
                max_exclusive,
                in_range,
                out_of_range,
            } => {
                let a = rec(*input);
                if a.0 >= *min_inclusive && a.1 < *max_exclusive {
                    rec(*in_range)
                } else if a.1 < *min_inclusive || a.0 >= *max_exclusive {
                    rec(*out_of_range)
                } else {
                    let (x, y) = (rec(*in_range), rec(*out_of_range));
                    (x.0.min(y.0), x.1.max(y.1))
                }
            }
            Node::Marker { kind, wrapped } => match kind {
                MarkerKind::Interpolated => hull(id).unwrap_or_else(|| rec(*wrapped)),
                MarkerKind::CacheOnce | MarkerKind::CacheAllInCell | MarkerKind::BlendDensity => {
                    rec(*wrapped)
                }
                MarkerKind::FlatCache | MarkerKind::Cache2D => UNKNOWN,
            },
            Node::Reference(inner) => rec(*inner),
            _ => UNKNOWN,
        }
    }

    /// Константы и ссылки (около трети всех вызовов) разбираются на месте, без входа в большую
    /// функцию с тяжёлым прологом; значения те же.
    #[inline(always)]
    pub fn eval<E: Env>(&self, env: &mut E, mut id: NodeId, cx: Cx) -> f64 {
        loop {
            match &self.nodes[id as usize] {
                Node::Constant(c) => return *c,
                Node::Reference(inner) => id = *inner,
                _ => return self.eval_full(env, id, cx),
            }
        }
    }

    #[inline(never)]
    fn eval_full<E: Env>(&self, env: &mut E, id: NodeId, cx: Cx) -> f64 {
        if E::MEMO && self.memoize[id as usize] {
            let y_free = self.y_free[id as usize];
            if let Some(v) = env.recall(id, y_free, &cx) {
                return v;
            }
            let v = self.eval_node(env, id, cx);
            env.remember(id, y_free, &cx, v);
            return v;
        }
        self.eval_node(env, id, cx)
    }

    #[inline(always)]
    fn eval_node<E: Env>(&self, env: &mut E, id: NodeId, cx: Cx) -> f64 {
        let Cx { x, y, z, .. } = cx;
        match &self.nodes[id as usize] {
            Node::Constant(c) => *c,
            Node::Add(a, b) => {
                let v1 = self.eval(env, *a, cx);
                v1 + self.eval(env, *b, cx)
            }
            Node::Mul(a, b) => {
                let v1 = self.eval(env, *a, cx);
                if v1 == 0.0 {
                    0.0
                } else {
                    v1 * self.eval(env, *b, cx)
                }
            }
            Node::Min(a, b) => {
                let v1 = self.eval(env, *a, cx);
                if v1 < self.min[*b as usize] {
                    v1
                } else {
                    min_f64(v1, self.eval(env, *b, cx))
                }
            }
            Node::Max(a, b) => {
                let v1 = self.eval(env, *a, cx);
                if v1 > self.max[*b as usize] {
                    v1
                } else {
                    max_f64(v1, self.eval(env, *b, cx))
                }
            }
            Node::AddConst { input, arg } => self.eval(env, *input, cx) + arg,
            Node::MulConst { input, arg } => self.eval(env, *input, cx) * arg,
            Node::Mapped { kind, input } => map_value(*kind, self.eval(env, *input, cx)),
            Node::Clamp { input, min, max } => clamp(self.eval(env, *input, cx), *min, *max),
            Node::YGradient {
                from_y,
                to_y,
                from_value,
                to_value,
            } => clamped_map(
                y as f64,
                *from_y as f64,
                *to_y as f64,
                *from_value,
                *to_value,
            ),
            Node::Noise {
                noise,
                xz_scale,
                y_scale,
            } => env.noises().normal[*noise as usize].get_value(
                x as f64 * xz_scale,
                y as f64 * y_scale,
                z as f64 * xz_scale,
            ),
            Node::Shift { kind, noise } => {
                let (lx, ly, lz) = match kind {
                    ShiftKind::Shift => (x as f64, y as f64, z as f64),
                    ShiftKind::ShiftA => (x as f64, 0.0, z as f64),
                    ShiftKind::ShiftB => (z as f64, x as f64, 0.0),
                };
                env.noises().normal[*noise as usize].get_value(lx * 0.25, ly * 0.25, lz * 0.25)
                    * 4.0
            }
            Node::ShiftedNoise {
                shift_x,
                shift_y,
                shift_z,
                xz_scale,
                y_scale,
                noise,
            } => {
                let sx = x as f64 * xz_scale + self.eval(env, *shift_x, cx);
                let sy = y as f64 * y_scale + self.eval(env, *shift_y, cx);
                let sz = z as f64 * xz_scale + self.eval(env, *shift_z, cx);
                env.noises().normal[*noise as usize].get_value(sx, sy, sz)
            }
            Node::RangeChoice {
                input,
                min_inclusive,
                max_exclusive,
                in_range,
                out_of_range,
            } => {
                let v = self.eval(env, *input, cx);
                if v >= *min_inclusive && v < *max_exclusive {
                    self.eval(env, *in_range, cx)
                } else {
                    self.eval(env, *out_of_range, cx)
                }
            }
            Node::IntervalSelect {
                input,
                thresholds,
                functions,
            } => {
                let v = self.eval(env, *input, cx);
                for (i, t) in thresholds.iter().enumerate() {
                    if v < *t {
                        return self.eval(env, functions[i], cx);
                    }
                }
                self.eval(env, *functions.last().unwrap(), cx)
            }
            Node::Spline(i) => {
                let mut coord = |c: NodeId| self.eval(env, c, cx) as f32;
                self.splines[*i as usize].sample(&mut coord) as f64
            }
            Node::FindTopSurface {
                density,
                upper_bound,
                lower_bound,
                cell_height,
            } => {
                let top = floor(self.eval(env, *upper_bound, cx) / *cell_height as f64)
                    .wrapping_mul(*cell_height);
                if top <= *lower_bound {
                    return *lower_bound as f64;
                }
                let mut by = top;
                while by >= *lower_bound {
                    if self.eval(env, *density, Cx::point(x, by, z)) > 0.0 {
                        return by as f64;
                    }
                    by -= *cell_height;
                }
                *lower_bound as f64
            }
            Node::Marker { kind, wrapped } => env.marker(self, id, *kind, *wrapped, cx),
            Node::Reference(inner) => self.eval(env, *inner, cx),
            Node::BlendAlpha => 1.0,
            Node::BlendOffset => 0.0,
            Node::Beardifier => 0.0,
            Node::BlendedNoise(i) => env.noises().blended[*i as usize].compute(x, y, z),
            Node::EndIslands => end_islands_value(
                env.noises()
                    .end_islands
                    .as_ref()
                    .expect("шум островов Энда"),
                x,
                z,
            ),
        }
    }
}

impl Graph {
    /// Прямые дочерние узлы (аргументы).
    pub fn children(&self, id: NodeId) -> Vec<NodeId> {
        match &self.nodes[id as usize] {
            Node::Constant(_)
            | Node::YGradient { .. }
            | Node::Noise { .. }
            | Node::Shift { .. }
            | Node::BlendAlpha
            | Node::BlendOffset
            | Node::BlendedNoise(_)
            | Node::EndIslands
            | Node::Beardifier => Vec::new(),
            Node::Add(a, b) | Node::Mul(a, b) | Node::Min(a, b) | Node::Max(a, b) => vec![*a, *b],
            Node::AddConst { input, .. }
            | Node::MulConst { input, .. }
            | Node::Mapped { input, .. }
            | Node::Clamp { input, .. } => vec![*input],
            Node::ShiftedNoise {
                shift_x,
                shift_y,
                shift_z,
                ..
            } => vec![*shift_x, *shift_y, *shift_z],
            Node::RangeChoice {
                input,
                in_range,
                out_of_range,
                ..
            } => vec![*input, *in_range, *out_of_range],
            Node::IntervalSelect {
                input, functions, ..
            } => {
                let mut v = vec![*input];
                v.extend_from_slice(functions);
                v
            }
            Node::Spline(i) => {
                let mut v = Vec::new();
                self.splines[*i as usize].coordinates(&mut v);
                v
            }
            Node::FindTopSurface {
                density,
                upper_bound,
                ..
            } => vec![*density, *upper_bound],
            Node::Marker { wrapped, .. } => vec![*wrapped],
            Node::Reference(inner) => vec![*inner],
        }
    }
}

/// Описание шума из записи `worldgen/noise/<name>.json`.
pub fn read_noise_def(data: &DataDir, name: &str) -> Result<NoiseDef> {
    let name = full_id(name);
    let json = data.worldgen("noise", &name)?;
    let first_octave = int(&json, "firstOctave")?;
    let amplitudes = field(&json, "amplitudes")?
        .as_array()
        .ok_or("amplitudes не массив")?
        .iter()
        .map(|a| a.as_f64().ok_or("амплитуда не число"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let max_value = NormalNoise::max_value_of(&amplitudes);
    Ok(NoiseDef {
        id: name,
        first_octave,
        amplitudes,
        max_value,
    })
}
