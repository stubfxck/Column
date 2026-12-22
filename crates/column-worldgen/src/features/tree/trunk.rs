//! Размещение ствола.

use std::sync::Arc;

use serde_json::Value;

use super::foliage::FoliageAttachment;
use super::{Tree, random_horizontal};
use crate::data::{Result, full_id};
use crate::features::FRandom;
use crate::features::jset::Pos;
use crate::features::level::BlockData;
use crate::features::predicate::block_table;
use crate::features::providers::IntProvider;
use crate::jmath;
use crate::random::Random;

#[derive(Debug)]
enum Kind {
    Straight,
    Forking,
    Giant,
    MegaJungle,
    Bending {
        min_height_for_leaves: i32,
        bend_length: IntProvider,
    },
    Fancy,
    DarkOak,
    UpwardsBranching {
        extra_branch_steps: IntProvider,
        place_branch_per_log_probability: f32,
        extra_branch_length: IntProvider,
        can_grow_through: Arc<Vec<bool>>,
    },
    Cherry {
        branch_count: IntProvider,
        branch_horizontal_length: IntProvider,
        start_min: i32,
        start_max: i32,
        end_offset: IntProvider,
    },
}

#[derive(Debug)]
pub struct TrunkPlacer {
    base_height: i32,
    rand_a: i32,
    rand_b: i32,
    kind: Kind,
}

/// Модификатор оси бревна.
#[derive(Clone, Copy)]
enum Axis {
    Keep,
    X,
    Y,
    Z,
}

fn int(v: &Value, name: &str) -> Result<i32> {
    v.get(name)
        .and_then(Value::as_i64)
        .map(|n| n as i32)
        .ok_or_else(|| format!("нет числа {name}"))
}

fn provider(v: &Value, name: &str) -> Result<IntProvider> {
    IntProvider::parse(v.get(name).ok_or_else(|| format!("нет поля {name}"))?)
}

impl TrunkPlacer {
    pub fn parse(data: &BlockData, v: &Value) -> Result<Self> {
        let kind = match v
            .get("type")
            .and_then(Value::as_str)
            .map(full_id)
            .as_deref()
        {
            Some("minecraft:straight_trunk_placer") => Kind::Straight,
            Some("minecraft:forking_trunk_placer") => Kind::Forking,
            Some("minecraft:giant_trunk_placer") => Kind::Giant,
            Some("minecraft:mega_jungle_trunk_placer") => Kind::MegaJungle,
            Some("minecraft:bending_trunk_placer") => Kind::Bending {
                min_height_for_leaves: v
                    .get("min_height_for_leaves")
                    .and_then(Value::as_i64)
                    .unwrap_or(1) as i32,
                bend_length: provider(v, "bend_length")?,
            },
            Some("minecraft:fancy_trunk_placer") => Kind::Fancy,
            Some("minecraft:dark_oak_trunk_placer") => Kind::DarkOak,
            Some("minecraft:upwards_branching_trunk_placer") => Kind::UpwardsBranching {
                extra_branch_steps: provider(v, "extra_branch_steps")?,
                place_branch_per_log_probability: v
                    .get("place_branch_per_log_probability")
                    .and_then(Value::as_f64)
                    .ok_or("place_branch_per_log_probability")?
                    as f32,
                extra_branch_length: provider(v, "extra_branch_length")?,
                can_grow_through: block_table(
                    data,
                    v.get("can_grow_through").ok_or("can_grow_through")?,
                )?,
            },
            Some("minecraft:cherry_trunk_placer") => {
                let start = v
                    .get("branch_start_offset_from_top")
                    .ok_or("branch_start_offset_from_top")?;
                Kind::Cherry {
                    branch_count: provider(v, "branch_count")?,
                    branch_horizontal_length: provider(v, "branch_horizontal_length")?,
                    start_min: int(start, "min_inclusive")?,
                    start_max: int(start, "max_inclusive")?,
                    end_offset: provider(v, "branch_end_offset_from_top")?,
                }
            }
            other => return Err(format!("trunk_placer {other:?} не поддержан")),
        };
        Ok(Self {
            base_height: int(v, "base_height")?,
            rand_a: int(v, "height_rand_a")?,
            rand_b: int(v, "height_rand_b")?,
            kind,
        })
    }

