//! Постановка частей крепости (`StrongholdPieces`): коридоры, комнаты, библиотека, портальная комната.

use super::bbox::BoundingBox;
use super::piece::{Piece, PieceData, StrongholdExtra};
use super::toolkit::{Frame, Toolkit};
use crate::blocks::StateId;
use crate::features::FRandom;
use crate::features::level::FeatureLevel;
use crate::random::Random;

/// Камни крепости: общий набор состояний.
struct Stones {
    air: StateId,
    brick: StateId,
    cracked: StateId,
    mossy: StateId,
    infested: StateId,
}

/// `SmoothStoneSelector`: на краю случайный вид кирпича, внутри пещерный воздух.
fn smooth_stone(stones: &Stones, random: &mut FRandom, edge: bool) -> StateId {
    if edge {
        let selection = random.next_float();
        if selection < 0.2 {
            stones.cracked
        } else if selection < 0.5 {
            stones.mossy
        } else if selection < 0.55 {
            stones.infested
        } else {
            stones.brick
        }
    } else {
        stones.air
    }
}

#[allow(clippy::too_many_arguments)]
fn stone_box(
    tk: &mut Toolkit,
    stones: &Stones,
    random: &mut FRandom,
    skip_air: bool,
    x0: i32,
    y0: i32,
    z0: i32,
    x1: i32,
    y1: i32,
    z1: i32,
) {
    tk.generate_box_with(
        x0,
        y0,
        z0,
        x1,
        y1,
        z1,
        skip_air,
        random,
        &mut |r, _, _, _, edge| smooth_stone(stones, r, edge),
    );
}

/// `generateSmallDoor`: 0 проем, 1 деревянная, 2 решетка, 3 железная дверь.
fn small_door(tk: &mut Toolkit, stones: &Stones, door: u8, x: i32, y: i32, z: i32) {
    let air = stones.air;
    let brick = stones.brick;
    match door {
        0 => tk.generate_box(x, y, z, x + 2, y + 2, z, air, air, false),
        1 | 3 => {
            for (dx, dy) in [(0, 0), (0, 1), (0, 2), (1, 2), (2, 2), (2, 1), (2, 0)] {
                tk.place_block(brick, x + dx, y + dy, z);
            }
            let name = if door == 1 { "oak_door" } else { "iron_door" };
            let lower = tk.state(&format!("minecraft:{name}"));
            let upper = tk.state(&format!("minecraft:{name}[half=upper]"));
            tk.place_block(lower, x + 1, y, z);
            tk.place_block(upper, x + 1, y + 1, z);
            if door == 3 {
                let north = tk.state("minecraft:stone_button[facing=north]");
                let south = tk.state("minecraft:stone_button[facing=south]");
                tk.place_block(north, x + 2, y + 1, z + 1);
                tk.place_block(south, x + 2, y + 1, z - 1);
            }
        }
        _ => {
            tk.place_block(air, x + 1, y, z);
            tk.place_block(air, x + 1, y + 1, z);
            let west = tk.state("minecraft:iron_bars[west=true]");
            let east = tk.state("minecraft:iron_bars[east=true]");
            let both = tk.state("minecraft:iron_bars[east=true,west=true]");
            tk.place_block(west, x, y, z);
            tk.place_block(west, x, y + 1, z);
            tk.place_block(both, x, y + 2, z);
            tk.place_block(both, x + 1, y + 2, z);
            tk.place_block(both, x + 2, y + 2, z);
            tk.place_block(east, x + 2, y + 1, z);
            tk.place_block(east, x + 2, y, z);
        }
    }
}

