//! Декораторы деревьев.

use std::collections::HashSet;
use std::sync::Arc;

use serde_json::Value;

use super::{Deco, HORIZONTAL};
use crate::blocks::StateId;
use crate::data::{Result, full_id};
use crate::features::feature::ConfiguredFeature;
use crate::features::jset::Pos;
use crate::features::level::{Heightmap, flag};
use crate::features::loader::Loader;
use crate::features::state_provider::StateProvider;
use crate::random::Random;

#[derive(Debug)]
pub enum TreeDecorator {
    Beehive {
        probability: f32,
    },
    LeaveVine {
        probability: f32,
    },
    TrunkVine,
    PlaceOnGround {
        tries: i32,
        radius: i32,
        height: i32,
        provider: StateProvider,
    },
    AlterGround {
        provider: StateProvider,
    },
    AttachedToLeaves {
        probability: f32,
        exclusion_radius_xz: i32,
        exclusion_radius_y: i32,
        provider: StateProvider,
        required_empty_blocks: i32,
        directions: Vec<(i32, i32, i32)>,
    },
    Cocoa {
        probability: f32,
    },
    PaleMoss {
        leaves_probability: f32,
        trunk_probability: f32,
        ground_probability: f32,
        patch: Arc<ConfiguredFeature>,
    },
    CreakingHeart {
        probability: f32,
    },
    AttachedToLogs {
        probability: f32,
        provider: StateProvider,
        directions: Vec<(i32, i32, i32)>,
    },
}

/// Списки, которые `TreeDecorator.Context` строит один раз: бревна, листва, корни по возрастанию Y.
pub struct Lists {
    pub logs: Vec<Pos>,
    pub leaves: Vec<Pos>,
    pub roots: Vec<Pos>,
}

fn float(v: &Value, name: &str) -> Result<f32> {
    v.get(name)
        .and_then(Value::as_f64)
        .map(|n| n as f32)
        .ok_or_else(|| format!("нет числа {name}"))
}

fn int(v: &Value, name: &str, default: Option<i32>) -> Result<i32> {
    match v.get(name) {
        Some(n) => n
            .as_i64()
            .map(|n| n as i32)
            .ok_or_else(|| format!("{name}: не число")),
        None => default.ok_or_else(|| format!("нет числа {name}")),
    }
}

fn direction(name: &str) -> Result<(i32, i32, i32)> {
    Ok(match name {
        "down" => (0, -1, 0),
        "up" => (0, 1, 0),
        "north" => (0, 0, -1),
        "south" => (0, 0, 1),
        "west" => (-1, 0, 0),
        "east" => (1, 0, 0),
        other => return Err(format!("направление {other}")),
    })
}