    pub fn tree_height(&self, random: &mut FRandom) -> i32 {
        self.base_height
            + random.next_int_bounded(self.rand_a + 1)
            + random.next_int_bounded(self.rand_b + 1)
    }

    /// `validTreePos` с учетом переопределения у ветвящегося ствола.
    fn valid_pos(&self, t: &Tree, p: Pos) -> bool {
        if t.valid_tree_pos(p) {
            return true;
        }
        match &self.kind {
            Kind::UpwardsBranching {
                can_grow_through, ..
            } => can_grow_through[t.state(p) as usize],
            _ => false,
        }
    }

    pub fn is_free(&self, t: &Tree, p: Pos) -> bool {
        self.valid_pos(t, p) || t.is_log(p)
    }

    fn place_below_trunk_block(&self, t: &mut Tree, p: Pos) {
        let cfg = t.cfg;
        if let Some(state) = cfg.below_trunk.get_optional(t.level, t.random, p) {
            t.set_trunk(p, state);
        }
    }

    fn place_log(&self, t: &mut Tree, p: Pos) -> bool {
        self.place_log_axis(t, p, Axis::Keep)
    }

    fn place_log_axis(&self, t: &mut Tree, p: Pos, axis: Axis) -> bool {
        if !self.valid_pos(t, p) {
            return false;
        }
        let cfg = t.cfg;
        let mut state = cfg.trunk_provider.get(t.level, t.random, p);
        state = match axis {
            Axis::Keep => state,
            Axis::X => t.try_set(state, "axis", "x"),
            Axis::Y => t.try_set(state, "axis", "y"),
            Axis::Z => t.try_set(state, "axis", "z"),
        };
        t.set_trunk(p, state);
        true
    }

    fn place_log_if_free(&self, t: &mut Tree, p: Pos) {
        if self.is_free(t, p) {
            self.place_log(t, p);
        }
    }

