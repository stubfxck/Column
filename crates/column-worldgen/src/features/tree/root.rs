//! Корневые размещатели (мангровые корни).

use std::sync::Arc;

use serde_json::Value;

use super::Tree;
use crate::data::{Result, full_id};
use crate::features::FRandom;
use crate::features::jset::Pos;
use crate::features::level::BlockData;
use crate::features::predicate::block_table;
use crate::features::providers::IntProvider;
use crate::features::state_provider::StateProvider;
use crate::random::Random;

#[derive(Debug)]
struct AboveRoot {
    provider: StateProvider,
    chance: f32,
}

#[derive(Debug)]
struct Mangrove {
    can_grow_through: Arc<Vec<bool>>,
    muddy_roots_in: Arc<Vec<bool>>,
    muddy_roots_provider: StateProvider,
    max_root_width: i32,
    max_root_length: i32,
    random_skew_chance: f32,
}

#[derive(Debug)]
pub struct RootPlacer {
    trunk_offset_y: IntProvider,
    root_provider: StateProvider,
    above: Option<AboveRoot>,
    mangrove: Mangrove,
}

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a Value> {
    v.get(name).ok_or_else(|| format!("нет поля {name}"))
}

impl RootPlacer {
    pub fn parse(data: &BlockData, v: &Value) -> Result<Self> {
        match v
            .get("type")
            .and_then(Value::as_str)
            .map(full_id)
            .as_deref()
        {
            Some("minecraft:mangrove_root_placer") => {}
            other => return Err(format!("root_placer {other:?} не поддержан")),
        }
        let m = field(v, "mangrove_root_placement")?;
        let above = match v.get("above_root_placement") {
            None => None,
            Some(a) => Some(AboveRoot {
                provider: StateProvider::parse(data, field(a, "above_root_provider")?)?,
                chance: field(a, "above_root_placement_chance")?
                    .as_f64()
                    .ok_or("above_root_placement_chance")? as f32,
            }),
        };
        Ok(Self {
            trunk_offset_y: IntProvider::parse(field(v, "trunk_offset_y")?)?,
            root_provider: StateProvider::parse(data, field(v, "root_provider")?)?,
            above,
            mangrove: Mangrove {
                can_grow_through: block_table(data, field(m, "can_grow_through")?)?,
                muddy_roots_in: block_table(data, field(m, "muddy_roots_in")?)?,
                muddy_roots_provider: StateProvider::parse(
                    data,
                    field(m, "muddy_roots_provider")?,
                )?,
                max_root_width: field(m, "max_root_width")?
                    .as_i64()
                    .ok_or("max_root_width")? as i32,
                max_root_length: field(m, "max_root_length")?
                    .as_i64()
                    .ok_or("max_root_length")? as i32,
                random_skew_chance: field(m, "random_skew_chance")?
                    .as_f64()
                    .ok_or("random_skew_chance")? as f32,
            },
        })
    }

    pub fn trunk_origin(&self, origin: Pos, random: &mut FRandom) -> Pos {
        (
            origin.0,
            origin.1 + self.trunk_offset_y.sample(random),
            origin.2,
        )
    }

    fn can_place_root(&self, t: &Tree, p: Pos) -> bool {
        t.valid_tree_pos(p) || self.mangrove.can_grow_through[t.state(p) as usize]
    }

    pub fn place_roots(&self, t: &mut Tree, origin: Pos, trunk_origin: Pos) -> bool {
        let mut column = origin;
        while column.1 < trunk_origin.1 {
            if !self.can_place_root(t, column) {
                return false;
            }
            column.1 += 1;
        }
        let mut roots = vec![(trunk_origin.0, trunk_origin.1 - 1, trunk_origin.2)];
        for dir in [(0, -1), (1, 0), (0, 1), (-1, 0)] {
            let pos = (
                trunk_origin.0 + dir.0,
                trunk_origin.1,
                trunk_origin.2 + dir.1,
            );
            let mut in_direction = Vec::new();
            if !self.simulate_roots(t, pos, dir, trunk_origin, &mut in_direction, 0) {
                return false;
            }
            roots.extend(in_direction);
            roots.push((
                trunk_origin.0 + dir.0,
                trunk_origin.1,
                trunk_origin.2 + dir.1,
            ));
        }
        for p in roots {
            self.place_root(t, p);
        }
        true
    }

    fn simulate_roots(
        &self,
        t: &mut Tree,
        root_pos: Pos,
        dir: (i32, i32),
        root_origin: Pos,
        roots: &mut Vec<Pos>,
        layer: i32,
    ) -> bool {
        let max = self.mangrove.max_root_length;
        if layer == max || roots.len() as i32 > max {
            return false;
        }
        for pos in self.potential_positions(t, root_pos, dir, root_origin) {
            if self.can_place_root(t, pos) {
                roots.push(pos);
                if !self.simulate_roots(t, pos, dir, root_origin, roots, layer + 1) {
                    return false;
                }
            }
        }
        true
    }

    // Ветки с одинаковым результатом нельзя склеить: они по-разному расходуют ГСЧ.
    #[allow(clippy::if_same_then_else)]
    fn potential_positions(
        &self,
        t: &mut Tree,
        pos: Pos,
        prev_dir: (i32, i32),
        root_origin: Pos,
    ) -> Vec<Pos> {
        let below = (pos.0, pos.1 - 1, pos.2);
        let next_to = (pos.0 + prev_dir.0, pos.1, pos.2 + prev_dir.1);
        let width = (pos.0 - root_origin.0).abs()
            + (pos.1 - root_origin.1).abs()
            + (pos.2 - root_origin.2).abs();
        let max_width = self.mangrove.max_root_width;
        let skew = self.mangrove.random_skew_chance;
        if width > max_width - 3 && width <= max_width {
            if t.random.next_float() < skew {
                vec![below, (next_to.0, next_to.1 - 1, next_to.2)]
            } else {
                vec![below]
            }
        } else if width > max_width {
            vec![below]
        } else if t.random.next_float() < skew {
            vec![below]
        } else if t.random.next_bool() {
            vec![next_to]
        } else {
            vec![below]
        }
    }

    fn place_root(&self, t: &mut Tree, p: Pos) {
        let state = t.state(p);
        if self.mangrove.muddy_roots_in[state as usize] {
            let muddy = self.mangrove.muddy_roots_provider.get(t.level, t.random, p);
            let muddy = self.waterlogged(t, p, muddy);
            t.set_root(p, muddy);
        } else if t.valid_tree_pos(p) || self.mangrove.can_grow_through[state as usize] {
            // `RootPlacer.placeRoot`: проверка `canPlaceRoot` мангрового размещателя.
            let root = self.root_provider.get(t.level, t.random, p);
            let root = self.waterlogged(t, p, root);
            t.set_root(p, root);
            if let Some(above) = &self.above {
                let ap = (p.0, p.1 + 1, p.2);
                if t.random.next_float() < above.chance && t.is_air(ap) {
                    let s = above.provider.get(t.level, t.random, ap);
                    let s = self.waterlogged(t, ap, s);
                    t.set_root(ap, s);
                }
            }
        }
    }

    fn waterlogged(
        &self,
        t: &Tree,
        p: Pos,
        state: crate::blocks::StateId,
    ) -> crate::blocks::StateId {
        if t.data().reg.has_property(state, "waterlogged") {
            t.try_set(
                state,
                "waterlogged",
                if t.is_water(p) { "true" } else { "false" },
            )
        } else {
            state
        }
    }
}