impl TreeDecorator {
    pub fn parse(loader: &Loader, v: &Value) -> Result<Self> {
        let data = loader.blocks;
        let provider = |name: &str| -> Result<StateProvider> {
            StateProvider::parse(data, v.get(name).ok_or_else(|| format!("нет поля {name}"))?)
        };
        Ok(
            match v
                .get("type")
                .and_then(Value::as_str)
                .map(full_id)
                .as_deref()
            {
                Some("minecraft:beehive") => Self::Beehive {
                    probability: float(v, "probability")?,
                },
                Some("minecraft:leave_vine") => Self::LeaveVine {
                    probability: float(v, "probability")?,
                },
                Some("minecraft:trunk_vine") => Self::TrunkVine,
                Some("minecraft:place_on_ground") => Self::PlaceOnGround {
                    tries: int(v, "tries", Some(128))?,
                    radius: int(v, "radius", Some(2))?,
                    height: int(v, "height", Some(1))?,
                    provider: provider("block_state_provider")?,
                },
                Some("minecraft:alter_ground") => Self::AlterGround {
                    provider: provider("provider")?,
                },
                Some("minecraft:attached_to_leaves") => Self::AttachedToLeaves {
                    probability: float(v, "probability")?,
                    exclusion_radius_xz: int(v, "exclusion_radius_xz", None)?,
                    exclusion_radius_y: int(v, "exclusion_radius_y", None)?,
                    provider: provider("block_provider")?,
                    required_empty_blocks: int(v, "required_empty_blocks", None)?,
                    directions: v
                        .get("directions")
                        .and_then(Value::as_array)
                        .ok_or("directions")?
                        .iter()
                        .map(|d| direction(d.as_str().ok_or("direction")?))
                        .collect::<Result<_>>()?,
                },
                Some("minecraft:attached_to_logs") => Self::AttachedToLogs {
                    probability: float(v, "probability")?,
                    provider: provider("block_provider")?,
                    directions: v
                        .get("directions")
                        .and_then(Value::as_array)
                        .ok_or("directions")?
                        .iter()
                        .map(|d| direction(d.as_str().ok_or("direction")?))
                        .collect::<Result<_>>()?,
                },
                Some("minecraft:cocoa") => Self::Cocoa {
                    probability: float(v, "probability")?,
                },
                Some("minecraft:creaking_heart") => Self::CreakingHeart {
                    probability: float(v, "probability")?,
                },
                Some("minecraft:pale_moss") => Self::PaleMoss {
                    leaves_probability: float(v, "leaves_probability")?,
                    trunk_probability: float(v, "trunk_probability")?,
                    ground_probability: float(v, "ground_probability")?,
                    patch: Arc::new(
                        loader.configured(&Value::String("minecraft:pale_moss_patch".into()))?,
                    ),
                },
                other => return Err(format!("декоратор дерева {other:?} не поддержан")),
            },
        )
    }