    pub fn place_trunk(
        &self,
        t: &mut Tree,
        tree_height: i32,
        origin: Pos,
    ) -> Vec<FoliageAttachment> {
        let (ox, oy, oz) = origin;
        match &self.kind {
            Kind::Straight => {
                self.place_below_trunk_block(t, (ox, oy - 1, oz));
                for y in 0..tree_height {
                    self.place_log(t, (ox, oy + y, oz));
                }
                vec![FoliageAttachment::new((ox, oy + tree_height, oz), 0, false)]
            }
            Kind::Forking => self.forking(t, tree_height, origin),
            Kind::Giant => self.giant(t, tree_height, origin),
            Kind::MegaJungle => {
                let mut attachments = self.giant(t, tree_height, origin);
                let mut branch_height = tree_height - 2 - t.random.next_int_bounded(4);
                while branch_height > tree_height / 2 {
                    let angle = t.random.next_float() * (std::f32::consts::PI * 2.0);
                    let (mut bx, mut bz) = (0, 0);
                    for b in 0..5 {
                        bx = (1.5f32 + jmath::mth_cos(angle as f64) * b as f32) as i32;
                        bz = (1.5f32 + jmath::mth_sin(angle as f64) * b as f32) as i32;
                        self.place_log(t, (ox + bx, oy + branch_height - 3 + b / 2, oz + bz));
                    }
                    attachments.push(FoliageAttachment::new(
                        (ox + bx, oy + branch_height, oz + bz),
                        -2,
                        false,
                    ));
                    branch_height -= 2 + t.random.next_int_bounded(4);
                }
                attachments
            }
            Kind::Bending {
                min_height_for_leaves,
                bend_length,
            } => {
                let dir = random_horizontal(t.random);
                let log_height = tree_height - 1;
                let mut pos = origin;
                self.place_below_trunk_block(t, (pos.0, pos.1 - 1, pos.2));
                let mut points = Vec::new();
                for i in 0..=log_height {
                    if i + 1 >= log_height + t.random.next_int_bounded(2) {
                        pos = (pos.0 + dir.0, pos.1, pos.2 + dir.1);
                    }
                    if t.valid_tree_pos(pos) {
                        self.place_log(t, pos);
                    }
                    if i >= *min_height_for_leaves {
                        points.push(FoliageAttachment::new(pos, 0, false));
                    }
                    pos.1 += 1;
                }
                let dir_length = bend_length.sample(t.random);
                for _ in 0..=dir_length {
                    if t.valid_tree_pos(pos) {
                        self.place_log(t, pos);
                    }
                    points.push(FoliageAttachment::new(pos, 0, false));
                    pos = (pos.0 + dir.0, pos.1, pos.2 + dir.1);
                }
                points
            }
            Kind::Fancy => self.fancy(t, tree_height, origin),
            Kind::DarkOak => self.dark_oak(t, tree_height, origin),
            Kind::UpwardsBranching {
                extra_branch_steps,
                place_branch_per_log_probability,
                extra_branch_length,
                ..
            } => {
                let mut attachments = Vec::new();
                for height_pos in 0..tree_height {
                    let current = oy + height_pos;
                    let log_pos = (ox, current, oz);
                    if self.place_log(t, log_pos)
                        && height_pos < tree_height - 1
                        && t.random.next_float() < *place_branch_per_log_probability
                    {
                        let dir = random_horizontal(t.random);
                        let branch_len = extra_branch_length.sample(t.random);
                        let branch_pos =
                            0.max(branch_len - extra_branch_length.sample(t.random) - 1);
                        let branch_steps = extra_branch_steps.sample(t.random);
                        self.place_branch(
                            t,
                            tree_height,
                            &mut attachments,
                            log_pos,
                            current,
                            dir,
                            branch_pos,
                            branch_steps,
                        );
                    }
                    if height_pos == tree_height - 1 {
                        attachments.push(FoliageAttachment::new((ox, current + 1, oz), 0, false));
                    }
                }
                attachments
            }
            Kind::Cherry { .. } => self.cherry(t, tree_height, origin),
        }
    }

    fn forking(&self, t: &mut Tree, tree_height: i32, origin: Pos) -> Vec<FoliageAttachment> {
        self.place_below_trunk_block(t, (origin.0, origin.1 - 1, origin.2));
        let mut attachments = Vec::new();
        let lean = random_horizontal(t.random);
        let lean_height = tree_height - t.random.next_int_bounded(4) - 1;
        let mut lean_steps = 3 - t.random.next_int_bounded(3);
        let (mut tx, mut tz) = (origin.0, origin.2);
        let mut ey: Option<i32> = None;
        for yo in 0..tree_height {
            let yy = origin.1 + yo;
            if yo >= lean_height && lean_steps > 0 {
                tx += lean.0;
                tz += lean.1;
                lean_steps -= 1;
            }
            if self.place_log(t, (tx, yy, tz)) {
                ey = Some(yy + 1);
            }
        }
        if let Some(ey) = ey {
            attachments.push(FoliageAttachment::new((tx, ey, tz), 1, false));
        }
        tx = origin.0;
        tz = origin.2;
        let branch_dir = random_horizontal(t.random);
        if branch_dir != lean {
            let branch_pos = lean_height - t.random.next_int_bounded(2) - 1;
            let mut branch_steps = 1 + t.random.next_int_bounded(3);
            ey = None;
            let mut yo = branch_pos;
            while yo < tree_height && branch_steps > 0 {
                if yo >= 1 {
                    let yy = origin.1 + yo;
                    tx += branch_dir.0;
                    tz += branch_dir.1;
                    if self.place_log(t, (tx, yy, tz)) {
                        ey = Some(yy + 1);
                    }
                }
                yo += 1;
                branch_steps -= 1;
            }
            if let Some(ey) = ey {
                attachments.push(FoliageAttachment::new((tx, ey, tz), 0, false));
            }
        }
        attachments
    }

