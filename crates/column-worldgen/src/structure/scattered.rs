//! Части "рассыпанных" построек (`ScatteredFeaturePiece`): пирамиды и болотная хижина.

use super::bbox::BoundingBox;
use super::piece::{Piece, PieceData};
use super::toolkit::{Frame, Toolkit};
use crate::features::FRandom;
use crate::features::finalize;
use crate::features::level::{FeatureLevel, Heightmap};
use crate::features::spawned;
use crate::features::template::Rotation;
use crate::features::template::rotate_state;
use crate::random::{LegacyRandom, PositionalRandom, Random};

type Pos = (i32, i32, i32);

/// `updateAverageGroundHeight`.
fn update_average_ground_height(
    piece: &mut Piece,
    level: &mut FeatureLevel,
    chunk_bb: &BoundingBox,
    offset: i32,
) -> bool {
    let PieceData::Scattered {
        height_position, ..
    } = &mut piece.data
    else {
        unreachable!()
    };
    if *height_position >= 0 {
        return true;
    }
    let (mut total, mut count) = (0, 0);
    let b = piece.bbox;
    for z in b.min_z..=b.max_z {
        for x in b.min_x..=b.max_x {
            if chunk_bb.is_inside(x, 64, z) {
                total += level.height(Heightmap::MotionBlockingNoLeaves, x, z);
                count += 1;
            }
        }
    }
    if count == 0 {
        return false;
    }
    *height_position = total / count;
    let dy = *height_position - piece.bbox.min_y + offset;
    piece.bbox.move_by(0, dy, 0);
    true
}

/// `updateHeightPositionToLowestGroundHeight`.
fn update_to_lowest_ground_height(
    piece: &mut Piece,
    level: &mut FeatureLevel,
    offset: i32,
) -> bool {
    let PieceData::Scattered {
        height_position, ..
    } = &mut piece.data
    else {
        unreachable!()
    };
    if *height_position >= 0 {
        return true;
    }
    let mut lowest = level.max_y() + 1;
    let mut found = false;
    let b = piece.bbox;
    for z in b.min_z..=b.max_z {
        for x in b.min_x..=b.max_x {
            lowest = lowest.min(level.height(Heightmap::MotionBlockingNoLeaves, x, z));
            found = true;
        }
    }
    if !found {
        return false;
    }
    *height_position = lowest;
    let dy = *height_position - piece.bbox.min_y + offset;
    piece.bbox.move_by(0, dy, 0);
    true
}

fn dims(piece: &Piece) -> (i32, i32, i32) {
    let PieceData::Scattered {
        width,
        height,
        depth,
        ..
    } = &piece.data
    else {
        unreachable!()
    };
    (*width, *height, *depth)
}

fn flags(piece: &mut Piece) -> &mut super::piece::ScatteredState {
    let PieceData::Scattered { state, .. } = &mut piece.data else {
        unreachable!()
    };
    state
}

