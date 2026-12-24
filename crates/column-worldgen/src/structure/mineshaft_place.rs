//! Постановка частей шахты (`MineshaftPieces`): комнаты, коридоры, перекрестки, лестницы.

use std::collections::HashSet;
use std::sync::Arc;

use super::bbox::BoundingBox;
use super::piece::{MineshaftPart, Piece, PieceData};
use super::place::PlaceEnv;
use super::toolkit::{Frame, Toolkit};
use crate::blocks::StateId;
use crate::data::full_id;
use crate::features::FRandom;
use crate::features::level::{FeatureLevel, flag};
use crate::features::spawned;
use crate::features::template::set_block;
use crate::nbt::Tag;
use crate::random::Random;

type Pos = (i32, i32, i32);

/// Состояния типа шахты: доски, бревно, забор.
struct Wood {
    planks: StateId,
    log: StateId,
    fence: StateId,
}

fn is_liquid(level: &FeatureLevel, s: StateId) -> bool {
    matches!(
        level.data.reg.name(s),
        "minecraft:water" | "minecraft:lava" | "minecraft:bubble_column"
    )
}

/// `MineShaftPiece.isInInvalidLocation`.
fn in_invalid_location(
    piece: &Piece,
    level: &mut FeatureLevel,
    chunk_bb: &BoundingBox,
    blocking: &HashSet<String>,
) -> bool {
    let b = piece.bbox;
    let x0 = (b.min_x - 1).max(chunk_bb.min_x);
    let y0 = (b.min_y - 1).max(chunk_bb.min_y);
    let z0 = (b.min_z - 1).max(chunk_bb.min_z);
    let x1 = (b.max_x + 1).min(chunk_bb.max_x);
    let y1 = (b.max_y + 1).min(chunk_bb.max_y);
    let z1 = (b.max_z + 1).min(chunk_bb.max_z);
    let biome = level.biome((x0 + x1) / 2, (y0 + y1) / 2, (z0 + z1) / 2);
    if blocking.contains(&full_id(biome)) {
        return true;
    }
    let liquid = |level: &FeatureLevel, x, y, z| is_liquid(level, level.get(x, y, z));
    for x in x0..=x1 {
        for z in z0..=z1 {
            if liquid(level, x, y0, z) || liquid(level, x, y1, z) {
                return true;
            }
        }
    }
    for x in x0..=x1 {
        for y in y0..=y1 {
            if liquid(level, x, y, z0) || liquid(level, x, y, z1) {
                return true;
            }
        }
    }
    for z in z0..=z1 {
        for y in y0..=y1 {
            if liquid(level, x0, y, z) || liquid(level, x1, y, z) {
                return true;
            }
        }
    }
    false
}

/// `setPlanksBlock`.
fn set_planks(tk: &mut Toolkit, planks: StateId, x: i32, y: i32, z: i32) {
    if tk.is_interior(x, y, z) {
        let pos = tk.world_pos(x, y, z);
        let existing = tk.level.get(pos.0, pos.1, pos.2);
        if !tk.level.data.has(existing, flag::STURDY_UP) {
            set_block(tk.level, pos, planks, 2);
        }
    }
}

/// `isSupportingBox`.
fn is_supporting_box(tk: &Toolkit, x0: i32, x1: i32, y1: i32, z0: i32) -> bool {
    (x0..=x1).all(|x| !tk.level.data.is_air_state(tk.get_block(x, y1 + 1, z0)))
}