/// `postProcess` частей крепости.
pub fn post_process(
    piece: &mut Piece,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
) {
    let (door, mut extra) = match &piece.data {
        PieceData::Stronghold { door, extra } => (*door, extra.clone()),
        _ => unreachable!(),
    };
    let frame = Frame::of(piece);
    let orientation = piece.orientation;
    let bbox = piece.bbox;
    let mut tk = Toolkit::new(level, chunk_bb, frame);
    let stones = Stones {
        air: tk.state("minecraft:cave_air"),
        brick: tk.state("minecraft:stone_bricks"),
        cracked: tk.state("minecraft:cracked_stone_bricks"),
        mossy: tk.state("minecraft:mossy_stone_bricks"),
        infested: tk.state("minecraft:infested_stone_bricks"),
    };
    let air = stones.air;
    let tk = &mut tk;
    let sb = stones.brick;
    let slab = tk.state("minecraft:smooth_stone_slab");
    let opening = 0u8;
    match piece.kind {
        "shfc" => {
            let steps = if matches!(
                orientation,
                Some(super::bbox::Dir::North | super::bbox::Dir::South)
            ) {
                bbox.z_span()
            } else {
                bbox.x_span()
            };
            for i in 0..steps {
                for x in 0..=4 {
                    tk.place_block(sb, x, 0, i);
                }
                for y in 1..=3 {
                    tk.place_block(sb, 0, y, i);
                    tk.place_block(air, 1, y, i);
                    tk.place_block(air, 2, y, i);
                    tk.place_block(air, 3, y, i);
                    tk.place_block(sb, 4, y, i);
                }
                for x in 0..=4 {
                    tk.place_block(sb, x, 4, i);
                }
            }
        }
        "shcc" => {
            stone_box(tk, &stones, random, true, 0, 0, 0, 4, 4, 6);
            small_door(tk, &stones, door, 1, 1, 0);
            small_door(tk, &stones, opening, 1, 1, 6);
            tk.generate_box(3, 1, 2, 3, 1, 4, sb, sb, false);
            let brick_slab = tk.state("minecraft:stone_brick_slab");
            tk.place_block(brick_slab, 3, 1, 1);
            tk.place_block(brick_slab, 3, 1, 5);
            tk.place_block(brick_slab, 3, 2, 2);
            tk.place_block(brick_slab, 3, 2, 4);
            for z in 2..=4 {
                tk.place_block(brick_slab, 2, 1, z);
            }
            if let StrongholdExtra::ChestCorridor { placed } = &mut extra {
                let pos = tk.world_pos(3, 2, 3);
                if !*placed && tk.chunk_bb.is_inside(pos.0, pos.1, pos.2) {
                    *placed = true;
                    tk.create_chest(random, 3, 2, 3, "minecraft:chests/stronghold_corridor");
                }
            }
        }
        "sh5c" => {
            let StrongholdExtra::FiveCrossing {
                left_low,
                left_high,
                right_low,
                right_high,
            } = extra
            else {
                unreachable!()
            };
            stone_box(tk, &stones, random, true, 0, 0, 0, 9, 8, 10);
            small_door(tk, &stones, door, 4, 3, 0);
            if left_low {
                tk.generate_box(0, 3, 1, 0, 5, 3, air, air, false);
            }
            if right_low {
                tk.generate_box(9, 3, 1, 9, 5, 3, air, air, false);
            }
            if left_high {
                tk.generate_box(0, 5, 7, 0, 7, 9, air, air, false);
            }
            if right_high {
                tk.generate_box(9, 5, 7, 9, 7, 9, air, air, false);
            }
            tk.generate_box(5, 1, 10, 7, 3, 10, air, air, false);
            stone_box(tk, &stones, random, false, 1, 2, 1, 8, 2, 6);
            stone_box(tk, &stones, random, false, 4, 1, 5, 4, 4, 9);
            stone_box(tk, &stones, random, false, 8, 1, 5, 8, 4, 9);
            stone_box(tk, &stones, random, false, 1, 4, 7, 3, 4, 9);
            stone_box(tk, &stones, random, false, 1, 3, 5, 3, 3, 6);
            tk.generate_box(1, 3, 4, 3, 3, 4, slab, slab, false);
            tk.generate_box(1, 4, 6, 3, 4, 6, slab, slab, false);
            stone_box(tk, &stones, random, false, 5, 1, 7, 7, 1, 8);
            tk.generate_box(5, 1, 9, 7, 1, 9, slab, slab, false);
            tk.generate_box(5, 2, 7, 7, 2, 7, slab, slab, false);
            tk.generate_box(4, 5, 7, 4, 5, 9, slab, slab, false);
            tk.generate_box(8, 5, 7, 8, 5, 9, slab, slab, false);
            let double = tk.state("minecraft:smooth_stone_slab[type=double]");
            tk.generate_box(5, 5, 7, 7, 5, 9, double, double, false);
            let torch = tk.state("minecraft:wall_torch[facing=south]");
            tk.place_block(torch, 6, 5, 6);
        }
        "shlt" | "shrt" => {
            stone_box(tk, &stones, random, true, 0, 0, 0, 4, 4, 4);
            small_door(tk, &stones, door, 1, 1, 0);
            let north_or_east = matches!(
                orientation,
                Some(super::bbox::Dir::North | super::bbox::Dir::East)
            );
            let left = piece.kind == "shlt";
            // Левый поворот открывается на восток для севера/востока, правый наоборот.
            let east_side = north_or_east != left;
            if east_side {
                tk.generate_box(4, 1, 1, 4, 3, 3, air, air, false);
            } else {
                tk.generate_box(0, 1, 1, 0, 3, 3, air, air, false);
            }
        }
        "shli" => {
            let StrongholdExtra::Library { tall } = extra else {
                unreachable!()
            };
            library(tk, &stones, random, door, tall);
        }
        "shpr" => {
            let spawner = match &mut extra {
                StrongholdExtra::PortalRoom { spawner } => spawner,
                _ => unreachable!(),
            };
            portal_room(tk, &stones, random, spawner);
        }
        "shph" => {
            stone_box(tk, &stones, random, true, 0, 0, 0, 8, 4, 10);
            small_door(tk, &stones, door, 1, 1, 0);
            tk.generate_box(1, 1, 10, 3, 3, 10, air, air, false);
            for z in [1, 3, 7, 9] {
                stone_box(tk, &stones, random, false, 4, 1, z, 4, 3, z);
            }
            let ns = tk.state("minecraft:iron_bars[north=true,south=true]");
            let nse = tk.state("minecraft:iron_bars[north=true,south=true,east=true]");
            let we = tk.state("minecraft:iron_bars[west=true,east=true]");
            for y in 1..=3 {
                tk.place_block(ns, 4, y, 4);
                tk.place_block(nse, 4, y, 5);
                tk.place_block(ns, 4, y, 6);
                tk.place_block(we, 5, y, 5);
                tk.place_block(we, 6, y, 5);
                tk.place_block(we, 7, y, 5);
            }
            tk.place_block(ns, 4, 3, 2);
            tk.place_block(ns, 4, 3, 8);
            let bottom = tk.state("minecraft:iron_door[facing=west]");
            let top = tk.state("minecraft:iron_door[facing=west,half=upper]");
            tk.place_block(bottom, 4, 1, 2);
            tk.place_block(top, 4, 2, 2);
            tk.place_block(bottom, 4, 1, 8);
            tk.place_block(top, 4, 2, 8);
        }
        "shrc" => {
            let StrongholdExtra::RoomCrossing { kind } = extra else {
                unreachable!()
            };
            room_crossing(tk, &stones, random, door, kind);
        }
        "shsd" | "shstart" => {
            stone_box(tk, &stones, random, true, 0, 0, 0, 4, 10, 4);
            small_door(
                tk,
                &stones,
                if piece.kind == "shstart" {
                    opening
                } else {
                    door
                },
                1,
                7,
                0,
            );
            small_door(tk, &stones, opening, 1, 1, 4);
            for (x, y, z, is_slab) in [
                (2, 6, 1, false),
                (1, 5, 1, false),
                (1, 6, 1, true),
                (1, 5, 2, false),
                (1, 4, 3, false),
                (1, 5, 3, true),
                (2, 4, 3, false),
                (3, 3, 3, false),
                (3, 4, 3, true),
                (3, 3, 2, false),
                (3, 2, 1, false),
                (3, 3, 1, true),
                (2, 2, 1, false),
                (1, 1, 1, false),
                (1, 2, 1, true),
                (1, 1, 2, false),
                (1, 1, 3, true),
            ] {
                tk.place_block(if is_slab { slab } else { sb }, x, y, z);
            }
        }
        "shs" => {
            let StrongholdExtra::Straight { left, right } = extra else {
                unreachable!()
            };
            stone_box(tk, &stones, random, true, 0, 0, 0, 4, 4, 6);
            small_door(tk, &stones, door, 1, 1, 0);
            small_door(tk, &stones, opening, 1, 1, 6);
            let east = tk.state("minecraft:wall_torch[facing=east]");
            let west = tk.state("minecraft:wall_torch[facing=west]");
            tk.maybe_generate_block(random, 0.1, 1, 2, 1, east);
            tk.maybe_generate_block(random, 0.1, 3, 2, 1, west);
            tk.maybe_generate_block(random, 0.1, 1, 2, 5, east);
            tk.maybe_generate_block(random, 0.1, 3, 2, 5, west);
            if left {
                tk.generate_box(0, 1, 2, 0, 3, 4, air, air, false);
            }
            if right {
                tk.generate_box(4, 1, 2, 4, 3, 4, air, air, false);
            }
        }
        "shssd" => {
            stone_box(tk, &stones, random, true, 0, 0, 0, 4, 10, 7);
            small_door(tk, &stones, door, 1, 7, 0);
            small_door(tk, &stones, opening, 1, 1, 7);
            let stairs = tk.state("minecraft:cobblestone_stairs[facing=south]");
            for i in 0..6 {
                for x in 1..=3 {
                    tk.place_block(stairs, x, 6 - i, 1 + i);
                }
                if i < 5 {
                    for x in 1..=3 {
                        tk.place_block(sb, x, 5 - i, 1 + i);
                    }
                }
            }
        }
        _ => {}
    }
    piece.data = PieceData::Stronghold { door, extra };
}

