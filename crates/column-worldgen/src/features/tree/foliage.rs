//! Размещение кроны.

use serde_json::Value;

use super::Tree;
use crate::data::{Result, full_id};
use crate::features::FRandom;
use crate::features::jset::Pos;
use crate::features::providers::IntProvider;
use crate::random::Random;

/// Точка крепления кроны к стволу.
#[derive(Debug, Clone)]
pub struct FoliageAttachment {
    pub pos: Pos,
    pub radius_offset: i32,
    pub double_trunk: bool,
}

impl FoliageAttachment {
    pub fn new(pos: Pos, radius_offset: i32, double_trunk: bool) -> Self {
        Self {
            pos,
            radius_offset,
            double_trunk,
        }
    }
}

#[derive(Debug)]
enum Kind {
    Blob {
        height: i32,
    },
    Bush {
        height: i32,
    },
    Fancy {
        height: i32,
    },
    Pine {
        height: IntProvider,
    },
    Spruce {
        trunk_height: IntProvider,
    },
    Acacia,
    DarkOak,
    MegaJungle {
        height: i32,
    },
    MegaPine {
        crown_height: IntProvider,
    },
    RandomSpread {
        foliage_height: IntProvider,
        attempts: i32,
    },
    Cherry {
        height: IntProvider,
        wide_bottom_layer_hole_chance: f32,
        corner_hole_chance: f32,
        hanging_leaves_chance: f32,
        hanging_leaves_extension_chance: f32,
    },
}

#[derive(Debug)]
pub struct FoliagePlacer {
    radius: IntProvider,
    offset: IntProvider,
    kind: Kind,
}

fn provider(v: &Value, name: &str) -> Result<IntProvider> {
    IntProvider::parse(v.get(name).ok_or_else(|| format!("нет поля {name}"))?)
}

fn int(v: &Value, name: &str) -> Result<i32> {
    v.get(name)
        .and_then(Value::as_i64)
        .map(|n| n as i32)
        .ok_or_else(|| format!("нет числа {name}"))
}

fn float(v: &Value, name: &str) -> Result<f32> {
    v.get(name)
        .and_then(Value::as_f64)
        .map(|n| n as f32)
        .ok_or_else(|| format!("нет числа {name}"))
}

impl FoliagePlacer {
    pub fn parse(v: &Value) -> Result<Self> {
        let kind = match v
            .get("type")
            .and_then(Value::as_str)
            .map(full_id)
            .as_deref()
        {
            Some("minecraft:blob_foliage_placer") => Kind::Blob {
                height: int(v, "height")?,
            },
            Some("minecraft:bush_foliage_placer") => Kind::Bush {
                height: int(v, "height")?,
            },
            Some("minecraft:fancy_foliage_placer") => Kind::Fancy {
                height: int(v, "height")?,
            },
            Some("minecraft:pine_foliage_placer") => Kind::Pine {
                height: provider(v, "height")?,
            },
            Some("minecraft:spruce_foliage_placer") => Kind::Spruce {
                trunk_height: provider(v, "trunk_height")?,
            },
            Some("minecraft:acacia_foliage_placer") => Kind::Acacia,
            Some("minecraft:dark_oak_foliage_placer") => Kind::DarkOak,
            Some("minecraft:jungle_foliage_placer") => Kind::MegaJungle {
                height: int(v, "height")?,
            },
            Some("minecraft:mega_pine_foliage_placer") => Kind::MegaPine {
                crown_height: provider(v, "crown_height")?,
            },
            Some("minecraft:random_spread_foliage_placer") => Kind::RandomSpread {
                foliage_height: provider(v, "foliage_height")?,
                attempts: int(v, "leaf_placement_attempts")?,
            },
            Some("minecraft:cherry_foliage_placer") => Kind::Cherry {
                height: provider(v, "height")?,
                wide_bottom_layer_hole_chance: float(v, "wide_bottom_layer_hole_chance")?,
                corner_hole_chance: float(v, "corner_hole_chance")?,
                hanging_leaves_chance: float(v, "hanging_leaves_chance")?,
                hanging_leaves_extension_chance: float(v, "hanging_leaves_extension_chance")?,
            },
            other => return Err(format!("foliage_placer {other:?} не поддержан")),
        };
        Ok(Self {
            radius: provider(v, "radius")?,
            offset: provider(v, "offset")?,
            kind,
        })
    }