/// `placeSupport` коридора.
#[allow(clippy::too_many_arguments)]
fn place_support(
    tk: &mut Toolkit,
    wood: &Wood,
    cave_air: StateId,
    x0: i32,
    y0: i32,
    z: i32,
    y1: i32,
    x1: i32,
    random: &mut FRandom,
) {
    if !is_supporting_box(tk, x0, x1, y1, z) {
        return;
    }
    let west = with_property(tk, wood.fence, "west", "true");
    let east = with_property(tk, wood.fence, "east", "true");
    tk.generate_box(x0, y0, z, x0, y1 - 1, z, west, cave_air, false);
    tk.generate_box(x1, y0, z, x1, y1 - 1, z, east, cave_air, false);
    if random.next_int_bounded(4) == 0 {
        tk.generate_box(x0, y1, z, x0, y1, z, wood.planks, cave_air, false);
        tk.generate_box(x1, y1, z, x1, y1, z, wood.planks, cave_air, false);
    } else {
        tk.generate_box(x0, y1, z, x1, y1, z, wood.planks, cave_air, false);
        let south = tk.state("minecraft:wall_torch[facing=south]");
        let north = tk.state("minecraft:wall_torch[facing=north]");
        tk.maybe_generate_block(random, 0.05, x0 + 1, y1, z - 1, south);
        tk.maybe_generate_block(random, 0.05, x0 + 1, y1, z + 1, north);
    }
}

fn with_property(tk: &Toolkit, state: StateId, name: &str, value: &str) -> StateId {
    tk.level
        .data
        .reg
        .with_property(state, name, value)
        .unwrap_or(state)
}

/// `maybePlaceCobWeb`.
#[allow(clippy::too_many_arguments)]
fn maybe_place_cobweb(
    tk: &mut Toolkit,
    random: &mut FRandom,
    probability: f32,
    x: i32,
    y: i32,
    z: i32,
) {
    if tk.is_interior(x, y, z)
        && random.next_float() < probability
        && has_sturdy_neighbours(tk, x, y, z, 2)
    {
        let web = tk.state("minecraft:cobweb");
        tk.place_block(web, x, y, z);
    }
}

/// `hasSturdyNeighbours`: порядок `Direction.values()` (вниз, вверх, север, юг, запад, восток).
fn has_sturdy_neighbours(tk: &Toolkit, x: i32, y: i32, z: i32, count: i32) -> bool {
    const DIRS: [Pos; 6] = [
        (0, -1, 0),
        (0, 1, 0),
        (0, 0, -1),
        (0, 0, 1),
        (-1, 0, 0),
        (1, 0, 0),
    ];
    let world = tk.world_pos(x, y, z);
    let mut sturdy = 0;
    for d in DIRS {
        let p = (world.0 + d.0, world.1 + d.1, world.2 + d.2);
        if tk.chunk_bb.is_inside(p.0, p.1, p.2) {
            let s = tk.level.get(p.0, p.1, p.2);
            if tk.level.data.has(s, flag::sturdy_face((-d.0, -d.1, -d.2))) {
                sturdy += 1;
                if sturdy >= count {
                    return true;
                }
            }
        }
    }
    false
}

/// `fillPillarDownOrChainUp`.
fn fill_pillar_down_or_chain_up(
    tk: &mut Toolkit,
    wood: &Wood,
    pillar: StateId,
    x: i32,
    y: i32,
    z: i32,
) {
    let pos = tk.world_pos(x, y, z);
    if !tk.chunk_bb.is_inside(pos.0, pos.1, pos.2) {
        return;
    }
    let world_y = pos.1;
    let data = tk.level.data;
    let mut distance = 1;
    let mut check_below = true;
    let mut check_above = true;
    while check_below || check_above {
        if check_below {
            let p = (pos.0, world_y - distance, pos.2);
            let below = tk.level.get(p.0, p.1, p.2);
            let empty_below = tk.replaceable(below) && data.reg.name(below) != "minecraft:lava";
            if !empty_below && data.has(below, flag::STURDY_UP) {
                for y in world_y - distance + 1..world_y {
                    set_block(tk.level, (p.0, y, p.2), pillar, 2);
                }
                return;
            }
            check_below = distance <= 20 && empty_below && p.1 > tk.level.min_y() + 1;
        }
        if check_above {
            let p = (pos.0, world_y + distance, pos.2);
            let above = tk.level.get(p.0, p.1, p.2);
            let empty_above = tk.replaceable(above);
            // `Block.canSupportCenter(level, pos, DOWN)` и не падающий блок.
            if !empty_above
                && data.has(above, flag::STURDY_DOWN_CENTER)
                && !tk
                    .level
                    .data
                    .tag("minecraft:unstable_bottom_center")
                    .expect("тег блоков")[above as usize]
                && !is_falling_block(data.reg.name(above))
            {
                set_block(tk.level, (p.0, world_y + 1, p.2), wood.fence, 2);
                let chain = data
                    .reg
                    .default_state("minecraft:iron_chain")
                    .expect("цепь");
                for y in world_y + 2..world_y + distance {
                    set_block(tk.level, (p.0, y, p.2), chain, 2);
                }
                return;
            }
            check_above = distance <= 50 && empty_above && p.1 < tk.level.max_y();
        }
        distance += 1;
    }
}