    fn giant(&self, t: &mut Tree, tree_height: i32, origin: Pos) -> Vec<FoliageAttachment> {
        let (ox, oy, oz) = origin;
        for (dx, dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            self.place_below_trunk_block(t, (ox + dx, oy - 1, oz + dz));
        }
        for hh in 0..tree_height {
            self.place_log_if_free(t, (ox, oy + hh, oz));
            if hh < tree_height - 1 {
                self.place_log_if_free(t, (ox + 1, oy + hh, oz));
                self.place_log_if_free(t, (ox + 1, oy + hh, oz + 1));
                self.place_log_if_free(t, (ox, oy + hh, oz + 1));
            }
        }
        vec![FoliageAttachment::new((ox, oy + tree_height, oz), 0, true)]
    }

    fn dark_oak(&self, t: &mut Tree, tree_height: i32, origin: Pos) -> Vec<FoliageAttachment> {
        let (x, y, z) = origin;
        let mut attachments = Vec::new();
        for (dx, dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            self.place_below_trunk_block(t, (x + dx, y - 1, z + dz));
        }
        let lean = random_horizontal(t.random);
        let lean_height = tree_height - t.random.next_int_bounded(4);
        let mut lean_steps = 2 - t.random.next_int_bounded(3);
        let (mut tx, mut tz) = (x, z);
        let ey = y + tree_height - 1;
        for dy in 0..tree_height {
            if dy >= lean_height && lean_steps > 0 {
                tx += lean.0;
                tz += lean.1;
                lean_steps -= 1;
            }
            let yy = y + dy;
            if t.is_air_or_leaves((tx, yy, tz)) {
                self.place_log(t, (tx, yy, tz));
                self.place_log(t, (tx + 1, yy, tz));
                self.place_log(t, (tx, yy, tz + 1));
                self.place_log(t, (tx + 1, yy, tz + 1));
            }
        }
        attachments.push(FoliageAttachment::new((tx, ey, tz), 0, true));
        for ox in -1..=2 {
            for oz in -1..=2 {
                if (!(0..=1).contains(&ox) || !(0..=1).contains(&oz))
                    && t.random.next_int_bounded(3) <= 0
                {
                    let length = t.random.next_int_bounded(3) + 2;
                    for branch_y in 0..length {
                        self.place_log(t, (x + ox, ey - branch_y - 1, z + oz));
                    }
                    attachments.push(FoliageAttachment::new((x + ox, ey, z + oz), 0, false));
                }
            }
        }
        attachments
    }

    #[allow(clippy::too_many_arguments)]
    fn place_branch(
        &self,
        t: &mut Tree,
        tree_height: i32,
        attachments: &mut Vec<FoliageAttachment>,
        log_pos: Pos,
        current_height: i32,
        dir: (i32, i32),
        branch_pos: i32,
        mut branch_steps: i32,
    ) {
        let mut height_along = current_height + branch_pos;
        let (mut lx, mut lz) = (log_pos.0, log_pos.2);
        let mut index = branch_pos;
        while index < tree_height && branch_steps > 0 {
            if index >= 1 {
                let placement_height = current_height + index;
                lx += dir.0;
                lz += dir.1;
                height_along = placement_height;
                if self.place_log(t, (lx, placement_height, lz)) {
                    height_along += 1;
                }
                attachments.push(FoliageAttachment::new((lx, placement_height, lz), 0, false));
            }
            index += 1;
            branch_steps -= 1;
        }
        if height_along - current_height > 1 {
            let foliage_pos = (lx, height_along, lz);
            attachments.push(FoliageAttachment::new(foliage_pos, 0, false));
            attachments.push(FoliageAttachment::new(
                (foliage_pos.0, foliage_pos.1 - 2, foliage_pos.2),
                0,
                false,
            ));
        }
    }