    pub fn foliage_height(&self, random: &mut FRandom, tree_height: i32) -> i32 {
        match &self.kind {
            Kind::Blob { height } | Kind::Bush { height } | Kind::Fancy { height } => *height,
            Kind::MegaJungle { height } => *height,
            Kind::Pine { height } => height.sample(random),
            Kind::Spruce { trunk_height } => 4.max(tree_height - trunk_height.sample(random)),
            Kind::Acacia => 0,
            Kind::DarkOak => 4,
            Kind::MegaPine { crown_height } => crown_height.sample(random),
            Kind::RandomSpread { foliage_height, .. } => foliage_height.sample(random),
            Kind::Cherry { height, .. } => height.sample(random),
        }
    }

    pub fn foliage_radius(&self, random: &mut FRandom, trunk_height: i32) -> i32 {
        let base = self.radius.sample(random);
        match &self.kind {
            Kind::Pine { .. } => base + random.next_int_bounded((trunk_height + 1).max(1)),
            _ => base,
        }
    }

    pub fn create_foliage(
        &self,
        t: &mut Tree,
        tree_height: i32,
        a: &FoliageAttachment,
        foliage_height: i32,
        leaf_radius: i32,
    ) {
        let offset = self.offset.sample(t.random);
        let double = a.double_trunk;
        match &self.kind {
            Kind::Blob { .. } | Kind::Fancy { .. } | Kind::Bush { .. } => {
                for yo in (offset - foliage_height..=offset).rev() {
                    let current = match &self.kind {
                        Kind::Blob { .. } => 0.max(leaf_radius + a.radius_offset - 1 - yo / 2),
                        Kind::Bush { .. } => leaf_radius + a.radius_offset - 1 - yo,
                        _ => leaf_radius + i32::from(yo != offset && yo != offset - foliage_height),
                    };
                    self.place_leaves_row(t, a.pos, current, yo, double);
                }
            }
            Kind::Pine { .. } => {
                let mut current = 0;
                for yo in (offset - foliage_height..=offset).rev() {
                    self.place_leaves_row(t, a.pos, current, yo, double);
                    if current >= 1 && yo == offset - foliage_height + 1 {
                        current -= 1;
                    } else if current < leaf_radius + a.radius_offset {
                        current += 1;
                    }
                }
            }
            Kind::Spruce { .. } => {
                let mut current = t.random.next_int_bounded(2);
                let mut max_radius = 1;
                let mut min_radius = 0;
                for yo in (-foliage_height..=offset).rev() {
                    self.place_leaves_row(t, a.pos, current, yo, double);
                    if current >= max_radius {
                        current = min_radius;
                        min_radius = 1;
                        max_radius = (max_radius + 1).min(leaf_radius + a.radius_offset);
                    } else {
                        current += 1;
                    }
                }
            }
            Kind::Acacia => {
                let pos = (a.pos.0, a.pos.1 + offset, a.pos.2);
                self.place_leaves_row(
                    t,
                    pos,
                    leaf_radius + a.radius_offset,
                    -1 - foliage_height,
                    double,
                );
                self.place_leaves_row(t, pos, leaf_radius - 1, -foliage_height, double);
                self.place_leaves_row(t, pos, leaf_radius + a.radius_offset - 1, 0, double);
            }
            Kind::DarkOak => {
                let pos = (a.pos.0, a.pos.1 + offset, a.pos.2);
                if double {
                    self.place_leaves_row(t, pos, leaf_radius + 2, -1, double);
                    self.place_leaves_row(t, pos, leaf_radius + 3, 0, double);
                    self.place_leaves_row(t, pos, leaf_radius + 2, 1, double);
                    if t.random.next_bool() {
                        self.place_leaves_row(t, pos, leaf_radius, 2, double);
                    }
                } else {
                    self.place_leaves_row(t, pos, leaf_radius + 2, -1, double);
                    self.place_leaves_row(t, pos, leaf_radius + 1, 0, double);
                }
            }
            Kind::MegaJungle { .. } => {
                let leaf_height = if double {
                    foliage_height
                } else {
                    1 + t.random.next_int_bounded(2)
                };
                for yo in (offset - leaf_height..=offset).rev() {
                    let current = leaf_radius + a.radius_offset + 1 - yo;
                    self.place_leaves_row(t, a.pos, current, yo, double);
                }
            }
            Kind::MegaPine { .. } => {
                let mut prev_radius = 0;
                for yy in a.pos.1 - foliage_height + offset..=a.pos.1 + offset {
                    let yo = a.pos.1 - yy;
                    let smooth = leaf_radius
                        + a.radius_offset
                        + (yo as f32 / foliage_height as f32 * 3.5f32).floor() as i32;
                    let jagged = if yo > 0 && smooth == prev_radius && (yy & 1) == 0 {
                        smooth + 1
                    } else {
                        smooth
                    };
                    self.place_leaves_row(t, (a.pos.0, yy, a.pos.2), jagged, 0, double);
                    prev_radius = smooth;
                }
            }
            Kind::RandomSpread { attempts, .. } => {
                for _ in 0..*attempts {
                    let dx = t.random.next_int_bounded(leaf_radius)
                        - t.random.next_int_bounded(leaf_radius);
                    let dy = t.random.next_int_bounded(foliage_height)
                        - t.random.next_int_bounded(foliage_height);
                    let dz = t.random.next_int_bounded(leaf_radius)
                        - t.random.next_int_bounded(leaf_radius);
                    try_place_leaf(t, (a.pos.0 + dx, a.pos.1 + dy, a.pos.2 + dz));
                }
            }
            Kind::Cherry {
                hanging_leaves_chance,
                hanging_leaves_extension_chance,
                ..
            } => {
                let pos = (a.pos.0, a.pos.1 + offset, a.pos.2);
                let current = leaf_radius + a.radius_offset - 1;
                self.place_leaves_row(t, pos, current - 2, foliage_height - 3, double);
                self.place_leaves_row(t, pos, current - 1, foliage_height - 4, double);
                for y in (0..=foliage_height - 5).rev() {
                    self.place_leaves_row(t, pos, current, y, double);
                }
                self.place_leaves_row_hanging(
                    t,
                    pos,
                    current,
                    -1,
                    double,
                    *hanging_leaves_chance,
                    *hanging_leaves_extension_chance,
                );
                self.place_leaves_row_hanging(
                    t,
                    pos,
                    current - 1,
                    -2,
                    double,
                    *hanging_leaves_chance,
                    *hanging_leaves_extension_chance,
                );
            }
        }
        let _ = tree_height;
    }

