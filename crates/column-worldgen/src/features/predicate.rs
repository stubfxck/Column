//! Предикаты блоков (`BlockPredicate`) и правила замены (`RuleTest`).

use std::sync::Arc;

use serde_json::Value;

use super::level::{BlockData, FeatureLevel, flag};
use crate::blocks::StateId;
use crate::data::{Result, full_id};
use crate::random::Random;

pub type Offset = [i32; 3];

fn parse_offset(v: &Value) -> Result<Offset> {
    match v.get("offset") {
        None => Ok([0, 0, 0]),
        Some(a) => {
            let a = a.as_array().ok_or("offset: ожидался список")?;
            if a.len() != 3 {
                return Err("offset: нужно три числа".into());
            }
            let n = |i: usize| a[i].as_i64().map(|n| n as i32).ok_or("offset: не число");
            Ok([n(0)?, n(1)?, n(2)?])
        }
    }
}

/// Таблица состояний по списку блоков или тегу (`"ns:имя"`, `"#ns:тег"`, массив таких строк).
pub fn block_table(data: &BlockData, v: &Value) -> Result<Arc<Vec<bool>>> {
    let mut table = vec![false; data.reg.state_count()];
    let mut add = |entry: &str| -> Result<()> {
        if let Some(tag) = entry.strip_prefix('#') {
            let t = data.tag(tag)?;
            for (s, m) in table.iter_mut().enumerate() {
                *m |= t[s];
            }
        } else {
            let b = data
                .reg
                .block_index(entry)
                .ok_or_else(|| format!("неизвестный блок {entry}"))?;
            let info = data.reg.block(b);
            for s in 0..info.state_count {
                table[(info.first_state as u32 + s) as usize] = true;
            }
        }
        Ok(())
    };
    match v {
        Value::String(s) => add(s)?,
        Value::Array(a) => {
            for e in a {
                add(e.as_str().ok_or("ожидалась строка")?)?;
            }
        }
        _ => return Err("ожидалась строка или список".into()),
    }
    Ok(Arc::new(table))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fluid {
    Empty,
    Water,
    FlowingWater,
    Lava,
    FlowingLava,
}

impl Fluid {
    fn parse(name: &str) -> Result<Self> {
        Ok(match full_id(name).as_str() {
            "minecraft:empty" => Self::Empty,
            "minecraft:water" => Self::Water,
            "minecraft:flowing_water" => Self::FlowingWater,
            "minecraft:lava" => Self::Lava,
            "minecraft:flowing_lava" => Self::FlowingLava,
            other => return Err(format!("неизвестная жидкость {other}")),
        })
    }

    fn matches(self, data: &BlockData, state: StateId) -> bool {
        let f = data.flags(state);
        let fluid = f & flag::FLUID != 0;
        let source = f & flag::SOURCE != 0;
        match self {
            Self::Empty => !fluid,
            Self::Water => fluid && f & flag::WATER != 0 && source,
            Self::FlowingWater => fluid && f & flag::WATER != 0 && !source,
            Self::Lava => fluid && f & flag::LAVA != 0 && source,
            Self::FlowingLava => fluid && f & flag::LAVA != 0 && !source,
        }
    }
}

#[derive(Debug, Clone)]
pub enum BlockPredicate {
    True,
    AllOf(Vec<BlockPredicate>),
    AnyOf(Vec<BlockPredicate>),
    Not(Box<BlockPredicate>),
    /// Совпадение по таблице состояний (блоки или тег).
    Matching(Offset, Arc<Vec<bool>>),
    MatchingFluids(Offset, Vec<Fluid>),
    Solid(Offset),
    Replaceable(Offset),
    InsideWorldBounds(Offset),
    HasSturdyFace(Offset, Face),
    /// `BlockState.canSurvive` для состояния в точке со смещением.
    WouldSurvive(Offset, StateId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Face {
    Up,
    Down,
}

impl BlockPredicate {
    pub fn parse(data: &BlockData, v: &Value) -> Result<Self> {
        let t = v
            .get("type")
            .and_then(Value::as_str)
            .ok_or("предикат без type")?;
        let t = t.strip_prefix("minecraft:").unwrap_or(t);
        let list = |key: &str| -> Result<Vec<BlockPredicate>> {
            v.get(key)
                .and_then(Value::as_array)
                .ok_or_else(|| format!("нет {key}"))?
                .iter()
                .map(|p| Self::parse(data, p))
                .collect()
        };
        Ok(match t {
            "true" => Self::True,
            "all_of" => Self::AllOf(list("predicates")?),
            "any_of" => Self::AnyOf(list("predicates")?),
            "not" => Self::Not(Box::new(Self::parse(
                data,
                v.get("predicate").ok_or("нет predicate")?,
            )?)),
            "matching_blocks" => Self::Matching(
                parse_offset(v)?,
                block_table(data, v.get("blocks").ok_or("нет blocks")?)?,
            ),
            "matching_block_tag" => {
                let tag = v.get("tag").and_then(Value::as_str).ok_or("нет tag")?;
                Self::Matching(parse_offset(v)?, data.tag(tag)?)
            }
            "matching_fluids" => {
                let f = v.get("fluids").ok_or("нет fluids")?;
                let fluids = match f {
                    Value::String(s) => vec![Fluid::parse(s)?],
                    Value::Array(a) => a
                        .iter()
                        .map(|e| Fluid::parse(e.as_str().ok_or("ожидалась строка")?))
                        .collect::<Result<_>>()?,
                    _ => return Err("fluids: неверный формат".into()),
                };
                Self::MatchingFluids(parse_offset(v)?, fluids)
            }
            "solid" => Self::Solid(parse_offset(v)?),
            "replaceable" => Self::Replaceable(parse_offset(v)?),
            "inside_world_bounds" => Self::InsideWorldBounds(parse_offset(v)?),
            "would_survive" => {
                let state = data.state_json(v.get("state").ok_or("would_survive: нет state")?)?;
                if !super::survival::is_supported(data, state) {
                    return Err(format!(
                        "would_survive: canSurvive не разобран для {}",
                        data.reg.block_of(state).kind
                    ));
                }
                Self::WouldSurvive(parse_offset(v)?, state)
            }
            "has_sturdy_face" => {
                let face = match v.get("direction").and_then(Value::as_str) {
                    Some("up") => Face::Up,
                    Some("down") => Face::Down,
                    other => return Err(format!("has_sturdy_face: грань {other:?} не поддержана")),
                };
                Self::HasSturdyFace(parse_offset(v)?, face)
            }
            other => return Err(format!("предикат {other} не поддержан")),
        })
    }

    pub fn test(&self, level: &mut FeatureLevel, x: i32, y: i32, z: i32) -> bool {
        match self {
            Self::True => true,
            Self::AllOf(ps) => ps.iter().all(|p| p.test(level, x, y, z)),
            Self::AnyOf(ps) => ps.iter().any(|p| p.test(level, x, y, z)),
            Self::Not(p) => !p.test(level, x, y, z),
            Self::Matching(o, table) => table[level.get(x + o[0], y + o[1], z + o[2]) as usize],
            Self::MatchingFluids(o, fluids) => {
                let s = level.get(x + o[0], y + o[1], z + o[2]);
                fluids.iter().any(|f| f.matches(level.data, s))
            }
            Self::Solid(o) => {
                let s = level.get(x + o[0], y + o[1], z + o[2]);
                level.data.has(s, flag::SOLID)
            }
            Self::Replaceable(o) => {
                let s = level.get(x + o[0], y + o[1], z + o[2]);
                level.data.has(s, flag::REPLACEABLE)
            }
            Self::InsideWorldBounds(o) => !level.is_outside_build_height(y + o[1]),
            Self::WouldSurvive(o, state) => {
                super::survival::can_survive(level, *state, x + o[0], y + o[1], z + o[2])
            }
            Self::HasSturdyFace(o, face) => {
                let s = level.get(x + o[0], y + o[1], z + o[2]);
                level.data.has(
                    s,
                    match face {
                        Face::Up => flag::STURDY_UP,
                        Face::Down => flag::STURDY_DOWN,
                    },
                )
            }
        }
    }
}

/// Правило замены блока при размещении руды (`RuleTest`).
#[derive(Debug, Clone)]
pub enum RuleTest {
    AlwaysTrue,
    /// Совпадение блока или тега (`block_match`, `tag_match`) либо точного состояния.
    Table(Arc<Vec<bool>>),
    /// То же с вероятностью (`random_block_match`, `random_blockstate_match`).
    Random(Arc<Vec<bool>>, f32),
}

impl RuleTest {
    pub fn parse(data: &BlockData, v: &Value) -> Result<Self> {
        let t = v
            .get("predicate_type")
            .and_then(Value::as_str)
            .ok_or("правило без predicate_type")?;
        let t = t.strip_prefix("minecraft:").unwrap_or(t);
        let state_table = |data: &BlockData, s: &Value| -> Result<Arc<Vec<bool>>> {
            let id = data.state_json(s)?;
            let mut table = vec![false; data.reg.state_count()];
            table[id as usize] = true;
            Ok(Arc::new(table))
        };
        let probability = || -> Result<f32> {
            Ok(v.get("probability")
                .and_then(Value::as_f64)
                .ok_or("нет probability")? as f32)
        };
        Ok(match t {
            "always_true" => Self::AlwaysTrue,
            "block_match" => Self::Table(block_table(data, v.get("block").ok_or("нет block")?)?),
            "tag_match" => {
                let tag = v.get("tag").and_then(Value::as_str).ok_or("нет tag")?;
                Self::Table(data.tag(tag)?)
            }
            "blockstate_match" => Self::Table(state_table(
                data,
                v.get("block_state").ok_or("нет block_state")?,
            )?),
            "random_block_match" => Self::Random(
                block_table(data, v.get("block").ok_or("нет block")?)?,
                probability()?,
            ),
            "random_blockstate_match" => Self::Random(
                state_table(data, v.get("block_state").ok_or("нет block_state")?)?,
                probability()?,
            ),
            other => return Err(format!("правило {other} не поддержано")),
        })
    }

    pub fn test<R: Random>(&self, state: StateId, random: &mut R) -> bool {
        match self {
            Self::AlwaysTrue => true,
            Self::Table(t) => t[state as usize],
            Self::Random(t, p) => t[state as usize] && random.next_float() < *p,
        }
    }
}