    fn cherry(&self, t: &mut Tree, tree_height: i32, origin: Pos) -> Vec<FoliageAttachment> {
        let Kind::Cherry {
            branch_count,
            branch_horizontal_length,
            start_min,
            start_max,
            end_offset,
        } = &self.kind
        else {
            unreachable!()
        };
        self.place_below_trunk_block(t, (origin.0, origin.1 - 1, origin.2));
        let uniform = |r: &mut FRandom, lo: i32, hi: i32| r.next_int_bounded(hi - lo + 1) + lo;
        let first = 0.max(tree_height - 1 + uniform(t.random, *start_min, *start_max));
        let mut second = 0.max(tree_height - 1 + uniform(t.random, *start_min, *start_max - 1));
        if second >= first {
            second += 1;
        }
        let count = branch_count.sample(t.random);
        let middle = count == 3;
        let both = count >= 2;
        let trunk_height = if middle {
            tree_height
        } else if both {
            first.max(second) + 1
        } else {
            first + 1
        };
        for y in 0..trunk_height {
            self.place_log(t, (origin.0, origin.1 + y, origin.2));
        }
        let mut attachments = Vec::new();
        if middle {
            attachments.push(FoliageAttachment::new(
                (origin.0, origin.1 + trunk_height, origin.2),
                0,
                false,
            ));
        }
        let tree_dir = random_horizontal(t.random);
        let sideways = match tree_dir {
            (0, _) => Axis::Z,
            _ => Axis::X,
        };
        let params = BranchParams {
            tree_height,
            origin,
            sideways,
            branch_end: end_offset,
            horizontal_length: branch_horizontal_length,
        };
        attachments.push(self.cherry_branch(t, &params, tree_dir, first, first < trunk_height - 1));
        if both {
            attachments.push(self.cherry_branch(
                t,
                &params,
                (-tree_dir.0, -tree_dir.1),
                second,
                second < trunk_height - 1,
            ));
        }
        attachments
    }

    fn cherry_branch(
        &self,
        t: &mut Tree,
        p: &BranchParams,
        dir: (i32, i32),
        offset_from_origin: i32,
        middle_continues_upwards: bool,
    ) -> FoliageAttachment {
        let mut log = (p.origin.0, p.origin.1 + offset_from_origin, p.origin.2);
        let end_offset = p.tree_height - 1 + p.branch_end.sample(t.random);
        let extend = middle_continues_upwards || end_offset < offset_from_origin;
        let distance = p.horizontal_length.sample(t.random) + i32::from(extend);
        let end = (
            p.origin.0 + dir.0 * distance,
            p.origin.1 + end_offset,
            p.origin.2 + dir.1 * distance,
        );
        for _ in 0..if extend { 2 } else { 1 } {
            log = (log.0 + dir.0, log.1, log.2 + dir.1);
            self.place_log_axis(t, log, p.sideways);
        }
        let vertical = if end.1 > log.1 { 1 } else { -1 };
        loop {
            let distance = (log.0 - end.0).abs() + (log.1 - end.1).abs() + (log.2 - end.2).abs();
            if distance == 0 {
                return FoliageAttachment::new((end.0, end.1 + 1, end.2), 0, false);
            }
            let chance = (end.1 - log.1).abs() as f32 / distance as f32;
            let grow_vertically = t.random.next_float() < chance;
            if grow_vertically {
                log.1 += vertical;
            } else {
                log = (log.0 + dir.0, log.1, log.2 + dir.1);
            }
            self.place_log_axis(
                t,
                log,
                if grow_vertically {
                    Axis::Keep
                } else {
                    p.sideways
                },
            );
        }
    }