/// `JungleTemplePiece.postProcess`.
pub fn jungle_temple(
    piece: &mut Piece,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
) {
    if !update_average_ground_height(piece, level, chunk_bb, 0) {
        return;
    }
    let (width, _, depth) = dims(piece);
    let frame = Frame::of(piece);
    let mut st = std::mem::take(flags(piece));
    let mut tk = Toolkit::new(level, chunk_bb, frame);
    let cobble = tk.state("minecraft:cobblestone");
    let mossy = tk.state("minecraft:mossy_cobblestone");
    let mut selector = move |r: &mut FRandom, _x: i32, _y: i32, _z: i32, _e: bool| {
        if r.next_float() < 0.4 { cobble } else { mossy }
    };
    macro_rules! stone {
        ($x0:expr, $y0:expr, $z0:expr, $x1:expr, $y1:expr, $z1:expr) => {
            tk.generate_box_with($x0, $y0, $z0, $x1, $y1, $z1, false, random, &mut selector)
        };
    }
    macro_rules! air {
        ($x0:expr, $y0:expr, $z0:expr, $x1:expr, $y1:expr, $z1:expr) => {
            tk.generate_air_box($x0, $y0, $z0, $x1, $y1, $z1)
        };
    }
    stone!(0, -4, 0, width - 1, 0, depth - 1);
    stone!(2, 1, 2, 9, 2, 2);
    stone!(2, 1, 12, 9, 2, 12);
    stone!(2, 1, 3, 2, 2, 11);
    stone!(9, 1, 3, 9, 2, 11);
    stone!(1, 3, 1, 10, 6, 1);
    stone!(1, 3, 13, 10, 6, 13);
    stone!(1, 3, 2, 1, 6, 12);
    stone!(10, 3, 2, 10, 6, 12);
    stone!(2, 3, 2, 9, 3, 12);
    stone!(2, 6, 2, 9, 6, 12);
    stone!(3, 7, 3, 8, 7, 11);
    stone!(4, 8, 4, 7, 8, 10);
    air!(3, 1, 3, 8, 2, 11);
    air!(4, 3, 6, 7, 3, 9);
    air!(2, 4, 2, 9, 5, 12);
    air!(4, 6, 5, 7, 6, 9);
    air!(5, 7, 6, 6, 7, 8);
    air!(5, 1, 2, 6, 2, 2);
    air!(5, 2, 12, 6, 2, 12);
    air!(5, 5, 1, 6, 5, 1);
    air!(5, 5, 13, 6, 5, 13);
    let a = tk.air();
    tk.place_block(a, 1, 5, 5);
    tk.place_block(a, 10, 5, 5);
    tk.place_block(a, 1, 5, 9);
    tk.place_block(a, 10, 5, 9);
    for z in [0, 14] {
        stone!(2, 4, z, 2, 5, z);
        stone!(4, 4, z, 4, 5, z);
        stone!(7, 4, z, 7, 5, z);
        stone!(9, 4, z, 9, 5, z);
    }
    stone!(5, 6, 0, 6, 6, 0);
    for x in [0, 11] {
        for z in (2..=12).step_by(2) {
            stone!(x, 4, z, x, 5, z);
        }
        stone!(x, 6, 5, x, 6, 5);
        stone!(x, 6, 9, x, 6, 9);
    }
    stone!(2, 7, 2, 2, 9, 2);
    stone!(9, 7, 2, 9, 9, 2);
    stone!(2, 7, 12, 2, 9, 12);
    stone!(9, 7, 12, 9, 9, 12);
    stone!(4, 9, 4, 4, 9, 4);
    stone!(7, 9, 4, 7, 9, 4);
    stone!(4, 9, 10, 4, 9, 10);
    stone!(7, 9, 10, 7, 9, 10);
    stone!(5, 9, 7, 6, 9, 7);
    let east = tk.state("minecraft:cobblestone_stairs[facing=east]");
    let west = tk.state("minecraft:cobblestone_stairs[facing=west]");
    let south = tk.state("minecraft:cobblestone_stairs[facing=south]");
    let north = tk.state("minecraft:cobblestone_stairs[facing=north]");
    tk.place_block(north, 5, 9, 6);
    tk.place_block(north, 6, 9, 6);
    tk.place_block(south, 5, 9, 8);
    tk.place_block(south, 6, 9, 8);
    tk.place_block(north, 4, 0, 0);
    tk.place_block(north, 5, 0, 0);
    tk.place_block(north, 6, 0, 0);
    tk.place_block(north, 7, 0, 0);
    tk.place_block(north, 4, 1, 8);
    tk.place_block(north, 4, 2, 9);
    tk.place_block(north, 4, 3, 10);
    tk.place_block(north, 7, 1, 8);
    tk.place_block(north, 7, 2, 9);
    tk.place_block(north, 7, 3, 10);
    stone!(4, 1, 9, 4, 1, 9);
    stone!(7, 1, 9, 7, 1, 9);
    stone!(4, 1, 10, 7, 2, 10);
    stone!(5, 4, 5, 6, 4, 5);
    tk.place_block(east, 4, 4, 5);
    tk.place_block(west, 7, 4, 5);
    for i in 0..4 {
        tk.place_block(south, 5, -i, 6 + i);
        tk.place_block(south, 6, -i, 6 + i);
        air!(5, -i, 7 + i, 6, -i, 9 + i);
    }
    air!(1, -3, 12, 10, -1, 13);
    air!(1, -3, 1, 3, -1, 13);
    air!(1, -3, 1, 9, -1, 5);
    for z in (1..=13).step_by(2) {
        stone!(1, -3, z, 1, -2, z);
    }
    for z in (2..=12).step_by(2) {
        stone!(1, -1, z, 3, -1, z);
    }
    stone!(2, -2, 1, 5, -2, 1);
    stone!(7, -2, 1, 9, -2, 1);
    stone!(6, -3, 1, 6, -3, 1);
    stone!(6, -1, 1, 6, -1, 1);
    let hook_e = tk.state("minecraft:tripwire_hook[facing=east,attached=true]");
    let hook_w = tk.state("minecraft:tripwire_hook[facing=west,attached=true]");
    let hook_n = tk.state("minecraft:tripwire_hook[facing=north,attached=true]");
    let hook_s = tk.state("minecraft:tripwire_hook[facing=south,attached=true]");
    let wire_ew = tk.state("minecraft:tripwire[east=true,west=true,attached=true]");
    let wire_ns = tk.state("minecraft:tripwire[north=true,south=true,attached=true]");
    tk.place_block(hook_e, 1, -3, 8);
    tk.place_block(hook_w, 4, -3, 8);
    tk.place_block(wire_ew, 2, -3, 8);
    tk.place_block(wire_ew, 3, -3, 8);
    let red_ns = tk.state("minecraft:redstone_wire[north=side,south=side]");
    for z in [7, 6, 5, 4, 3, 2] {
        tk.place_block(red_ns, 5, -3, z);
    }
    let red_nw = tk.state("minecraft:redstone_wire[north=side,west=side]");
    let red_ew = tk.state("minecraft:redstone_wire[east=side,west=side]");
    tk.place_block(red_nw, 5, -3, 1);
    tk.place_block(red_ew, 4, -3, 1);
    tk.place_block(mossy, 3, -3, 1);
    if !st.flags[2] {
        st.flags[2] = tk.create_dispenser(
            random,
            3,
            -2,
            1,
            "north",
            "minecraft:chests/jungle_temple_dispenser",
        );
    }
    let vine_s = tk.state("minecraft:vine[south=true]");
    tk.place_block(vine_s, 3, -2, 2);
    tk.place_block(hook_n, 7, -3, 1);
    tk.place_block(hook_s, 7, -3, 5);
    tk.place_block(wire_ns, 7, -3, 2);
    tk.place_block(wire_ns, 7, -3, 3);
    tk.place_block(wire_ns, 7, -3, 4);
    tk.place_block(red_ew, 8, -3, 6);
    let red_ws = tk.state("minecraft:redstone_wire[west=side,south=side]");
    tk.place_block(red_ws, 9, -3, 6);
    let red_ns_up = tk.state("minecraft:redstone_wire[north=side,south=up]");
    tk.place_block(red_ns_up, 9, -3, 5);
    tk.place_block(mossy, 9, -3, 4);
    tk.place_block(red_ns, 9, -2, 4);
    if !st.flags[3] {
        st.flags[3] = tk.create_dispenser(
            random,
            9,
            -2,
            3,
            "west",
            "minecraft:chests/jungle_temple_dispenser",
        );
    }
    let vine_e = tk.state("minecraft:vine[east=true]");
    tk.place_block(vine_e, 8, -1, 3);
    tk.place_block(vine_e, 8, -2, 3);
    if !st.flags[0] {
        st.flags[0] = tk.create_chest(random, 8, -3, 3, "minecraft:chests/jungle_temple");
    }
    for (x, y, z) in [
        (9, -3, 2),
        (8, -3, 1),
        (4, -3, 5),
        (5, -2, 5),
        (5, -1, 5),
        (6, -3, 5),
        (7, -2, 5),
        (7, -1, 5),
        (8, -3, 5),
    ] {
        tk.place_block(mossy, x, y, z);
    }
    stone!(9, -1, 1, 9, -1, 5);
    air!(8, -3, 8, 10, -1, 10);
    let chiseled = tk.state("minecraft:chiseled_stone_bricks");
    tk.place_block(chiseled, 8, -2, 11);
    tk.place_block(chiseled, 9, -2, 11);
    tk.place_block(chiseled, 10, -2, 11);
    let lever = tk.state("minecraft:lever[facing=north,face=wall]");
    tk.place_block(lever, 8, -2, 12);
    tk.place_block(lever, 9, -2, 12);
    tk.place_block(lever, 10, -2, 12);
    stone!(8, -3, 8, 8, -3, 10);
    stone!(10, -3, 8, 10, -3, 10);
    tk.place_block(mossy, 10, -2, 9);
    tk.place_block(red_ns, 8, -2, 9);
    tk.place_block(red_ns, 8, -2, 10);
    let red_all = tk.state("minecraft:redstone_wire[north=side,south=side,east=side,west=side]");
    tk.place_block(red_all, 10, -1, 9);
    let piston_up = tk.state("minecraft:sticky_piston[facing=up]");
    let piston_w = tk.state("minecraft:sticky_piston[facing=west]");
    tk.place_block(piston_up, 9, -2, 8);
    tk.place_block(piston_w, 10, -2, 8);
    tk.place_block(piston_w, 10, -1, 8);
    let repeater = tk.state("minecraft:repeater[facing=north]");
    tk.place_block(repeater, 10, -2, 10);
    if !st.flags[1] {
        st.flags[1] = tk.create_chest(random, 9, -3, 10, "minecraft:chests/jungle_temple");
    }
    *flags(piece) = st;
}