    fn should_skip(
        &self,
        random: &mut FRandom,
        dx: i32,
        y: i32,
        dz: i32,
        r: i32,
        double: bool,
    ) -> bool {
        match &self.kind {
            Kind::Blob { .. } => dx == r && dz == r && (random.next_int_bounded(2) == 0 || y == 0),
            Kind::Bush { .. } => dx == r && dz == r && random.next_int_bounded(2) == 0,
            Kind::Fancy { .. } => {
                let fx = dx as f32 + 0.5f32;
                let fz = dz as f32 + 0.5f32;
                fx * fx + fz * fz > (r * r) as f32
            }
            Kind::Pine { .. } | Kind::Spruce { .. } => dx == r && dz == r && r > 0,
            Kind::Acacia => {
                if y == 0 {
                    (dx > 1 || dz > 1) && dx != 0 && dz != 0
                } else {
                    dx == r && dz == r && r > 0
                }
            }
            Kind::DarkOak => {
                if y == -1 && !double {
                    dx == r && dz == r
                } else if y == 1 {
                    dx + dz > r * 2 - 2
                } else {
                    false
                }
            }
            Kind::MegaJungle { .. } | Kind::MegaPine { .. } => {
                if dx + dz >= 7 {
                    true
                } else {
                    dx * dx + dz * dz > r * r
                }
            }
            Kind::RandomSpread { .. } => false,
            Kind::Cherry {
                wide_bottom_layer_hole_chance,
                corner_hole_chance,
                ..
            } => {
                if y == -1
                    && (dx == r || dz == r)
                    && random.next_float() < *wide_bottom_layer_hole_chance
                {
                    return true;
                }
                let corner = dx == r && dz == r;
                let wide = r > 2;
                if wide {
                    corner || dx + dz > r * 2 - 2 && random.next_float() < *corner_hole_chance
                } else {
                    corner && random.next_float() < *corner_hole_chance
                }
            }
        }
    }