fn room_crossing(tk: &mut Toolkit, stones: &Stones, random: &mut FRandom, door: u8, kind: i32) {
    let air = stones.air;
    let sb = stones.brick;
    stone_box(tk, stones, random, true, 0, 0, 0, 10, 6, 10);
    small_door(tk, stones, door, 4, 1, 0);
    tk.generate_box(4, 1, 10, 6, 3, 10, air, air, false);
    tk.generate_box(0, 1, 4, 0, 3, 6, air, air, false);
    tk.generate_box(10, 1, 4, 10, 3, 6, air, air, false);
    let cobble = tk.state("minecraft:cobblestone");
    let planks = tk.state("minecraft:oak_planks");
    match kind {
        0 => {
            for y in 1..=3 {
                tk.place_block(sb, 5, y, 5);
            }
            for (facing, x, z) in [
                ("west", 4, 5),
                ("east", 6, 5),
                ("south", 5, 4),
                ("north", 5, 6),
            ] {
                let torch = tk.state(&format!("minecraft:wall_torch[facing={facing}]"));
                tk.place_block(torch, x, 3, z);
            }
            let slab = tk.state("minecraft:smooth_stone_slab");
            for (x, z) in [
                (4, 4),
                (4, 5),
                (4, 6),
                (6, 4),
                (6, 5),
                (6, 6),
                (5, 4),
                (5, 6),
            ] {
                tk.place_block(slab, x, 1, z);
            }
        }
        1 => {
            for i in 0..5 {
                tk.place_block(sb, 3, 1, 3 + i);
                tk.place_block(sb, 7, 1, 3 + i);
                tk.place_block(sb, 3 + i, 1, 3);
                tk.place_block(sb, 3 + i, 1, 7);
            }
            for y in 1..=3 {
                tk.place_block(sb, 5, y, 5);
            }
            let water = tk.state("minecraft:water");
            tk.place_block(water, 5, 4, 5);
        }
        2 => {
            for z in 1..=9 {
                tk.place_block(cobble, 1, 3, z);
                tk.place_block(cobble, 9, 3, z);
            }
            for x in 1..=9 {
                tk.place_block(cobble, x, 3, 1);
                tk.place_block(cobble, x, 3, 9);
            }
            for (x, y, z) in [
                (5, 1, 4),
                (5, 1, 6),
                (5, 3, 4),
                (5, 3, 6),
                (4, 1, 5),
                (6, 1, 5),
                (4, 3, 5),
                (6, 3, 5),
            ] {
                tk.place_block(cobble, x, y, z);
            }
            for y in 1..=3 {
                tk.place_block(cobble, 4, y, 4);
                tk.place_block(cobble, 6, y, 4);
                tk.place_block(cobble, 4, y, 6);
                tk.place_block(cobble, 6, y, 6);
            }
            let torch = tk.state("minecraft:wall_torch");
            tk.place_block(torch, 5, 3, 5);
            for z in 2..=8 {
                tk.place_block(planks, 2, 3, z);
                tk.place_block(planks, 3, 3, z);
                if z <= 3 || z >= 7 {
                    for x in 4..=6 {
                        tk.place_block(planks, x, 3, z);
                    }
                }
                tk.place_block(planks, 7, 3, z);
                tk.place_block(planks, 8, 3, z);
            }
            let ladder = tk.state("minecraft:ladder[facing=west]");
            for y in 1..=3 {
                tk.place_block(ladder, 9, y, 3);
            }
            tk.create_chest(random, 3, 4, 8, "minecraft:chests/stronghold_crossing");
        }
        // Типы 3 и 4 ничего не добавляют.
        _ => {}
    }
}