    pub fn place(&self, t: &mut Deco, lists: &Lists) {
        match self {
            Self::Beehive { probability } => beehive(t, lists, *probability),
            Self::PaleMoss {
                leaves_probability,
                trunk_probability,
                ground_probability,
                patch,
            } => pale_moss(
                t,
                lists,
                (*leaves_probability, *trunk_probability, *ground_probability),
                patch,
            ),
            Self::LeaveVine { probability } => {
                for &pos in &lists.leaves {
                    for (dx, name) in [(-1, "east"), (1, "west")] {
                        if t.random.next_float() < *probability {
                            let p = (pos.0 + dx, pos.1, pos.2);
                            if t.is_air(p) {
                                add_hanging_vine(t, p, name);
                            }
                        }
                    }
                    for (dz, name) in [(-1, "south"), (1, "north")] {
                        if t.random.next_float() < *probability {
                            let p = (pos.0, pos.1, pos.2 + dz);
                            if t.is_air(p) {
                                add_hanging_vine(t, p, name);
                            }
                        }
                    }
                }
            }
            Self::TrunkVine => {
                for &pos in &lists.logs {
                    for (dx, dz, name) in [
                        (-1, 0, "east"),
                        (1, 0, "west"),
                        (0, -1, "south"),
                        (0, 1, "north"),
                    ] {
                        if t.random.next_int_bounded(3) > 0 {
                            let p = (pos.0 + dx, pos.1, pos.2 + dz);
                            if t.is_air(p) {
                                place_vine(t, p, name);
                            }
                        }
                    }
                }
            }
            Self::PlaceOnGround {
                tries,
                radius,
                height,
                provider,
            } => place_on_ground(t, lists, *tries, *radius, *height, provider),
            Self::AlterGround { provider } => alter_ground(t, lists, provider),
            Self::AttachedToLeaves {
                probability,
                exclusion_radius_xz,
                exclusion_radius_y,
                provider,
                required_empty_blocks,
                directions,
            } => {
                let mut blacklist: HashSet<Pos> = HashSet::new();
                let mut leaves = lists.leaves.clone();
                shuffle(&mut leaves, t.random);
                for leaf in leaves {
                    let d = directions[t.random.next_int_bounded(directions.len() as i32) as usize];
                    let placement = (leaf.0 + d.0, leaf.1 + d.1, leaf.2 + d.2);
                    if !blacklist.contains(&placement)
                        && t.random.next_float() < *probability
                        && (1..=*required_empty_blocks).all(|i| {
                            t.is_air((leaf.0 + d.0 * i, leaf.1 + d.1 * i, leaf.2 + d.2 * i))
                        })
                    {
                        for x in
                            placement.0 - exclusion_radius_xz..=placement.0 + exclusion_radius_xz
                        {
                            for y in
                                placement.1 - exclusion_radius_y..=placement.1 + exclusion_radius_y
                            {
                                for z in placement.2 - exclusion_radius_xz
                                    ..=placement.2 + exclusion_radius_xz
                                {
                                    blacklist.insert((x, y, z));
                                }
                            }
                        }
                        let state = provider.get(t.level, t.random, placement);
                        t.set_decoration(placement, state);
                    }
                }
            }
            Self::Cocoa { probability } => {
                if t.random.next_float() >= *probability || lists.logs.is_empty() {
                    return;
                }
                let tree_y = lists.logs[0].1;
                let cocoa = t.data().reg.default_state("minecraft:cocoa").unwrap();
                for &pos in lists.logs.iter().filter(|p| p.1 - tree_y <= 2) {
                    for (dx, dz) in HORIZONTAL {
                        if t.random.next_float() <= 0.25f32 {
                            // Какао смотрит в сторону дерева, сидит на противоположной.
                            let cp = (pos.0 - dx, pos.1, pos.2 - dz);
                            if t.is_air(cp) {
                                let age = t.random.next_int_bounded(3);
                                let facing = match (dx, dz) {
                                    (0, -1) => "north",
                                    (1, 0) => "east",
                                    (0, 1) => "south",
                                    _ => "west",
                                };
                                let s = t.try_set(cocoa, "age", &age.to_string());
                                let s = t.try_set(s, "facing", facing);
                                t.set_decoration(cp, s);
                            }
                        }
                    }
                }
            }
            Self::AttachedToLogs {
                probability,
                provider,
                directions,
            } => {
                let mut logs = lists.logs.clone();
                shuffle(&mut logs, t.random);
                for log in logs {
                    let d = directions[t.random.next_int_bounded(directions.len() as i32) as usize];
                    let p = (log.0 + d.0, log.1 + d.1, log.2 + d.2);
                    if t.random.next_float() <= *probability && t.is_air(p) {
                        let state = provider.get(t.level, t.random, p);
                        t.set_decoration(p, state);
                    }
                }
            }
            Self::CreakingHeart { probability } => {
                if lists.logs.is_empty() || t.random.next_float() >= *probability {
                    return;
                }
                let mut candidates = lists.logs.clone();
                shuffle(&mut candidates, t.random);
                let dirs: [(i32, i32, i32); 6] = [
                    (0, -1, 0),
                    (0, 1, 0),
                    (0, 0, -1),
                    (0, 0, 1),
                    (-1, 0, 0),
                    (1, 0, 0),
                ];
                let target = candidates.into_iter().find(|p| {
                    dirs.iter()
                        .all(|d| t.is_log((p.0 + d.0, p.1 + d.1, p.2 + d.2)))
                });
                if let Some(p) = target {
                    let heart = t
                        .data()
                        .reg
                        .default_state("minecraft:creaking_heart")
                        .unwrap();
                    let s = t.try_set(heart, "creaking_heart_state", "dormant");
                    let s = t.try_set(s, "natural", "true");
                    t.set_decoration(p, s);
                }
            }
        }
    }
}

/// `Util.shuffle`.
fn shuffle<T>(list: &mut [T], random: &mut crate::features::FRandom) {
    for i in (2..=list.len()).rev() {
        let swap_to = random.next_int_bounded(i as i32) as usize;
        list.swap(i - 1, swap_to);
    }
}

fn vine_state(t: &Deco, face: &str) -> StateId {
    let vine = t.data().reg.default_state("minecraft:vine").unwrap();
    t.try_set(vine, face, "true")
}

fn place_vine(t: &mut Deco, p: Pos, face: &str) {
    let s = vine_state(t, face);
    t.set_decoration(p, s);
}