/// `SwampHutPiece.postProcess`: хижина, ведьма и кошка.
pub fn swamp_hut(
    piece: &mut Piece,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
) {
    let _ = random;
    if !update_average_ground_height(piece, level, chunk_bb, 0) {
        return;
    }
    let frame = Frame::of(piece);
    let mut tk = Toolkit::new(level, chunk_bb, frame);
    let planks = tk.state("minecraft:spruce_planks");
    let log = tk.state("minecraft:oak_log");
    let fence = tk.state("minecraft:oak_fence");
    for (a, b, c, d, e, f) in [
        (1, 1, 1, 5, 1, 7),
        (1, 4, 2, 5, 4, 7),
        (2, 1, 0, 4, 1, 0),
        (2, 2, 2, 3, 3, 2),
        (1, 2, 3, 1, 3, 6),
        (5, 2, 3, 5, 3, 6),
        (2, 2, 7, 4, 3, 7),
    ] {
        tk.generate_box(a, b, c, d, e, f, planks, planks, false);
    }
    for (a, b, c, d, e, f) in [
        (1, 0, 2, 1, 3, 2),
        (5, 0, 2, 5, 3, 2),
        (1, 0, 7, 1, 3, 7),
        (5, 0, 7, 5, 3, 7),
    ] {
        tk.generate_box(a, b, c, d, e, f, log, log, false);
    }
    tk.place_block(fence, 2, 3, 2);
    tk.place_block(fence, 3, 3, 7);
    let air = tk.air();
    tk.place_block(air, 1, 3, 4);
    tk.place_block(air, 5, 3, 4);
    tk.place_block(air, 5, 3, 5);
    let pot = tk.state("minecraft:potted_red_mushroom");
    tk.place_block(pot, 1, 3, 5);
    let table = tk.state("minecraft:crafting_table");
    tk.place_block(table, 3, 2, 6);
    let cauldron = tk.state("minecraft:cauldron");
    tk.place_block(cauldron, 4, 2, 6);
    tk.place_block(fence, 1, 2, 1);
    tk.place_block(fence, 5, 2, 1);
    let north = tk.state("minecraft:spruce_stairs[facing=north]");
    let east = tk.state("minecraft:spruce_stairs[facing=east]");
    let west = tk.state("minecraft:spruce_stairs[facing=west]");
    let south = tk.state("minecraft:spruce_stairs[facing=south]");
    tk.generate_box(0, 4, 1, 6, 4, 1, north, north, false);
    tk.generate_box(0, 4, 2, 0, 4, 7, east, east, false);
    tk.generate_box(6, 4, 2, 6, 4, 7, west, west, false);
    tk.generate_box(0, 4, 8, 6, 4, 8, south, south, false);
    let nor = tk.state("minecraft:spruce_stairs[facing=north,shape=outer_right]");
    let nol = tk.state("minecraft:spruce_stairs[facing=north,shape=outer_left]");
    let sol = tk.state("minecraft:spruce_stairs[facing=south,shape=outer_left]");
    let sor = tk.state("minecraft:spruce_stairs[facing=south,shape=outer_right]");
    tk.place_block(nor, 0, 4, 1);
    tk.place_block(nol, 6, 4, 1);
    tk.place_block(sol, 0, 4, 8);
    tk.place_block(sor, 6, 4, 8);
    for z in [2, 7] {
        for x in [1, 5] {
            tk.fill_column_down(log, x, -1, z);
        }
    }
    let at = tk.world_pos(2, 2, 5);
    if tk.chunk_bb.is_inside(at.0, at.1, at.2) {
        for id in ["minecraft:witch", "minecraft:cat"] {
            finalize::add(tk.level, spawned::resident(id, at));
        }
    }
}