/// Блоки-наследники `FallingBlock`: песок, гравий, наковальни, цементный порошок, яйцо дракона.
fn is_falling_block(name: &str) -> bool {
    matches!(
        name,
        "minecraft:sand"
            | "minecraft:red_sand"
            | "minecraft:gravel"
            | "minecraft:anvil"
            | "minecraft:chipped_anvil"
            | "minecraft:damaged_anvil"
            | "minecraft:dragon_egg"
    ) || name.ends_with("_concrete_powder")
}

/// `placeDoubleLowerOrUpperSupport`.
fn place_double_support(tk: &mut Toolkit, wood: &Wood, x: i32, y: i32, z: i32) {
    let plank_block = tk.level.data.reg.block_index_of(wood.planks);
    for dx in [0, 2] {
        let s = tk.get_block(x + dx, y, z);
        if tk.level.data.reg.block_index_of(s) == plank_block {
            fill_pillar_down_or_chain_up(tk, wood, wood.log, x + dx, y, z);
        }
    }
}

/// `MineShaftCorridor.createChest`: рельс и вагонетка с сундуком.
fn corridor_chest(tk: &mut Toolkit, random: &mut FRandom, x: i32, y: i32, z: i32) -> bool {
    let pos = tk.world_pos(x, y, z);
    if tk.chunk_bb.is_inside(pos.0, pos.1, pos.2)
        && tk.level.is_air(pos.0, pos.1, pos.2)
        && !tk.level.is_air(pos.0, pos.1 - 1, pos.2)
    {
        let shape = if random.next_bool() {
            "north_south"
        } else {
            "east_west"
        };
        let rail = tk.state(&format!("minecraft:rail[shape={shape}]"));
        tk.place_block(rail, x, y, z);
        let seed = random.next_long();
        let at = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
        let table = Tag::String("minecraft:chests/abandoned_mineshaft".into());
        let extra = vec![("LootTable", table), ("LootTableSeed", Tag::Long(seed))];
        let cart = spawned::record("minecraft:chest_minecart", at, 0.0, extra);
        tk.level.add_entity(cart);
        true
    } else {
        false
    }
}