    fn fancy(&self, t: &mut Tree, tree_height: i32, origin: Pos) -> Vec<FoliageAttachment> {
        let height = tree_height + 2;
        let trunk_height = jmath::floor(height as f64 * 0.618);
        self.place_below_trunk_block(t, (origin.0, origin.1 - 1, origin.2));
        let clusters_per_y = 1.min(jmath::floor(1.382 + (1.0 * height as f64 / 13.0).powf(2.0)));
        let trunk_top = origin.1 + trunk_height;
        let mut relative_y = height - 5;
        let mut coords: Vec<(FoliageAttachment, i32)> = vec![(
            FoliageAttachment::new((origin.0, origin.1 + relative_y, origin.2), 0, false),
            trunk_top,
        )];
        while relative_y >= 0 {
            let shape = tree_shape(height, relative_y);
            if shape >= 0.0 {
                for _ in 0..clusters_per_y {
                    let radius = 1.0 * shape as f64 * (t.random.next_float() as f64 + 0.328);
                    let angle = (t.random.next_float() * 2.0f32) as f64 * std::f64::consts::PI;
                    let x = radius * angle.sin() + 0.5;
                    let z = radius * angle.cos() + 0.5;
                    let check_start = (
                        origin.0 + jmath::floor(x),
                        origin.1 + relative_y - 1,
                        origin.2 + jmath::floor(z),
                    );
                    let check_end = (check_start.0, check_start.1 + 5, check_start.2);
                    if self.make_limb(t, check_start, check_end, false) {
                        let dx = origin.0 - check_start.0;
                        let dz = origin.2 - check_start.2;
                        let branch_height =
                            check_start.1 as f64 - ((dx * dx + dz * dz) as f64).sqrt() * 0.381;
                        let branch_top = if branch_height > trunk_top as f64 {
                            trunk_top
                        } else {
                            branch_height as i32
                        };
                        let base = (origin.0, branch_top, origin.2);
                        if self.make_limb(t, base, check_start, false) {
                            coords.push((FoliageAttachment::new(check_start, 0, false), base.1));
                        }
                    }
                }
            }
            relative_y -= 1;
        }
        self.make_limb(
            t,
            origin,
            (origin.0, origin.1 + trunk_height, origin.2),
            true,
        );
        for (a, branch_base) in &coords {
            let base = (origin.0, *branch_base, origin.2);
            if base != a.pos && trim_branches(height, *branch_base - origin.1) {
                self.make_limb(t, base, a.pos, true);
            }
        }
        coords
            .into_iter()
            .filter(|(_, base)| trim_branches(height, base - origin.1))
            .map(|(a, _)| a)
            .collect()
    }

    fn make_limb(&self, t: &mut Tree, start: Pos, end: Pos, place: bool) -> bool {
        if !place && start == end {
            return true;
        }
        let delta = (end.0 - start.0, end.1 - start.1, end.2 - start.2);
        let steps = delta.0.abs().max(delta.1.abs().max(delta.2.abs()));
        let dx = delta.0 as f32 / steps as f32;
        let dy = delta.1 as f32 / steps as f32;
        let dz = delta.2 as f32 / steps as f32;
        for i in 0..=steps {
            let p = (
                start.0 + (0.5f32 + i as f32 * dx).floor() as i32,
                start.1 + (0.5f32 + i as f32 * dy).floor() as i32,
                start.2 + (0.5f32 + i as f32 * dz).floor() as i32,
            );
            if place {
                self.place_log_axis(t, p, log_axis(start, p));
            } else if !self.is_free(t, p) {
                return false;
            }
        }
        true
    }
}

struct BranchParams<'a> {
    tree_height: i32,
    origin: Pos,
    sideways: Axis,
    branch_end: &'a IntProvider,
    horizontal_length: &'a IntProvider,
}

fn log_axis(start: Pos, p: Pos) -> Axis {
    let xd = (p.0 - start.0).abs();
    let zd = (p.2 - start.2).abs();
    let max = xd.max(zd);
    if max > 0 {
        if xd == max { Axis::X } else { Axis::Z }
    } else {
        Axis::Y
    }
}

fn trim_branches(height: i32, local_y: i32) -> bool {
    local_y as f64 >= height as f64 * 0.2
}

fn tree_shape(height: i32, y: i32) -> f32 {
    if (y as f32) < height as f32 * 0.3f32 {
        return -1.0;
    }
    let radius = height as f32 / 2.0f32;
    let adjacent = radius - y as f32;
    let mut distance = ((radius * radius - adjacent * adjacent) as f64).sqrt() as f32;
    if adjacent == 0.0 {
        distance = radius;
    } else if adjacent.abs() >= radius {
        return 0.0;
    }
    distance * 0.5f32
}