/// `DesertPyramidPiece.postProcess`.
pub fn desert_pyramid(
    piece: &mut Piece,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
) {
    let offset = -random.next_int_bounded(3);
    if !update_to_lowest_ground_height(piece, level, offset) {
        return;
    }
    let (width, _, depth) = dims(piece);
    let frame = Frame::of(piece);
    let mut st = std::mem::take(flags(piece));
    let mut tk = Toolkit::new(level, chunk_bb, frame);
    let sandstone = tk.state("minecraft:sandstone");
    let cut = tk.state("minecraft:cut_sandstone");
    let chiseled = tk.state("minecraft:chiseled_sandstone");
    let air = tk.air();
    let orange = tk.state("minecraft:orange_terracotta");
    let blue = tk.state("minecraft:blue_terracotta");
    tk.generate_box(
        0,
        -4,
        0,
        width - 1,
        0,
        depth - 1,
        sandstone,
        sandstone,
        false,
    );
    for pos in 1..=9 {
        tk.generate_box(
            pos,
            pos,
            pos,
            width - 1 - pos,
            pos,
            depth - 1 - pos,
            sandstone,
            sandstone,
            false,
        );
        tk.generate_box(
            pos + 1,
            pos,
            pos + 1,
            width - 2 - pos,
            pos,
            depth - 2 - pos,
            air,
            air,
            false,
        );
    }
    for x in 0..width {
        for z in 0..depth {
            tk.fill_column_down(sandstone, x, -5, z);
        }
    }
    let north = tk.state("minecraft:sandstone_stairs[facing=north]");
    let south = tk.state("minecraft:sandstone_stairs[facing=south]");
    let east = tk.state("minecraft:sandstone_stairs[facing=east]");
    let west = tk.state("minecraft:sandstone_stairs[facing=west]");
    tk.generate_box(0, 0, 0, 4, 9, 4, sandstone, air, false);
    tk.generate_box(1, 10, 1, 3, 10, 3, sandstone, sandstone, false);
    tk.place_block(north, 2, 10, 0);
    tk.place_block(south, 2, 10, 4);
    tk.place_block(east, 0, 10, 2);
    tk.place_block(west, 4, 10, 2);
    tk.generate_box(width - 5, 0, 0, width - 1, 9, 4, sandstone, air, false);
    tk.generate_box(
        width - 4,
        10,
        1,
        width - 2,
        10,
        3,
        sandstone,
        sandstone,
        false,
    );
    tk.place_block(north, width - 3, 10, 0);
    tk.place_block(south, width - 3, 10, 4);
    tk.place_block(east, width - 5, 10, 2);
    tk.place_block(west, width - 1, 10, 2);
    tk.generate_box(8, 0, 0, 12, 4, 4, sandstone, air, false);
    tk.generate_box(9, 1, 0, 11, 3, 4, air, air, false);
    for (x, y, z) in [
        (9, 1, 1),
        (9, 2, 1),
        (9, 3, 1),
        (10, 3, 1),
        (11, 3, 1),
        (11, 2, 1),
        (11, 1, 1),
    ] {
        tk.place_block(cut, x, y, z);
    }
    tk.generate_box(4, 1, 1, 8, 3, 3, sandstone, air, false);
    tk.generate_box(4, 1, 2, 8, 2, 2, air, air, false);
    tk.generate_box(12, 1, 1, 16, 3, 3, sandstone, air, false);
    tk.generate_box(12, 1, 2, 16, 2, 2, air, air, false);
    tk.generate_box(
        5,
        4,
        5,
        width - 6,
        4,
        depth - 6,
        sandstone,
        sandstone,
        false,
    );
    tk.generate_box(9, 4, 9, 11, 4, 11, air, air, false);
    tk.generate_box(8, 1, 8, 8, 3, 8, cut, cut, false);
    tk.generate_box(12, 1, 8, 12, 3, 8, cut, cut, false);
    tk.generate_box(8, 1, 12, 8, 3, 12, cut, cut, false);
    tk.generate_box(12, 1, 12, 12, 3, 12, cut, cut, false);
    tk.generate_box(1, 1, 5, 4, 4, 11, sandstone, sandstone, false);
    tk.generate_box(
        width - 5,
        1,
        5,
        width - 2,
        4,
        11,
        sandstone,
        sandstone,
        false,
    );
    tk.generate_box(6, 7, 9, 6, 7, 11, sandstone, sandstone, false);
    tk.generate_box(
        width - 7,
        7,
        9,
        width - 7,
        7,
        11,
        sandstone,
        sandstone,
        false,
    );
    tk.generate_box(5, 5, 9, 5, 7, 11, cut, cut, false);
    tk.generate_box(width - 6, 5, 9, width - 6, 7, 11, cut, cut, false);
    tk.place_block(air, 5, 5, 10);
    tk.place_block(air, 5, 6, 10);
    tk.place_block(air, 6, 6, 10);
    tk.place_block(air, width - 6, 5, 10);
    tk.place_block(air, width - 6, 6, 10);
    tk.place_block(air, width - 7, 6, 10);
    tk.generate_box(2, 4, 4, 2, 6, 4, air, air, false);
    tk.generate_box(width - 3, 4, 4, width - 3, 6, 4, air, air, false);
    tk.place_block(north, 2, 4, 5);
    tk.place_block(north, 2, 3, 4);
    tk.place_block(north, width - 3, 4, 5);
    tk.place_block(north, width - 3, 3, 4);
    tk.generate_box(1, 1, 3, 2, 2, 3, sandstone, sandstone, false);
    tk.generate_box(
        width - 3,
        1,
        3,
        width - 2,
        2,
        3,
        sandstone,
        sandstone,
        false,
    );
    tk.place_block(sandstone, 1, 1, 2);
    tk.place_block(sandstone, width - 2, 1, 2);
    let slab = tk.state("minecraft:sandstone_slab");
    tk.place_block(slab, 1, 2, 2);
    tk.place_block(slab, width - 2, 2, 2);
    tk.place_block(west, 2, 1, 2);
    tk.place_block(east, width - 3, 1, 2);
    tk.generate_box(4, 3, 5, 4, 3, 17, sandstone, sandstone, false);
    tk.generate_box(
        width - 5,
        3,
        5,
        width - 5,
        3,
        17,
        sandstone,
        sandstone,
        false,
    );
    tk.generate_box(3, 1, 5, 4, 2, 16, air, air, false);
    tk.generate_box(width - 6, 1, 5, width - 5, 2, 16, air, air, false);
    for z in (5..=17).step_by(2) {
        tk.place_block(cut, 4, 1, z);
        tk.place_block(chiseled, 4, 2, z);
        tk.place_block(cut, width - 5, 1, z);
        tk.place_block(chiseled, width - 5, 2, z);
    }
    for (x, y, z) in [
        (10, 0, 7),
        (10, 0, 8),
        (9, 0, 9),
        (11, 0, 9),
        (8, 0, 10),
        (12, 0, 10),
        (7, 0, 10),
        (13, 0, 10),
        (9, 0, 11),
        (11, 0, 11),
        (10, 0, 12),
        (10, 0, 13),
    ] {
        tk.place_block(orange, x, y, z);
    }
    tk.place_block(blue, 10, 0, 10);
    // Боковые стены: колонки по z = 1..3 на x = 0 и x = width - 1.
    let wall_x: [(i32, [i32; 3]); 7] = [
        (2, [0, 1, 0]),
        (3, [0, 1, 0]),
        (4, [1, 2, 1]),
        (5, [0, 1, 0]),
        (6, [1, 2, 1]),
        (7, [1, 1, 1]),
        (8, [0, 0, 0]),
    ];
    // 0: резаный песчаник, 1: оранжевая терракота, 2: резной.
    let pick = |kind: i32| match kind {
        0 => cut,
        1 => orange,
        _ => chiseled,
    };
    for x in [0, width - 1] {
        for (y, kinds) in wall_x {
            for (i, kind) in kinds.iter().enumerate() {
                tk.place_block(pick(*kind), x, y, 1 + i as i32);
            }
        }
    }
    for x in [2, width - 3] {
        for (y, kinds) in wall_x {
            for (i, kind) in kinds.iter().enumerate() {
                tk.place_block(pick(*kind), x - 1 + i as i32, y, 0);
            }
        }
    }
    tk.generate_box(8, 4, 0, 12, 6, 0, cut, cut, false);
    tk.place_block(air, 8, 6, 0);
    tk.place_block(air, 12, 6, 0);
    tk.place_block(orange, 9, 5, 0);
    tk.place_block(chiseled, 10, 5, 0);
    tk.place_block(orange, 11, 5, 0);
    tk.generate_box(8, -14, 8, 12, -11, 12, cut, cut, false);
    tk.generate_box(8, -10, 8, 12, -10, 12, chiseled, chiseled, false);
    tk.generate_box(8, -9, 8, 12, -9, 12, cut, cut, false);
    tk.generate_box(8, -8, 8, 12, -1, 12, sandstone, sandstone, false);
    tk.generate_box(9, -11, 9, 11, -1, 11, air, air, false);
    let plate = tk.state("minecraft:stone_pressure_plate");
    tk.place_block(plate, 10, -11, 10);
    let tnt = tk.state("minecraft:tnt");
    tk.generate_box(9, -13, 9, 11, -13, 11, tnt, air, false);
    tk.place_block(air, 8, -11, 10);
    tk.place_block(air, 8, -10, 10);
    tk.place_block(chiseled, 7, -10, 10);
    tk.place_block(cut, 7, -11, 10);
    tk.place_block(air, 12, -11, 10);
    tk.place_block(air, 12, -10, 10);
    tk.place_block(chiseled, 13, -10, 10);
    tk.place_block(cut, 13, -11, 10);
    tk.place_block(air, 10, -11, 8);
    tk.place_block(air, 10, -10, 8);
    tk.place_block(chiseled, 10, -10, 7);
    tk.place_block(cut, 10, -11, 7);
    tk.place_block(air, 10, -11, 12);
    tk.place_block(air, 10, -10, 12);
    tk.place_block(chiseled, 10, -10, 13);
    tk.place_block(cut, 10, -11, 13);
    // Направления `Direction.Plane.HORIZONTAL`: север, восток, юг, запад (`get2DDataValue` 2,3,0,1).
    for (index, step) in [(2usize, (0, -1)), (3, (1, 0)), (0, (0, 1)), (1, (-1, 0))] {
        if !st.flags[index] {
            st.flags[index] = tk.create_chest(
                random,
                10 + step.0 * 2,
                -11,
                10 + step.1 * 2,
                "minecraft:chests/desert_pyramid",
            );
        }
    }
    cellar(&mut tk, &mut st);
    *flags(piece) = st;
}