fn add_hanging_vine(t: &mut Deco, p: Pos, face: &str) {
    place_vine(t, p, face);
    let mut max = 4;
    let mut q = (p.0, p.1 - 1, p.2);
    while t.is_air(q) && max > 0 {
        place_vine(t, q, face);
        q = (q.0, q.1 - 1, q.2);
        max -= 1;
    }
}

/// `PaleMossDecorator`: мох под деревом, свисающий мох с бревен и листвы.
fn pale_moss(
    t: &mut Deco,
    lists: &Lists,
    (leaves, trunk, ground): (f32, f32, f32),
    patch: &ConfiguredFeature,
) {
    // `Util.shuffledCopy`: тасование Фишера-Йетса с конца.
    let mut logs = lists.logs.clone();
    for i in (2..=logs.len()).rev() {
        let swap_to = t.random.next_int_bounded(i as i32) as usize;
        logs.swap(i - 1, swap_to);
    }
    if logs.is_empty() {
        return;
    }
    // `Collections.min` по высоте: первый из минимальных.
    let origin = logs
        .iter()
        .copied()
        .reduce(|a, b| if b.1 < a.1 { b } else { a })
        .unwrap();
    if t.random.next_float() < ground {
        patch.place(
            t.shared,
            t.level,
            t.random,
            (origin.0, origin.1 + 1, origin.2),
        );
    }
    for (list, probability) in [(&lists.logs, trunk), (&lists.leaves, leaves)] {
        for &pos in list {
            if t.random.next_float() < probability {
                let down = (pos.0, pos.1 - 1, pos.2);
                if t.is_air(down) {
                    add_moss_hanger(t, down);
                }
            }
        }
    }
}

fn add_moss_hanger(t: &mut Deco, mut pos: Pos) {
    let moss = t
        .data()
        .reg
        .default_state("minecraft:pale_hanging_moss")
        .unwrap();
    let body = t.try_set(moss, "tip", "false");
    while t.is_air((pos.0, pos.1 - 1, pos.2)) && t.random.next_float() >= 0.5 {
        t.set_decoration(pos, body);
        pos.1 -= 1;
    }
    let tip = t.try_set(moss, "tip", "true");
    t.set_decoration(pos, tip);
}

fn beehive(t: &mut Deco, lists: &Lists, probability: f32) {
    use crate::nbt::Tag;

    if lists.logs.is_empty() || t.random.next_float() >= probability {
        return;
    }
    let first_log = lists.logs[0];
    let last_log = *lists.logs.last().unwrap();
    let hive_y = if let Some(first_leaf) = lists.leaves.first() {
        (first_leaf.1 - 1).max(first_log.1 + 1)
    } else {
        (first_log.1 + 1 + t.random.next_int_bounded(3)).min(last_log.1)
    };
    // Направления появления: восток, юг, запад (север закрыт, гнездо смотрит на юг).
    let mut placements: Vec<Pos> = Vec::new();
    for log in lists.logs.iter().filter(|p| p.1 == hive_y) {
        for (dx, dz) in [(1, 0), (0, 1), (-1, 0)] {
            placements.push((log.0 + dx, log.1, log.2 + dz));
        }
    }
    if placements.is_empty() {
        return;
    }
    shuffle(&mut placements, t.random);
    let found = placements
        .into_iter()
        .find(|p| t.is_air(*p) && t.is_air((p.0, p.1, p.2 + 1)));
    if let Some(p) = found {
        let nest = t.data().reg.default_state("minecraft:bee_nest").unwrap();
        let state = t.try_set(nest, "facing", "south");
        if t.set_decoration(p, state) {
            // жильцы нового гнезда: сколько их и давно ли внутри, решает ГСЧ
            let bees = 2 + t.random.next_int_bounded(2);
            let stored = (0..bees).map(|_| {
                let id = Tag::String("minecraft:bee".into());
                Tag::Compound(vec![
                    ("entity_data".into(), Tag::Compound(vec![("id".into(), id)])),
                    ("ticks_in_hive".into(), Tag::Int(t.random.next_int_bounded(599))),
                    ("min_ticks_in_hive".into(), Tag::Int(600)),
                ])
            });
            let nbt = Tag::Compound(vec![("bees".into(), Tag::List(stored.collect()))]);
            t.level.set_block_entity_nbt(p, std::sync::Arc::new(nbt));
        }
    }
}