/// `postProcess` частей шахты.
pub fn post_process(
    piece: &mut Piece,
    env: &PlaceEnv,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
) {
    let (mesa, mut part_mut) = match &piece.data {
        PieceData::Mineshaft { mesa, part } => (*mesa, part.clone()),
        _ => unreachable!(),
    };
    let blocking: Arc<HashSet<String>> = env.generator.mineshaft_blocking();
    let invalid = in_invalid_location(piece, level, chunk_bb, &blocking);
    if invalid {
        return;
    }
    let frame = Frame::of(piece);
    let b = piece.bbox;
    let mut tk = Toolkit::new(level, chunk_bb, frame);
    let prefix = if mesa { "dark_oak" } else { "oak" };
    let wood = Wood {
        planks: tk.state(&format!("minecraft:{prefix}_planks")),
        log: tk.state(&format!("minecraft:{prefix}_log")),
        fence: tk.state(&format!("minecraft:{prefix}_fence")),
    };
    // `canBeReplaced`: доски, бревно, забор и цепь не заменяются.
    {
        let reg = &tk.level.data.reg;
        let chain = reg.block_index("minecraft:iron_chain").expect("цепь");
        tk.blocked = vec![
            reg.block_index_of(wood.planks),
            reg.block_index_of(wood.log),
            reg.block_index_of(wood.fence),
            chain,
        ];
    }
    let cave_air = tk.state("minecraft:cave_air");
    let mut spider_placed = None;
    match &mut part_mut {
        MineshaftPart::Corridor {
            has_rails,
            spider,
            placed_spider: placed,
            num_sections,
        } => {
            let length = *num_sections * 5 - 1;
            tk.generate_box(0, 0, 0, 2, 1, length, cave_air, cave_air, false);
            tk.generate_maybe_box(
                random, 0.8, 0, 2, 0, 2, 2, length, cave_air, cave_air, false, false,
            );
            if *spider {
                let web = tk.state("minecraft:cobweb");
                tk.generate_maybe_box(
                    random, 0.6, 0, 0, 0, 2, 1, length, web, cave_air, false, true,
                );
            }
            let mut placed_spider = *placed;
            for section in 0..*num_sections {
                let z = 2 + section * 5;
                place_support(&mut tk, &wood, cave_air, 0, 0, z, 2, 2, random);
                for (p, x, dz) in [
                    (0.1, 0, -1),
                    (0.1, 2, -1),
                    (0.1, 0, 1),
                    (0.1, 2, 1),
                    (0.05, 0, -2),
                    (0.05, 2, -2),
                    (0.05, 0, 2),
                    (0.05, 2, 2),
                ] {
                    maybe_place_cobweb(&mut tk, random, p, x, 2, z + dz);
                }
                if random.next_int_bounded(100) == 0 {
                    corridor_chest(&mut tk, random, 2, 0, z - 1);
                }
                if random.next_int_bounded(100) == 0 {
                    corridor_chest(&mut tk, random, 0, 0, z + 1);
                }
                if *spider && !placed_spider {
                    let new_z = z - 1 + random.next_int_bounded(3);
                    let pos = tk.world_pos(1, 0, new_z);
                    if tk.chunk_bb.is_inside(pos.0, pos.1, pos.2) && tk.is_interior(1, 0, new_z) {
                        placed_spider = true;
                        let spawner = tk.state("minecraft:spawner");
                        set_block(tk.level, pos, spawner, 2);
                        tk.level.set_spawner_mob(pos, "minecraft:cave_spider");
                    }
                }
            }
            for x in 0..=2 {
                for z in 0..=length {
                    set_planks(&mut tk, wood.planks, x, -1, z);
                }
            }
            place_double_support(&mut tk, &wood, 0, -1, 2);
            if *num_sections > 1 {
                place_double_support(&mut tk, &wood, 0, -1, length - 2);
            }
            if *has_rails {
                let rail = tk.state("minecraft:rail[shape=north_south]");
                for z in 0..=length {
                    let floor = tk.get_block(1, -1, z);
                    if !tk.level.data.is_air_state(floor)
                        && tk.level.data.has(floor, flag::SOLID_RENDER)
                    {
                        let p = if tk.is_interior(1, 0, z) { 0.7 } else { 0.9 };
                        tk.maybe_generate_block(random, p, 1, 0, z, rail);
                    }
                }
            }
            *placed = placed_spider;
            spider_placed = Some(placed_spider);
        }
        MineshaftPart::Crossing { two_floored, .. } => {
            if *two_floored {
                tk.generate_box(
                    b.min_x + 1,
                    b.min_y,
                    b.min_z,
                    b.max_x - 1,
                    b.min_y + 3 - 1,
                    b.max_z,
                    cave_air,
                    cave_air,
                    false,
                );
                tk.generate_box(
                    b.min_x,
                    b.min_y,
                    b.min_z + 1,
                    b.max_x,
                    b.min_y + 3 - 1,
                    b.max_z - 1,
                    cave_air,
                    cave_air,
                    false,
                );
                tk.generate_box(
                    b.min_x + 1,
                    b.max_y - 2,
                    b.min_z,
                    b.max_x - 1,
                    b.max_y,
                    b.max_z,
                    cave_air,
                    cave_air,
                    false,
                );
                tk.generate_box(
                    b.min_x,
                    b.max_y - 2,
                    b.min_z + 1,
                    b.max_x,
                    b.max_y,
                    b.max_z - 1,
                    cave_air,
                    cave_air,
                    false,
                );
                tk.generate_box(
                    b.min_x + 1,
                    b.min_y + 3,
                    b.min_z + 1,
                    b.max_x - 1,
                    b.min_y + 3,
                    b.max_z - 1,
                    cave_air,
                    cave_air,
                    false,
                );
            } else {
                tk.generate_box(
                    b.min_x + 1,
                    b.min_y,
                    b.min_z,
                    b.max_x - 1,
                    b.max_y,
                    b.max_z,
                    cave_air,
                    cave_air,
                    false,
                );
                tk.generate_box(
                    b.min_x,
                    b.min_y,
                    b.min_z + 1,
                    b.max_x,
                    b.max_y,
                    b.max_z - 1,
                    cave_air,
                    cave_air,
                    false,
                );
            }
            let pillar = |tk: &mut Toolkit, x: i32, z: i32| {
                if !tk.level.data.is_air_state(tk.get_block(x, b.max_y + 1, z)) {
                    tk.generate_box(x, b.min_y, z, x, b.max_y, z, wood.planks, cave_air, false);
                }
            };
            pillar(&mut tk, b.min_x + 1, b.min_z + 1);
            pillar(&mut tk, b.min_x + 1, b.max_z - 1);
            pillar(&mut tk, b.max_x - 1, b.min_z + 1);
            pillar(&mut tk, b.max_x - 1, b.max_z - 1);
            let y = b.min_y - 1;
            for x in b.min_x..=b.max_x {
                for z in b.min_z..=b.max_z {
                    set_planks(&mut tk, wood.planks, x, y, z);
                }
            }
        }
        MineshaftPart::Room { entrances } => {
            tk.generate_box(
                b.min_x,
                b.min_y + 1,
                b.min_z,
                b.max_x,
                (b.min_y + 3).min(b.max_y),
                b.max_z,
                cave_air,
                cave_air,
                false,
            );
            for e in entrances.iter() {
                tk.generate_box(
                    e.min_x,
                    e.max_y - 2,
                    e.min_z,
                    e.max_x,
                    e.max_y,
                    e.max_z,
                    cave_air,
                    cave_air,
                    false,
                );
            }
            tk.generate_upper_half_sphere(
                b.min_x,
                b.min_y + 4,
                b.min_z,
                b.max_x,
                b.max_y,
                b.max_z,
                cave_air,
                false,
            );
        }
        MineshaftPart::Stairs => {
            tk.generate_box(0, 5, 0, 2, 7, 1, cave_air, cave_air, false);
            tk.generate_box(0, 0, 7, 2, 2, 8, cave_air, cave_air, false);
            for i in 0..5 {
                tk.generate_box(
                    0,
                    5 - i - if i < 4 { 1 } else { 0 },
                    2 + i,
                    2,
                    7 - i,
                    2 + i,
                    cave_air,
                    cave_air,
                    false,
                );
            }
        }
    }
    if let (
        Some(flag),
        PieceData::Mineshaft {
            part: MineshaftPart::Corridor { placed_spider, .. },
            ..
        },
    ) = (spider_placed, &mut piece.data)
    {
        *placed_spider = flag;
    }
}