/// `addCellar`: лестница и комната с подозрительным песком.
fn cellar(tk: &mut Toolkit, st: &mut super::piece::ScatteredState) {
    let (x, y, z) = (16, -4, 13);
    let stairs = tk.state("minecraft:sandstone_stairs");
    let ccw = rotate_state(tk.level.data, stairs, Rotation::Counterclockwise90);
    tk.place_block(ccw, 13, -1, 17);
    tk.place_block(ccw, 14, -2, 17);
    tk.place_block(ccw, 15, -3, 17);
    let sand = tk.state("minecraft:sand");
    let sandstone = tk.state("minecraft:sandstone");
    let variant = tk.level.region_random().next_bool();
    for dx in [-4, -3, -2, -1, 0] {
        tk.place_block(sand, x + dx, y + 4, z + 4);
    }
    tk.place_block(sand, x - 2, y + 3, z + 4);
    tk.place_block(if variant { sand } else { sandstone }, x - 1, y + 3, z + 4);
    tk.place_block(if !variant { sand } else { sandstone }, x, y + 3, z + 4);
    tk.place_block(sand, x - 1, y + 2, z + 4);
    tk.place_block(sandstone, x, y + 2, z + 4);
    tk.place_block(sand, x, y + 1, z + 4);

    let cut = tk.state("minecraft:cut_sandstone");
    let hiero = tk.state("minecraft:chiseled_sandstone");
    for (y0, block) in [(y + 1, cut), (y + 2, hiero), (-1, cut)] {
        tk.generate_box(x - 3, y0, z - 3, x - 3, y0, z + 2, block, block, true);
        tk.generate_box(x + 3, y0, z - 3, x + 3, y0, z + 2, block, block, true);
        tk.generate_box(x - 3, y0, z - 3, x + 3, y0, z - 2, block, block, true);
        tk.generate_box(x - 3, y0, z + 3, x + 3, y0, z + 3, block, block, true);
    }
    for yy in y + 1..=y + 3 {
        for xx in x - 2..=x + 2 {
            for zz in z - 2..=z + 2 {
                st.sand.push(tk.world_pos(xx, yy, zz));
            }
        }
    }
    // `placeCollapsedRoof`.
    for xx in x - 2..=x + 2 {
        for zz in z - 2..=z + 2 {
            let block = if tk.level.region_random().next_float() < 0.33 {
                sandstone
            } else {
                sand
            };
            tk.place_block(block, xx, y + 4, zz);
        }
    }
    let wp = tk.world_pos(x - 2, y + 4, z - 2);
    let mut pr = LegacyRandom::new(tk.level.seed)
        .fork_positional()
        .at(wp.0, wp.1, wp.2);
    let rx = pr.next_int_between_inclusive(x - 2, x + 2);
    let rz = pr.next_int_between_inclusive(z - 2, z + 2);
    st.roof = Some((
        tk.frame.world_x(rx, rz),
        tk.frame.world_y(y + 4),
        tk.frame.world_z(rx, rz),
    ));
    let orange = tk.state("minecraft:orange_terracotta");
    let blue = tk.state("minecraft:blue_terracotta");
    tk.place_block(blue, x, y, z);
    for (dx, dz) in [
        (1, -1),
        (1, 1),
        (-1, -1),
        (-1, 1),
        (2, 0),
        (-2, 0),
        (0, 2),
        (0, -2),
        (3, 0),
    ] {
        tk.place_block(orange, x + dx, y, z + dz);
    }
    let mut sand_at = |tk: &mut Toolkit, xx: i32, yy: i32, zz: i32| {
        st.sand.push(tk.world_pos(xx, yy, zz));
    };
    sand_at(tk, x + 3, y + 1, z);
    sand_at(tk, x + 3, y + 2, z);
    tk.place_block(cut, x + 4, y + 1, z);
    tk.place_block(hiero, x + 4, y + 2, z);
    tk.place_block(orange, x - 3, y, z);
    sand_at(tk, x - 3, y + 1, z);
    sand_at(tk, x - 3, y + 2, z);
    tk.place_block(cut, x - 4, y + 1, z);
    tk.place_block(hiero, x - 4, y + 2, z);
    tk.place_block(orange, x, y, z + 3);
    sand_at(tk, x, y + 1, z + 3);
    sand_at(tk, x, y + 2, z + 3);
    tk.place_block(orange, x, y, z - 3);
    sand_at(tk, x, y + 1, z - 3);
    sand_at(tk, x, y + 2, z - 3);
    tk.place_block(cut, x, y + 1, z - 4);
    tk.place_block(hiero, x, -2, z - 4);
}