    fn should_skip_signed(
        &self,
        random: &mut FRandom,
        dx: i32,
        y: i32,
        dz: i32,
        r: i32,
        double: bool,
    ) -> bool {
        if let Kind::DarkOak = self.kind
            && y == 0
            && double
            && (dx == -r || dx >= r)
            && (dz == -r || dz >= r)
        {
            return true;
        }
        let (min_dx, min_dz) = if double {
            (dx.abs().min((dx - 1).abs()), dz.abs().min((dz - 1).abs()))
        } else {
            (dx.abs(), dz.abs())
        };
        self.should_skip(random, min_dx, y, min_dz, r, double)
    }

    fn place_leaves_row(&self, t: &mut Tree, origin: Pos, radius: i32, y: i32, double: bool) {
        let offset = i32::from(double);
        for dx in -radius..=radius + offset {
            for dz in -radius..=radius + offset {
                if !self.should_skip_signed(t.random, dx, y, dz, radius, double) {
                    try_place_leaf(t, (origin.0 + dx, origin.1 + y, origin.2 + dz));
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn place_leaves_row_hanging(
        &self,
        t: &mut Tree,
        origin: Pos,
        radius: i32,
        y: i32,
        double: bool,
        chance: f32,
        extension_chance: f32,
    ) {
        self.place_leaves_row(t, origin, radius, y, double);
        let offset = i32::from(double);
        let log_pos = (origin.0, origin.1 - 1, origin.2);
        // Горизонтальные направления по часовой стрелке: север, восток, юг, запад.
        for along in [(0, -1), (1, 0), (0, 1), (-1, 0)] {
            // `getClockWise`: север -> восток -> юг -> запад -> север.
            let to_edge = (-along.1, along.0);
            let positive = to_edge.0 + to_edge.1 > 0;
            let offset_to_edge = if positive { radius + offset } else { radius };
            let mut pos = (origin.0, origin.1 + y - 1, origin.2);
            pos.0 += to_edge.0 * offset_to_edge;
            pos.2 += to_edge.1 * offset_to_edge;
            pos.0 += along.0 * -radius;
            pos.2 += along.1 * -radius;
            let mut along_edge = -radius;
            while along_edge < radius + offset {
                let above = (pos.0, pos.1 + 1, pos.2);
                let leaves_above = t.foliage.contains(above);
                if leaves_above && try_place_extension(t, chance, log_pos, pos) {
                    let down = (pos.0, pos.1 - 1, pos.2);
                    try_place_extension(t, extension_chance, log_pos, down);
                }
                along_edge += 1;
                pos.0 += along.0;
                pos.2 += along.1;
            }
        }
    }
}

fn try_place_extension(t: &mut Tree, chance: f32, log_pos: Pos, pos: Pos) -> bool {
    let manhattan =
        (pos.0 - log_pos.0).abs() + (pos.1 - log_pos.1).abs() + (pos.2 - log_pos.2).abs();
    if manhattan >= 7 {
        return false;
    }
    if t.random.next_float() > chance {
        return false;
    }
    try_place_leaf(t, pos)
}

/// `FoliagePlacer.tryPlaceLeaf`.
pub fn try_place_leaf(t: &mut Tree, pos: Pos) -> bool {
    let state = t.state(pos);
    let persistent = t.data().reg.property(state, "persistent") == Some("true");
    if persistent || !t.valid_tree_pos(pos) {
        return false;
    }
    let cfg = t.cfg;
    let mut leaf = cfg.foliage_provider.get(t.level, t.random, pos);
    if t.data().reg.has_property(leaf, "waterlogged") {
        let water = if t.is_water_source(pos) {
            "true"
        } else {
            "false"
        };
        leaf = t.try_set(leaf, "waterlogged", water);
    }
    t.set_foliage(pos, leaf);
    true
}