fn library(tk: &mut Toolkit, stones: &Stones, random: &mut FRandom, door: u8, tall: bool) {
    let planks = tk.state("minecraft:oak_planks");
    let shelf = tk.state("minecraft:bookshelf");
    let height = if tall { 11 } else { 6 };
    stone_box(tk, stones, random, true, 0, 0, 0, 13, height - 1, 14);
    small_door(tk, stones, door, 4, 1, 0);
    let web = tk.state("minecraft:cobweb");
    tk.generate_maybe_box(random, 0.07, 2, 1, 1, 11, 4, 13, web, web, false, false);
    for d in 1..=13 {
        if (d - 1) % 4 == 0 {
            tk.generate_box(1, 1, d, 1, 4, d, planks, planks, false);
            tk.generate_box(12, 1, d, 12, 4, d, planks, planks, false);
            let east = tk.state("minecraft:wall_torch[facing=east]");
            let west = tk.state("minecraft:wall_torch[facing=west]");
            tk.place_block(east, 2, 3, d);
            tk.place_block(west, 11, 3, d);
            if tall {
                tk.generate_box(1, 6, d, 1, 9, d, planks, planks, false);
                tk.generate_box(12, 6, d, 12, 9, d, planks, planks, false);
            }
        } else {
            tk.generate_box(1, 1, d, 1, 4, d, shelf, shelf, false);
            tk.generate_box(12, 1, d, 12, 4, d, shelf, shelf, false);
            if tall {
                tk.generate_box(1, 6, d, 1, 9, d, shelf, shelf, false);
                tk.generate_box(12, 6, d, 12, 9, d, shelf, shelf, false);
            }
        }
    }
    let mut d = 3;
    while d < 12 {
        tk.generate_box(3, 1, d, 4, 3, d, shelf, shelf, false);
        tk.generate_box(6, 1, d, 7, 3, d, shelf, shelf, false);
        tk.generate_box(9, 1, d, 10, 3, d, shelf, shelf, false);
        d += 2;
    }
    if tall {
        tk.generate_box(1, 5, 1, 3, 5, 13, planks, planks, false);
        tk.generate_box(10, 5, 1, 12, 5, 13, planks, planks, false);
        tk.generate_box(4, 5, 1, 9, 5, 2, planks, planks, false);
        tk.generate_box(4, 5, 12, 9, 5, 13, planks, planks, false);
        tk.place_block(planks, 9, 5, 11);
        tk.place_block(planks, 8, 5, 11);
        tk.place_block(planks, 9, 5, 10);
        let we_fence = tk.state("minecraft:oak_fence[west=true,east=true]");
        let ns_fence = tk.state("minecraft:oak_fence[north=true,south=true]");
        tk.generate_box(3, 6, 3, 3, 6, 11, ns_fence, ns_fence, false);
        tk.generate_box(10, 6, 3, 10, 6, 9, ns_fence, ns_fence, false);
        tk.generate_box(4, 6, 2, 9, 6, 2, we_fence, we_fence, false);
        tk.generate_box(4, 6, 12, 7, 6, 12, we_fence, we_fence, false);
        let ne = tk.state("minecraft:oak_fence[north=true,east=true]");
        let se = tk.state("minecraft:oak_fence[south=true,east=true]");
        let nw = tk.state("minecraft:oak_fence[north=true,west=true]");
        let sw = tk.state("minecraft:oak_fence[south=true,west=true]");
        tk.place_block(ne, 3, 6, 2);
        tk.place_block(se, 3, 6, 12);
        tk.place_block(nw, 10, 6, 2);
        for i in 0..=2 {
            tk.place_block(sw, 8 + i, 6, 12 - i);
            if i != 2 {
                tk.place_block(ne, 8 + i, 6, 11 - i);
            }
        }
        let ladder = tk.state("minecraft:ladder[facing=south]");
        for y in 1..=7 {
            tk.place_block(ladder, 10, y, 13);
        }
        let e_fence = tk.state("minecraft:oak_fence[east=true]");
        let w_fence = tk.state("minecraft:oak_fence[west=true]");
        tk.place_block(e_fence, 6, 9, 7);
        tk.place_block(w_fence, 7, 9, 7);
        tk.place_block(e_fence, 6, 8, 7);
        tk.place_block(w_fence, 7, 8, 7);
        let nswe = tk.state("minecraft:oak_fence[north=true,south=true,west=true,east=true]");
        tk.place_block(nswe, 6, 7, 7);
        tk.place_block(nswe, 7, 7, 7);
        tk.place_block(e_fence, 5, 7, 7);
        tk.place_block(w_fence, 8, 7, 7);
        let en = tk.state("minecraft:oak_fence[east=true,north=true]");
        let es = tk.state("minecraft:oak_fence[east=true,south=true]");
        let wn = tk.state("minecraft:oak_fence[west=true,north=true]");
        let ws = tk.state("minecraft:oak_fence[west=true,south=true]");
        tk.place_block(en, 6, 7, 6);
        tk.place_block(es, 6, 7, 8);
        tk.place_block(wn, 7, 7, 6);
        tk.place_block(ws, 7, 7, 8);
        let torch = tk.state("minecraft:torch");
        for (x, y, z) in [
            (5, 8, 7),
            (8, 8, 7),
            (6, 8, 6),
            (6, 8, 8),
            (7, 8, 6),
            (7, 8, 8),
        ] {
            tk.place_block(torch, x, y, z);
        }
    }
    tk.create_chest(random, 3, 3, 5, "minecraft:chests/stronghold_library");
    if tall {
        tk.place_block(stones.air, 12, 9, 1);
        tk.create_chest(random, 12, 8, 1, "minecraft:chests/stronghold_library");
    }
}