/// `DesertPyramidStructure.afterPlace`: подозрительный песок в обрушенной комнате.
pub fn desert_pyramid_after_place(
    pieces: &[Piece],
    level: &mut FeatureLevel,
    chunk_bb: &BoundingBox,
) {
    let mut unique: Vec<Pos> = Vec::new();
    let place_suspicious = |level: &mut FeatureLevel, p: Pos| {
        if chunk_bb.is_inside(p.0, p.1, p.2) {
            let state = level
                .data
                .state("minecraft:suspicious_sand")
                .expect("в данных нет подозрительного песка");
            crate::features::template::set_block(level, p, state, 2);
            // `BlockPos.asLong()`.
            let packed = ((p.0 as i64 & 0x3FF_FFFF) << 38)
                | ((p.2 as i64 & 0x3FF_FFFF) << 12)
                | (p.1 as i64 & 0xFFF);
            level.set_loot_raw(p, "minecraft:archaeology/desert_pyramid", packed);
        }
    };
    for piece in pieces.iter().filter(|p| p.kind == "tedp") {
        let PieceData::Scattered { state, .. } = &piece.data else {
            continue;
        };
        unique.extend(state.sand.iter().copied());
        if let Some(roof) = state.roof {
            place_suspicious(level, roof);
        }
    }
    // `SortedArraySet` по `Vec3i.compareTo`: y, затем z, затем x.
    unique.sort_by_key(|p| (p.1, p.2, p.0));
    unique.dedup();
    let mut union = pieces[0].bbox;
    for p in &pieces[1..] {
        union.encapsulate(&p.bbox);
    }
    let center = union.center();
    let mut random = LegacyRandom::new(level.seed)
        .fork_positional()
        .at(center.0, center.1, center.2);
    let mut shuffled = unique.clone();
    let mut i = shuffled.len();
    while i > 1 {
        let to = random.next_int_bounded(i as i32) as usize;
        shuffled.swap(i - 1, to);
        i -= 1;
    }
    let mut to_place = (unique.len() as i32).min(random.next_int_range(5, 8));
    let sand = level
        .data
        .state("minecraft:sand")
        .expect("в данных нет песка");
    for p in shuffled {
        if to_place > 0 {
            to_place -= 1;
            place_suspicious(level, p);
        } else if chunk_bb.is_inside(p.0, p.1, p.2) {
            crate::features::template::set_block(level, p, sand, 2);
        }
    }
}