/// `TreeFeature.getLowestTrunkOrRootOfTree`.
fn lowest_trunk_or_root(lists: &Lists) -> Vec<Pos> {
    let mut out = Vec::new();
    if lists.roots.is_empty() {
        out.extend(&lists.logs);
    } else if !lists.logs.is_empty() && lists.roots[0].1 == lists.logs[0].1 {
        out.extend(&lists.logs);
        out.extend(&lists.roots);
    } else {
        out.extend(&lists.roots);
    }
    out
}

fn place_on_ground(
    t: &mut Deco,
    lists: &Lists,
    tries: i32,
    radius: i32,
    height: i32,
    provider: &StateProvider,
) {
    let positions = lowest_trunk_or_root(lists);
    if positions.is_empty() {
        return;
    }
    let origin = positions[0];
    let min_y = origin.1;
    let (mut min_x, mut max_x, mut min_z, mut max_z) = (origin.0, origin.0, origin.2, origin.2);
    for p in &positions {
        if p.1 == min_y {
            min_x = min_x.min(p.0);
            max_x = max_x.max(p.0);
            min_z = min_z.min(p.2);
            max_z = max_z.max(p.2);
        }
    }
    let (bx0, bx1) = (min_x - radius, max_x + radius);
    let (by0, by1) = (min_y - height, min_y + height);
    let (bz0, bz1) = (min_z - radius, max_z + radius);
    for _ in 0..tries {
        let x = t.random.next_int_bounded(bx1 - bx0 + 1) + bx0;
        let y = t.random.next_int_bounded(by1 - by0 + 1) + by0;
        let z = t.random.next_int_bounded(bz1 - bz0 + 1) + bz0;
        let above = (x, y + 1, z);
        let above_state = t.state(above);
        let air_or_vine = t.data().has(above_state, flag::AIR) || t.is_vine(above);
        if air_or_vine
            && t.data().has(t.state((x, y, z)), flag::SOLID_RENDER)
            && t.level.height(Heightmap::MotionBlockingNoLeaves, x, z) <= above.1
        {
            let state = provider.get(t.level, t.random, above);
            t.set_decoration(above, state);
        }
    }
}

fn alter_ground(t: &mut Deco, lists: &Lists, provider: &StateProvider) {
    let positions = lowest_trunk_or_root(lists);
    if positions.is_empty() {
        return;
    }
    let min_y = positions[0].1;
    for pos in positions.iter().filter(|p| p.1 == min_y) {
        place_circle(t, provider, (pos.0 - 1, pos.1, pos.2 - 1));
        place_circle(t, provider, (pos.0 + 2, pos.1, pos.2 - 1));
        place_circle(t, provider, (pos.0 - 1, pos.1, pos.2 + 2));
        place_circle(t, provider, (pos.0 + 2, pos.1, pos.2 + 2));
        for _ in 0..5 {
            let placement = t.random.next_int_bounded(64);
            let xx = placement % 8;
            let zz = placement / 8;
            if xx == 0 || xx == 7 || zz == 0 || zz == 7 {
                place_circle(t, provider, (pos.0 - 3 + xx, pos.1, pos.2 - 3 + zz));
            }
        }
    }
}

fn place_circle(t: &mut Deco, provider: &StateProvider, pos: Pos) {
    for xx in -2i32..=2 {
        for zz in -2i32..=2 {
            if xx.abs() != 2 || zz.abs() != 2 {
                place_block_at(t, provider, (pos.0 + xx, pos.1, pos.2 + zz));
            }
        }
    }
}

fn place_block_at(t: &mut Deco, provider: &StateProvider, pos: Pos) {
    for dy in (-3..=2).rev() {
        let cursor = (pos.0, pos.1 + dy, pos.2);
        if let Some(state) = provider.get_optional(t.level, t.random, cursor) {
            t.set_decoration(cursor, state);
            break;
        }
        if !t.is_air(cursor) && dy < 0 {
            break;
        }
    }
}