fn portal_room(tk: &mut Toolkit, stones: &Stones, random: &mut FRandom, spawner: &mut bool) {
    stone_box(tk, stones, random, false, 0, 0, 0, 10, 7, 15);
    small_door(tk, stones, 2, 4, 1, 0);
    for (x0, y0, z0, x1, y1, z1) in [
        (1, 6, 1, 1, 6, 14),
        (9, 6, 1, 9, 6, 14),
        (2, 6, 1, 8, 6, 2),
        (2, 6, 14, 8, 6, 14),
        (1, 1, 1, 2, 1, 4),
        (8, 1, 1, 9, 1, 4),
    ] {
        stone_box(tk, stones, random, false, x0, y0, z0, x1, y1, z1);
    }
    let lava = tk.state("minecraft:lava");
    tk.generate_box(1, 1, 1, 1, 1, 3, lava, lava, false);
    tk.generate_box(9, 1, 1, 9, 1, 3, lava, lava, false);
    stone_box(tk, stones, random, false, 3, 1, 8, 7, 1, 12);
    tk.generate_box(4, 1, 9, 6, 1, 11, lava, lava, false);
    let ns_bars = tk.state("minecraft:iron_bars[north=true,south=true]");
    let we_bars = tk.state("minecraft:iron_bars[west=true,east=true]");
    let mut z = 3;
    while z < 14 {
        tk.generate_box(0, 3, z, 0, 4, z, ns_bars, ns_bars, false);
        tk.generate_box(10, 3, z, 10, 4, z, ns_bars, ns_bars, false);
        z += 2;
    }
    let mut x = 2;
    while x < 9 {
        tk.generate_box(x, 3, 15, x, 4, 15, we_bars, we_bars, false);
        x += 2;
    }
    let stairs = tk.state("minecraft:stone_brick_stairs[facing=north]");
    stone_box(tk, stones, random, false, 4, 1, 5, 6, 1, 7);
    stone_box(tk, stones, random, false, 4, 2, 6, 6, 2, 7);
    stone_box(tk, stones, random, false, 4, 3, 7, 6, 3, 7);
    for x in 4..=6 {
        tk.place_block(stairs, x, 1, 4);
        tk.place_block(stairs, x, 2, 5);
        tk.place_block(stairs, x, 3, 6);
    }
    let mut eyes = [false; 12];
    let mut all_eyes = true;
    for eye in eyes.iter_mut() {
        *eye = random.next_float() > 0.9;
        all_eyes &= *eye;
    }
    let frames = [
        ("north", 4, 8),
        ("north", 5, 8),
        ("north", 6, 8),
        ("south", 4, 12),
        ("south", 5, 12),
        ("south", 6, 12),
        ("east", 3, 9),
        ("east", 3, 10),
        ("east", 3, 11),
        ("west", 7, 9),
        ("west", 7, 10),
        ("west", 7, 11),
    ];
    for (i, (facing, x, z)) in frames.iter().enumerate() {
        let frame = tk.state(&format!(
            "minecraft:end_portal_frame[facing={facing},eye={}]",
            eyes[i]
        ));
        tk.place_block(frame, *x, 3, *z);
    }
    if all_eyes {
        let portal = tk.state("minecraft:end_portal");
        for z in 9..=11 {
            for x in 4..=6 {
                tk.place_block(portal, x, 3, z);
            }
        }
    }
    if !*spawner {
        let pos = tk.world_pos(5, 3, 6);
        if tk.chunk_bb.is_inside(pos.0, pos.1, pos.2) {
            *spawner = true;
            let spawner_state = tk.state("minecraft:spawner");
            crate::features::template::set_block(tk.level, pos, spawner_state, 2);
            tk.level.set_spawner_mob(pos, "minecraft:silverfish");
        }
    }
}
