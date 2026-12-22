//! Постановка частей океанического монумента (`OceanMonumentPieces`): здание и его комнаты.
//!
//! Тела построек перенесены построчно; `generate_box` и `place_block` — из `toolkit`.

#![allow(clippy::all, unused_variables, unused_mut, unused_assignments)]

use super::bbox::BoundingBox;
use super::monument::{ChildKind, NONE, Room, count_openings};
use super::piece::{Piece, PieceData};
use super::toolkit::{Frame, Toolkit};
use crate::blocks::StateId;
use crate::features::FRandom;
use crate::features::level::FeatureLevel;
use crate::random::Random;

/// Общие состояния блоков монумента.
pub(super) struct Pal {
    gray: StateId,
    light: StateId,
    black: StateId,
    lamp: StateId,
    water: StateId,
    /// Блоки, которые заливка водой не трогает: лёд, плотный лёд, синий лёд, вода.
    keep: [u32; 4],
    sea: i32,
}

/// `generateWaterBox`.
#[allow(clippy::too_many_arguments)]
fn water_box(tk: &mut Toolkit, p: &Pal, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32) {
    for y in y0..=y1 {
        for x in x0..=x1 {
            for z in z0..=z1 {
                let block = tk.get_block(x, y, z);
                let index = tk.level.data.reg.block_index_of(block);
                if !p.keep.contains(&index) {
                    if tk.frame.world_y(y) >= p.sea && block != p.water {
                        let air = tk.air();
                        tk.place_block(air, x, y, z);
                    } else {
                        tk.place_block(p.water, x, y, z);
                    }
                }
            }
        }
    }
}

/// `generateBoxOnFillOnly`.
#[allow(clippy::too_many_arguments)]
fn fill_only(
    tk: &mut Toolkit,
    p: &Pal,
    x0: i32,
    y0: i32,
    z0: i32,
    x1: i32,
    y1: i32,
    z1: i32,
    target: StateId,
) {
    for y in y0..=y1 {
        for x in x0..=x1 {
            for z in z0..=z1 {
                if tk.get_block(x, y, z) == p.water {
                    tk.place_block(target, x, y, z);
                }
            }
        }
    }
}

/// `generateDefaultFloor`.
fn default_floor(tk: &mut Toolkit, p: &Pal, x_off: i32, z_off: i32, down_opening: bool) {
    let (gray, light) = (p.gray, p.light);
    if down_opening {
        tk.generate_box(x_off, 0, z_off, x_off + 2, 0, z_off + 7, gray, gray, false);
        tk.generate_box(
            x_off + 5,
            0,
            z_off,
            x_off + 7,
            0,
            z_off + 7,
            gray,
            gray,
            false,
        );
        tk.generate_box(
            x_off + 3,
            0,
            z_off,
            x_off + 4,
            0,
            z_off + 2,
            gray,
            gray,
            false,
        );
        tk.generate_box(
            x_off + 3,
            0,
            z_off + 5,
            x_off + 4,
            0,
            z_off + 7,
            gray,
            gray,
            false,
        );
        tk.generate_box(
            x_off + 3,
            0,
            z_off + 2,
            x_off + 4,
            0,
            z_off + 2,
            light,
            light,
            false,
        );
        tk.generate_box(
            x_off + 3,
            0,
            z_off + 5,
            x_off + 4,
            0,
            z_off + 5,
            light,
            light,
            false,
        );
        tk.generate_box(
            x_off + 2,
            0,
            z_off + 3,
            x_off + 2,
            0,
            z_off + 4,
            light,
            light,
            false,
        );
        tk.generate_box(
            x_off + 5,
            0,
            z_off + 3,
            x_off + 5,
            0,
            z_off + 4,
            light,
            light,
            false,
        );
    } else {
        tk.generate_box(x_off, 0, z_off, x_off + 7, 0, z_off + 7, gray, gray, false);
    }
}

/// `chunkIntersects`.
fn chunk_intersects(tk: &Toolkit, x0: i32, z0: i32, x1: i32, z1: i32) -> bool {
    let wx0 = tk.frame.world_x(x0, z0);
    let wz0 = tk.frame.world_z(x0, z0);
    let wx1 = tk.frame.world_x(x1, z1);
    let wz1 = tk.frame.world_z(x1, z1);
    tk.chunk_bb
        .intersects_xz(wx0.min(wx1), wz0.min(wz1), wx0.max(wx1), wz0.max(wz1))
}

/// `MonumentBuilding.postProcess` и постановка детей, пересекающих чанк.
pub fn post_process(
    piece: &mut Piece,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
) {
    let PieceData::Monument(data) = &piece.data else {
        return;
    };
    let data = data.clone();
    let orientation = piece.orientation;
    let pal = {
        let tk = Toolkit::new(level, chunk_bb, Frame::new(piece.bbox, orientation));
        let reg = &tk.level.data.reg;
        Pal {
            gray: tk.state("minecraft:prismarine"),
            light: tk.state("minecraft:prismarine_bricks"),
            black: tk.state("minecraft:dark_prismarine"),
            lamp: tk.state("minecraft:sea_lantern"),
            water: tk.state("minecraft:water"),
            keep: [
                reg.block_index("minecraft:ice").expect("лёд"),
                reg.block_index("minecraft:packed_ice")
                    .expect("плотный лёд"),
                reg.block_index("minecraft:blue_ice").expect("синий лёд"),
                reg.block_index("minecraft:water").expect("вода"),
            ],
            sea: tk.level.sea_level,
        }
    };
    {
        let mut tk = Toolkit::new(level, chunk_bb, Frame::new(piece.bbox, orientation));
        building_base(&mut tk, &pal);
    }
    for child in &data.children {
        if !child.bbox.intersects(chunk_bb) {
            continue;
        }
        let mut tk = Toolkit::new(level, chunk_bb, Frame::new(child.bbox, orientation));
        let g = &data.rooms;
        let room = child.room;
        let md = child.main_design;
        match child.kind {
            ChildKind::Entry => room_entry(&mut tk, &pal, g, room, random, md),
            ChildKind::Core => room_core(&mut tk, &pal, g, room, random, md),
            ChildKind::DoubleX => room_double_x(&mut tk, &pal, g, room, random, md),
            ChildKind::DoubleXY => room_double_xy(&mut tk, &pal, g, room, random, md),
            ChildKind::DoubleY => room_double_y(&mut tk, &pal, g, room, random, md),
            ChildKind::DoubleYZ => room_double_yz(&mut tk, &pal, g, room, random, md),
            ChildKind::DoubleZ => room_double_z(&mut tk, &pal, g, room, random, md),
            ChildKind::Simple => room_simple(&mut tk, &pal, g, room, random, md),
            ChildKind::SimpleTop => room_simple_top(&mut tk, &pal, g, room, random, md),
            ChildKind::Wing => room_wing(&mut tk, &pal, g, room, random, md),
            ChildKind::Penthouse => room_penthouse(&mut tk, &pal, g, room, random, md),
        }
    }
}

#[allow(unused_variables, clippy::all)]
pub(super) fn room_core(
    tk: &mut Toolkit,
    p: &Pal,
    g: &[Room],
    room: usize,
    random: &mut FRandom,
    main_design: i32,
) {
    let (base_gray, base_light, base_black, dot_deco_data, lamp_block) =
        (p.gray, p.light, p.black, p.light, p.lamp);
    fill_only(tk, p, 1, 8, 0, 14, 8, 14, base_gray);
    let mut y: i32 = 7;
    let mut block = base_light;
    tk.generate_box(0, 7, 0, 0, 7, 15, block, block, false);
    tk.generate_box(15, 7, 0, 15, 7, 15, block, block, false);
    tk.generate_box(1, 7, 0, 15, 7, 0, block, block, false);
    tk.generate_box(1, 7, 15, 14, 7, 15, block, block, false);
    for yx in 1..=6 {
        block = base_light;
        if yx == 2 || yx == 6 {
            block = base_gray;
        }
        {
            let mut x: i32 = 0;
            while x <= 15 {
                tk.generate_box(x, yx, 0, x, yx, 1, block, block, false);
                tk.generate_box(x, yx, 6, x, yx, 9, block, block, false);
                tk.generate_box(x, yx, 14, x, yx, 15, block, block, false);
                x += 15;
            }
        }
        tk.generate_box(1, yx, 0, 1, yx, 0, block, block, false);
        tk.generate_box(6, yx, 0, 9, yx, 0, block, block, false);
        tk.generate_box(14, yx, 0, 14, yx, 0, block, block, false);
        tk.generate_box(1, yx, 15, 14, yx, 15, block, block, false);
    }
    tk.generate_box(6, 3, 6, 9, 6, 9, base_black, base_black, false);
    tk.generate_box(
        7,
        4,
        7,
        8,
        5,
        8,
        tk.state("minecraft:gold_block"),
        tk.state("minecraft:gold_block"),
        false,
    );
    {
        let mut yx: i32 = 3;
        while yx <= 6 {
            {
                let mut x: i32 = 6;
                while x <= 9 {
                    tk.place_block(lamp_block, x, yx, 6);
                    tk.place_block(lamp_block, x, yx, 9);
                    x += 3;
                }
            }
            yx += 3;
        }
    }
    tk.generate_box(5, 1, 6, 5, 2, 6, base_light, base_light, false);
    tk.generate_box(5, 1, 9, 5, 2, 9, base_light, base_light, false);
    tk.generate_box(10, 1, 6, 10, 2, 6, base_light, base_light, false);
    tk.generate_box(10, 1, 9, 10, 2, 9, base_light, base_light, false);
    tk.generate_box(6, 1, 5, 6, 2, 5, base_light, base_light, false);
    tk.generate_box(9, 1, 5, 9, 2, 5, base_light, base_light, false);
    tk.generate_box(6, 1, 10, 6, 2, 10, base_light, base_light, false);
    tk.generate_box(9, 1, 10, 9, 2, 10, base_light, base_light, false);
    tk.generate_box(5, 2, 5, 5, 6, 5, base_light, base_light, false);
    tk.generate_box(5, 2, 10, 5, 6, 10, base_light, base_light, false);
    tk.generate_box(10, 2, 5, 10, 6, 5, base_light, base_light, false);
    tk.generate_box(10, 2, 10, 10, 6, 10, base_light, base_light, false);
    tk.generate_box(5, 7, 1, 5, 7, 6, base_light, base_light, false);
    tk.generate_box(10, 7, 1, 10, 7, 6, base_light, base_light, false);
    tk.generate_box(5, 7, 9, 5, 7, 14, base_light, base_light, false);
    tk.generate_box(10, 7, 9, 10, 7, 14, base_light, base_light, false);
    tk.generate_box(1, 7, 5, 6, 7, 5, base_light, base_light, false);
    tk.generate_box(1, 7, 10, 6, 7, 10, base_light, base_light, false);
    tk.generate_box(9, 7, 5, 14, 7, 5, base_light, base_light, false);
    tk.generate_box(9, 7, 10, 14, 7, 10, base_light, base_light, false);
    tk.generate_box(2, 1, 2, 2, 1, 3, base_light, base_light, false);
    tk.generate_box(3, 1, 2, 3, 1, 2, base_light, base_light, false);
    tk.generate_box(13, 1, 2, 13, 1, 3, base_light, base_light, false);
    tk.generate_box(12, 1, 2, 12, 1, 2, base_light, base_light, false);
    tk.generate_box(2, 1, 12, 2, 1, 13, base_light, base_light, false);
    tk.generate_box(3, 1, 13, 3, 1, 13, base_light, base_light, false);
    tk.generate_box(13, 1, 12, 13, 1, 13, base_light, base_light, false);
    tk.generate_box(12, 1, 13, 12, 1, 13, base_light, base_light, false);
}

#[allow(unused_variables, clippy::all)]
pub(super) fn room_double_x(
    tk: &mut Toolkit,
    p: &Pal,
    g: &[Room],
    room: usize,
    random: &mut FRandom,
    main_design: i32,
) {
    let (base_gray, base_light, base_black, dot_deco_data, lamp_block) =
        (p.gray, p.light, p.black, p.light, p.lamp);
    let east: usize = g[room].conn[5];
    let west: usize = room;
    if g[room].index / 25 > 0 {
        default_floor(tk, p, 8, 0, g[east].open[0]);
        default_floor(tk, p, 0, 0, g[west].open[0]);
    }
    if g[west].conn[1] == NONE {
        fill_only(tk, p, 1, 4, 1, 7, 4, 6, base_gray);
    }
    if g[east].conn[1] == NONE {
        fill_only(tk, p, 8, 4, 1, 14, 4, 6, base_gray);
    }
    tk.generate_box(0, 3, 0, 0, 3, 7, base_light, base_light, false);
    tk.generate_box(15, 3, 0, 15, 3, 7, base_light, base_light, false);
    tk.generate_box(1, 3, 0, 15, 3, 0, base_light, base_light, false);
    tk.generate_box(1, 3, 7, 14, 3, 7, base_light, base_light, false);
    tk.generate_box(0, 2, 0, 0, 2, 7, base_gray, base_gray, false);
    tk.generate_box(15, 2, 0, 15, 2, 7, base_gray, base_gray, false);
    tk.generate_box(1, 2, 0, 15, 2, 0, base_gray, base_gray, false);
    tk.generate_box(1, 2, 7, 14, 2, 7, base_gray, base_gray, false);
    tk.generate_box(0, 1, 0, 0, 1, 7, base_light, base_light, false);
    tk.generate_box(15, 1, 0, 15, 1, 7, base_light, base_light, false);
    tk.generate_box(1, 1, 0, 15, 1, 0, base_light, base_light, false);
    tk.generate_box(1, 1, 7, 14, 1, 7, base_light, base_light, false);
    tk.generate_box(5, 1, 0, 10, 1, 4, base_light, base_light, false);
    tk.generate_box(6, 2, 0, 9, 2, 3, base_gray, base_gray, false);
    tk.generate_box(5, 3, 0, 10, 3, 4, base_light, base_light, false);
    tk.place_block(lamp_block, 6, 2, 3);
    tk.place_block(lamp_block, 9, 2, 3);
    if g[west].open[3] {
        water_box(tk, p, 3, 1, 0, 4, 2, 0);
    }
    if g[west].open[2] {
        water_box(tk, p, 3, 1, 7, 4, 2, 7);
    }
    if g[west].open[4] {
        water_box(tk, p, 0, 1, 3, 0, 2, 4);
    }
    if g[east].open[3] {
        water_box(tk, p, 11, 1, 0, 12, 2, 0);
    }
    if g[east].open[2] {
        water_box(tk, p, 11, 1, 7, 12, 2, 7);
    }
    if g[east].open[5] {
        water_box(tk, p, 15, 1, 3, 15, 2, 4);
    }
}

#[allow(unused_variables, clippy::all)]
pub(super) fn room_double_xy(
    tk: &mut Toolkit,
    p: &Pal,
    g: &[Room],
    room: usize,
    random: &mut FRandom,
    main_design: i32,
) {
    let (base_gray, base_light, base_black, dot_deco_data, lamp_block) =
        (p.gray, p.light, p.black, p.light, p.lamp);
    let east: usize = g[room].conn[5];
    let west: usize = room;
    let west_up: usize = g[west].conn[1];
    let east_up: usize = g[east].conn[1];
    if g[room].index / 25 > 0 {
        default_floor(tk, p, 8, 0, g[east].open[0]);
        default_floor(tk, p, 0, 0, g[west].open[0]);
    }
    if g[west_up].conn[1] == NONE {
        fill_only(tk, p, 1, 8, 1, 7, 8, 6, base_gray);
    }
    if g[east_up].conn[1] == NONE {
        fill_only(tk, p, 8, 8, 1, 14, 8, 6, base_gray);
    }
    for y in 1..=7 {
        let mut block = base_light;
        if y == 2 || y == 6 {
            block = base_gray;
        }
        tk.generate_box(0, y, 0, 0, y, 7, block, block, false);
        tk.generate_box(15, y, 0, 15, y, 7, block, block, false);
        tk.generate_box(1, y, 0, 15, y, 0, block, block, false);
        tk.generate_box(1, y, 7, 14, y, 7, block, block, false);
    }
    tk.generate_box(2, 1, 3, 2, 7, 4, base_light, base_light, false);
    tk.generate_box(3, 1, 2, 4, 7, 2, base_light, base_light, false);
    tk.generate_box(3, 1, 5, 4, 7, 5, base_light, base_light, false);
    tk.generate_box(13, 1, 3, 13, 7, 4, base_light, base_light, false);
    tk.generate_box(11, 1, 2, 12, 7, 2, base_light, base_light, false);
    tk.generate_box(11, 1, 5, 12, 7, 5, base_light, base_light, false);
    tk.generate_box(5, 1, 3, 5, 3, 4, base_light, base_light, false);
    tk.generate_box(10, 1, 3, 10, 3, 4, base_light, base_light, false);
    tk.generate_box(5, 7, 2, 10, 7, 5, base_light, base_light, false);
    tk.generate_box(5, 5, 2, 5, 7, 2, base_light, base_light, false);
    tk.generate_box(10, 5, 2, 10, 7, 2, base_light, base_light, false);
    tk.generate_box(5, 5, 5, 5, 7, 5, base_light, base_light, false);
    tk.generate_box(10, 5, 5, 10, 7, 5, base_light, base_light, false);
    tk.place_block(base_light, 6, 6, 2);
    tk.place_block(base_light, 9, 6, 2);
    tk.place_block(base_light, 6, 6, 5);
    tk.place_block(base_light, 9, 6, 5);
    tk.generate_box(5, 4, 3, 6, 4, 4, base_light, base_light, false);
    tk.generate_box(9, 4, 3, 10, 4, 4, base_light, base_light, false);
    tk.place_block(lamp_block, 5, 4, 2);
    tk.place_block(lamp_block, 5, 4, 5);
    tk.place_block(lamp_block, 10, 4, 2);
    tk.place_block(lamp_block, 10, 4, 5);
    if g[west].open[3] {
        water_box(tk, p, 3, 1, 0, 4, 2, 0);
    }
    if g[west].open[2] {
        water_box(tk, p, 3, 1, 7, 4, 2, 7);
    }
    if g[west].open[4] {
        water_box(tk, p, 0, 1, 3, 0, 2, 4);
    }
    if g[east].open[3] {
        water_box(tk, p, 11, 1, 0, 12, 2, 0);
    }
    if g[east].open[2] {
        water_box(tk, p, 11, 1, 7, 12, 2, 7);
    }
    if g[east].open[5] {
        water_box(tk, p, 15, 1, 3, 15, 2, 4);
    }
    if g[west_up].open[3] {
        water_box(tk, p, 3, 5, 0, 4, 6, 0);
    }
    if g[west_up].open[2] {
        water_box(tk, p, 3, 5, 7, 4, 6, 7);
    }
    if g[west_up].open[4] {
        water_box(tk, p, 0, 5, 3, 0, 6, 4);
    }
    if g[east_up].open[3] {
        water_box(tk, p, 11, 5, 0, 12, 6, 0);
    }
    if g[east_up].open[2] {
        water_box(tk, p, 11, 5, 7, 12, 6, 7);
    }
    if g[east_up].open[5] {
        water_box(tk, p, 15, 5, 3, 15, 6, 4);
    }
}

#[allow(unused_variables, clippy::all)]
pub(super) fn room_double_y(
    tk: &mut Toolkit,
    p: &Pal,
    g: &[Room],
    room: usize,
    random: &mut FRandom,
    main_design: i32,
) {
    let (base_gray, base_light, base_black, dot_deco_data, lamp_block) =
        (p.gray, p.light, p.black, p.light, p.lamp);
    if g[room].index / 25 > 0 {
        default_floor(tk, p, 0, 0, g[room].open[0]);
    }
    let above: usize = g[room].conn[1];
    if g[above].conn[1] == NONE {
        fill_only(tk, p, 1, 8, 1, 6, 8, 6, base_gray);
    }
    tk.generate_box(0, 4, 0, 0, 4, 7, base_light, base_light, false);
    tk.generate_box(7, 4, 0, 7, 4, 7, base_light, base_light, false);
    tk.generate_box(1, 4, 0, 6, 4, 0, base_light, base_light, false);
    tk.generate_box(1, 4, 7, 6, 4, 7, base_light, base_light, false);
    tk.generate_box(2, 4, 1, 2, 4, 2, base_light, base_light, false);
    tk.generate_box(1, 4, 2, 1, 4, 2, base_light, base_light, false);
    tk.generate_box(5, 4, 1, 5, 4, 2, base_light, base_light, false);
    tk.generate_box(6, 4, 2, 6, 4, 2, base_light, base_light, false);
    tk.generate_box(2, 4, 5, 2, 4, 6, base_light, base_light, false);
    tk.generate_box(1, 4, 5, 1, 4, 5, base_light, base_light, false);
    tk.generate_box(5, 4, 5, 5, 4, 6, base_light, base_light, false);
    tk.generate_box(6, 4, 5, 6, 4, 5, base_light, base_light, false);
    let mut definition: usize = room;
    {
        let mut y: i32 = 1;
        while y <= 5 {
            let mut z: i32 = 0;
            if g[definition].open[3] {
                tk.generate_box(2, y, z, 2, y + 2, z, base_light, base_light, false);
                tk.generate_box(5, y, z, 5, y + 2, z, base_light, base_light, false);
                tk.generate_box(3, y + 2, z, 4, y + 2, z, base_light, base_light, false);
            } else {
                tk.generate_box(0, y, z, 7, y + 2, z, base_light, base_light, false);
                tk.generate_box(0, y + 1, z, 7, y + 1, z, base_gray, base_gray, false);
            }
            let mut var13: i32 = 7;
            if g[definition].open[2] {
                tk.generate_box(2, y, var13, 2, y + 2, var13, base_light, base_light, false);
                tk.generate_box(5, y, var13, 5, y + 2, var13, base_light, base_light, false);
                tk.generate_box(
                    3,
                    y + 2,
                    var13,
                    4,
                    y + 2,
                    var13,
                    base_light,
                    base_light,
                    false,
                );
            } else {
                tk.generate_box(0, y, var13, 7, y + 2, var13, base_light, base_light, false);
                tk.generate_box(
                    0,
                    y + 1,
                    var13,
                    7,
                    y + 1,
                    var13,
                    base_gray,
                    base_gray,
                    false,
                );
            }
            let mut x: i32 = 0;
            if g[definition].open[4] {
                tk.generate_box(x, y, 2, x, y + 2, 2, base_light, base_light, false);
                tk.generate_box(x, y, 5, x, y + 2, 5, base_light, base_light, false);
                tk.generate_box(x, y + 2, 3, x, y + 2, 4, base_light, base_light, false);
            } else {
                tk.generate_box(x, y, 0, x, y + 2, 7, base_light, base_light, false);
                tk.generate_box(x, y + 1, 0, x, y + 1, 7, base_gray, base_gray, false);
            }
            let mut var14: i32 = 7;
            if g[definition].open[5] {
                tk.generate_box(var14, y, 2, var14, y + 2, 2, base_light, base_light, false);
                tk.generate_box(var14, y, 5, var14, y + 2, 5, base_light, base_light, false);
                tk.generate_box(
                    var14,
                    y + 2,
                    3,
                    var14,
                    y + 2,
                    4,
                    base_light,
                    base_light,
                    false,
                );
            } else {
                tk.generate_box(var14, y, 0, var14, y + 2, 7, base_light, base_light, false);
                tk.generate_box(
                    var14,
                    y + 1,
                    0,
                    var14,
                    y + 1,
                    7,
                    base_gray,
                    base_gray,
                    false,
                );
            }
            definition = above;
            y += 4;
        }
    }
}

#[allow(unused_variables, clippy::all)]
pub(super) fn room_double_yz(
    tk: &mut Toolkit,
    p: &Pal,
    g: &[Room],
    room: usize,
    random: &mut FRandom,
    main_design: i32,
) {
    let (base_gray, base_light, base_black, dot_deco_data, lamp_block) =
        (p.gray, p.light, p.black, p.light, p.lamp);
    let north: usize = g[room].conn[2];
    let south: usize = room;
    let north_up: usize = g[north].conn[1];
    let south_up: usize = g[south].conn[1];
    if g[room].index / 25 > 0 {
        default_floor(tk, p, 0, 8, g[north].open[0]);
        default_floor(tk, p, 0, 0, g[south].open[0]);
    }
    if g[south_up].conn[1] == NONE {
        fill_only(tk, p, 1, 8, 1, 6, 8, 7, base_gray);
    }
    if g[north_up].conn[1] == NONE {
        fill_only(tk, p, 1, 8, 8, 6, 8, 14, base_gray);
    }
    for y in 1..=7 {
        let mut block = base_light;
        if y == 2 || y == 6 {
            block = base_gray;
        }
        tk.generate_box(0, y, 0, 0, y, 15, block, block, false);
        tk.generate_box(7, y, 0, 7, y, 15, block, block, false);
        tk.generate_box(1, y, 0, 6, y, 0, block, block, false);
        tk.generate_box(1, y, 15, 6, y, 15, block, block, false);
    }
    for y in 1..=7 {
        let mut block = base_black;
        if y == 2 || y == 6 {
            block = lamp_block;
        }
        tk.generate_box(3, y, 7, 4, y, 8, block, block, false);
    }
    if g[south].open[3] {
        water_box(tk, p, 3, 1, 0, 4, 2, 0);
    }
    if g[south].open[5] {
        water_box(tk, p, 7, 1, 3, 7, 2, 4);
    }
    if g[south].open[4] {
        water_box(tk, p, 0, 1, 3, 0, 2, 4);
    }
    if g[north].open[2] {
        water_box(tk, p, 3, 1, 15, 4, 2, 15);
    }
    if g[north].open[4] {
        water_box(tk, p, 0, 1, 11, 0, 2, 12);
    }
    if g[north].open[5] {
        water_box(tk, p, 7, 1, 11, 7, 2, 12);
    }
    if g[south_up].open[3] {
        water_box(tk, p, 3, 5, 0, 4, 6, 0);
    }
    if g[south_up].open[5] {
        water_box(tk, p, 7, 5, 3, 7, 6, 4);
        tk.generate_box(5, 4, 2, 6, 4, 5, base_light, base_light, false);
        tk.generate_box(6, 1, 2, 6, 3, 2, base_light, base_light, false);
        tk.generate_box(6, 1, 5, 6, 3, 5, base_light, base_light, false);
    }
    if g[south_up].open[4] {
        water_box(tk, p, 0, 5, 3, 0, 6, 4);
        tk.generate_box(1, 4, 2, 2, 4, 5, base_light, base_light, false);
        tk.generate_box(1, 1, 2, 1, 3, 2, base_light, base_light, false);
        tk.generate_box(1, 1, 5, 1, 3, 5, base_light, base_light, false);
    }
    if g[north_up].open[2] {
        water_box(tk, p, 3, 5, 15, 4, 6, 15);
    }
    if g[north_up].open[4] {
        water_box(tk, p, 0, 5, 11, 0, 6, 12);
        tk.generate_box(1, 4, 10, 2, 4, 13, base_light, base_light, false);
        tk.generate_box(1, 1, 10, 1, 3, 10, base_light, base_light, false);
        tk.generate_box(1, 1, 13, 1, 3, 13, base_light, base_light, false);
    }
    if g[north_up].open[5] {
        water_box(tk, p, 7, 5, 11, 7, 6, 12);
        tk.generate_box(5, 4, 10, 6, 4, 13, base_light, base_light, false);
        tk.generate_box(6, 1, 10, 6, 3, 10, base_light, base_light, false);
        tk.generate_box(6, 1, 13, 6, 3, 13, base_light, base_light, false);
    }
}

#[allow(unused_variables, clippy::all)]
pub(super) fn room_double_z(
    tk: &mut Toolkit,
    p: &Pal,
    g: &[Room],
    room: usize,
    random: &mut FRandom,
    main_design: i32,
) {
    let (base_gray, base_light, base_black, dot_deco_data, lamp_block) =
        (p.gray, p.light, p.black, p.light, p.lamp);
    let north: usize = g[room].conn[2];
    let south: usize = room;
    if g[room].index / 25 > 0 {
        default_floor(tk, p, 0, 8, g[north].open[0]);
        default_floor(tk, p, 0, 0, g[south].open[0]);
    }
    if g[south].conn[1] == NONE {
        fill_only(tk, p, 1, 4, 1, 6, 4, 7, base_gray);
    }
    if g[north].conn[1] == NONE {
        fill_only(tk, p, 1, 4, 8, 6, 4, 14, base_gray);
    }
    tk.generate_box(0, 3, 0, 0, 3, 15, base_light, base_light, false);
    tk.generate_box(7, 3, 0, 7, 3, 15, base_light, base_light, false);
    tk.generate_box(1, 3, 0, 7, 3, 0, base_light, base_light, false);
    tk.generate_box(1, 3, 15, 6, 3, 15, base_light, base_light, false);
    tk.generate_box(0, 2, 0, 0, 2, 15, base_gray, base_gray, false);
    tk.generate_box(7, 2, 0, 7, 2, 15, base_gray, base_gray, false);
    tk.generate_box(1, 2, 0, 7, 2, 0, base_gray, base_gray, false);
    tk.generate_box(1, 2, 15, 6, 2, 15, base_gray, base_gray, false);
    tk.generate_box(0, 1, 0, 0, 1, 15, base_light, base_light, false);
    tk.generate_box(7, 1, 0, 7, 1, 15, base_light, base_light, false);
    tk.generate_box(1, 1, 0, 7, 1, 0, base_light, base_light, false);
    tk.generate_box(1, 1, 15, 6, 1, 15, base_light, base_light, false);
    tk.generate_box(1, 1, 1, 1, 1, 2, base_light, base_light, false);
    tk.generate_box(6, 1, 1, 6, 1, 2, base_light, base_light, false);
    tk.generate_box(1, 3, 1, 1, 3, 2, base_light, base_light, false);
    tk.generate_box(6, 3, 1, 6, 3, 2, base_light, base_light, false);
    tk.generate_box(1, 1, 13, 1, 1, 14, base_light, base_light, false);
    tk.generate_box(6, 1, 13, 6, 1, 14, base_light, base_light, false);
    tk.generate_box(1, 3, 13, 1, 3, 14, base_light, base_light, false);
    tk.generate_box(6, 3, 13, 6, 3, 14, base_light, base_light, false);
    tk.generate_box(2, 1, 6, 2, 3, 6, base_light, base_light, false);
    tk.generate_box(5, 1, 6, 5, 3, 6, base_light, base_light, false);
    tk.generate_box(2, 1, 9, 2, 3, 9, base_light, base_light, false);
    tk.generate_box(5, 1, 9, 5, 3, 9, base_light, base_light, false);
    tk.generate_box(3, 2, 6, 4, 2, 6, base_light, base_light, false);
    tk.generate_box(3, 2, 9, 4, 2, 9, base_light, base_light, false);
    tk.generate_box(2, 2, 7, 2, 2, 8, base_light, base_light, false);
    tk.generate_box(5, 2, 7, 5, 2, 8, base_light, base_light, false);
    tk.place_block(lamp_block, 2, 2, 5);
    tk.place_block(lamp_block, 5, 2, 5);
    tk.place_block(lamp_block, 2, 2, 10);
    tk.place_block(lamp_block, 5, 2, 10);
    tk.place_block(base_light, 2, 3, 5);
    tk.place_block(base_light, 5, 3, 5);
    tk.place_block(base_light, 2, 3, 10);
    tk.place_block(base_light, 5, 3, 10);
    if g[south].open[3] {
        water_box(tk, p, 3, 1, 0, 4, 2, 0);
    }
    if g[south].open[5] {
        water_box(tk, p, 7, 1, 3, 7, 2, 4);
    }
    if g[south].open[4] {
        water_box(tk, p, 0, 1, 3, 0, 2, 4);
    }
    if g[north].open[2] {
        water_box(tk, p, 3, 1, 15, 4, 2, 15);
    }
    if g[north].open[4] {
        water_box(tk, p, 0, 1, 11, 0, 2, 12);
    }
    if g[north].open[5] {
        water_box(tk, p, 7, 1, 11, 7, 2, 12);
    }
}

#[allow(unused_variables, clippy::all)]
pub(super) fn room_entry(
    tk: &mut Toolkit,
    p: &Pal,
    g: &[Room],
    room: usize,
    random: &mut FRandom,
    main_design: i32,
) {
    let (base_gray, base_light, base_black, dot_deco_data, lamp_block) =
        (p.gray, p.light, p.black, p.light, p.lamp);
    tk.generate_box(0, 3, 0, 2, 3, 7, base_light, base_light, false);
    tk.generate_box(5, 3, 0, 7, 3, 7, base_light, base_light, false);
    tk.generate_box(0, 2, 0, 1, 2, 7, base_light, base_light, false);
    tk.generate_box(6, 2, 0, 7, 2, 7, base_light, base_light, false);
    tk.generate_box(0, 1, 0, 0, 1, 7, base_light, base_light, false);
    tk.generate_box(7, 1, 0, 7, 1, 7, base_light, base_light, false);
    tk.generate_box(0, 1, 7, 7, 3, 7, base_light, base_light, false);
    tk.generate_box(1, 1, 0, 2, 3, 0, base_light, base_light, false);
    tk.generate_box(5, 1, 0, 6, 3, 0, base_light, base_light, false);
    if g[room].open[2] {
        water_box(tk, p, 3, 1, 7, 4, 2, 7);
    }
    if g[room].open[4] {
        water_box(tk, p, 0, 1, 3, 1, 2, 4);
    }
    if g[room].open[5] {
        water_box(tk, p, 6, 1, 3, 7, 2, 4);
    }
}

#[allow(unused_variables, clippy::all)]
pub(super) fn room_penthouse(
    tk: &mut Toolkit,
    p: &Pal,
    g: &[Room],
    room: usize,
    random: &mut FRandom,
    main_design: i32,
) {
    let (base_gray, base_light, base_black, dot_deco_data, lamp_block) =
        (p.gray, p.light, p.black, p.light, p.lamp);
    tk.generate_box(2, -1, 2, 11, -1, 11, base_light, base_light, false);
    tk.generate_box(0, -1, 0, 1, -1, 11, base_gray, base_gray, false);
    tk.generate_box(12, -1, 0, 13, -1, 11, base_gray, base_gray, false);
    tk.generate_box(2, -1, 0, 11, -1, 1, base_gray, base_gray, false);
    tk.generate_box(2, -1, 12, 11, -1, 13, base_gray, base_gray, false);
    tk.generate_box(0, 0, 0, 0, 0, 13, base_light, base_light, false);
    tk.generate_box(13, 0, 0, 13, 0, 13, base_light, base_light, false);
    tk.generate_box(1, 0, 0, 12, 0, 0, base_light, base_light, false);
    tk.generate_box(1, 0, 13, 12, 0, 13, base_light, base_light, false);
    {
        let mut i: i32 = 2;
        while i <= 11 {
            tk.place_block(lamp_block, 0, 0, i);
            tk.place_block(lamp_block, 13, 0, i);
            tk.place_block(lamp_block, i, 0, 0);
            i += 3;
        }
    }
    tk.generate_box(2, 0, 3, 4, 0, 9, base_light, base_light, false);
    tk.generate_box(9, 0, 3, 11, 0, 9, base_light, base_light, false);
    tk.generate_box(4, 0, 9, 9, 0, 11, base_light, base_light, false);
    tk.place_block(base_light, 5, 0, 8);
    tk.place_block(base_light, 8, 0, 8);
    tk.place_block(base_light, 10, 0, 10);
    tk.place_block(base_light, 3, 0, 10);
    tk.generate_box(3, 0, 3, 3, 0, 7, base_black, base_black, false);
    tk.generate_box(10, 0, 3, 10, 0, 7, base_black, base_black, false);
    tk.generate_box(6, 0, 10, 7, 0, 10, base_black, base_black, false);
    let mut x: i32 = 3;
    for i in 0..2 {
        {
            let mut z: i32 = 2;
            while z <= 8 {
                tk.generate_box(x, 0, z, x, 2, z, base_light, base_light, false);
                z += 3;
            }
        }
        x = 10;
    }
    tk.generate_box(5, 0, 10, 5, 2, 10, base_light, base_light, false);
    tk.generate_box(8, 0, 10, 8, 2, 10, base_light, base_light, false);
    tk.generate_box(6, -1, 7, 7, -1, 8, base_black, base_black, false);
    water_box(tk, p, 6, -1, 3, 7, -1, 4);
    // сущность (старший страж) не создаётся
}

#[allow(unused_variables, clippy::all)]
pub(super) fn room_simple(
    tk: &mut Toolkit,
    p: &Pal,
    g: &[Room],
    room: usize,
    random: &mut FRandom,
    main_design: i32,
) {
    let (base_gray, base_light, base_black, dot_deco_data, lamp_block) =
        (p.gray, p.light, p.black, p.light, p.lamp);
    if g[room].index / 25 > 0 {
        default_floor(tk, p, 0, 0, g[room].open[0]);
    }
    if g[room].conn[1] == NONE {
        fill_only(tk, p, 1, 4, 1, 6, 4, 6, base_gray);
    }
    let center_pillar: bool = main_design != 0
        && random.next_bool()
        && !g[room].open[0]
        && !g[room].open[1]
        && count_openings(&g[room]) > 1;
    if main_design == 0 {
        tk.generate_box(0, 1, 0, 2, 1, 2, base_light, base_light, false);
        tk.generate_box(0, 3, 0, 2, 3, 2, base_light, base_light, false);
        tk.generate_box(0, 2, 0, 0, 2, 2, base_gray, base_gray, false);
        tk.generate_box(1, 2, 0, 2, 2, 0, base_gray, base_gray, false);
        tk.place_block(lamp_block, 1, 2, 1);
        tk.generate_box(5, 1, 0, 7, 1, 2, base_light, base_light, false);
        tk.generate_box(5, 3, 0, 7, 3, 2, base_light, base_light, false);
        tk.generate_box(7, 2, 0, 7, 2, 2, base_gray, base_gray, false);
        tk.generate_box(5, 2, 0, 6, 2, 0, base_gray, base_gray, false);
        tk.place_block(lamp_block, 6, 2, 1);
        tk.generate_box(0, 1, 5, 2, 1, 7, base_light, base_light, false);
        tk.generate_box(0, 3, 5, 2, 3, 7, base_light, base_light, false);
        tk.generate_box(0, 2, 5, 0, 2, 7, base_gray, base_gray, false);
        tk.generate_box(1, 2, 7, 2, 2, 7, base_gray, base_gray, false);
        tk.place_block(lamp_block, 1, 2, 6);
        tk.generate_box(5, 1, 5, 7, 1, 7, base_light, base_light, false);
        tk.generate_box(5, 3, 5, 7, 3, 7, base_light, base_light, false);
        tk.generate_box(7, 2, 5, 7, 2, 7, base_gray, base_gray, false);
        tk.generate_box(5, 2, 7, 6, 2, 7, base_gray, base_gray, false);
        tk.place_block(lamp_block, 6, 2, 6);
        if g[room].open[3] {
            tk.generate_box(3, 3, 0, 4, 3, 0, base_light, base_light, false);
        } else {
            tk.generate_box(3, 3, 0, 4, 3, 1, base_light, base_light, false);
            tk.generate_box(3, 2, 0, 4, 2, 0, base_gray, base_gray, false);
            tk.generate_box(3, 1, 0, 4, 1, 1, base_light, base_light, false);
        }
        if g[room].open[2] {
            tk.generate_box(3, 3, 7, 4, 3, 7, base_light, base_light, false);
        } else {
            tk.generate_box(3, 3, 6, 4, 3, 7, base_light, base_light, false);
            tk.generate_box(3, 2, 7, 4, 2, 7, base_gray, base_gray, false);
            tk.generate_box(3, 1, 6, 4, 1, 7, base_light, base_light, false);
        }
        if g[room].open[4] {
            tk.generate_box(0, 3, 3, 0, 3, 4, base_light, base_light, false);
        } else {
            tk.generate_box(0, 3, 3, 1, 3, 4, base_light, base_light, false);
            tk.generate_box(0, 2, 3, 0, 2, 4, base_gray, base_gray, false);
            tk.generate_box(0, 1, 3, 1, 1, 4, base_light, base_light, false);
        }
        if g[room].open[5] {
            tk.generate_box(7, 3, 3, 7, 3, 4, base_light, base_light, false);
        } else {
            tk.generate_box(6, 3, 3, 7, 3, 4, base_light, base_light, false);
            tk.generate_box(7, 2, 3, 7, 2, 4, base_gray, base_gray, false);
            tk.generate_box(6, 1, 3, 7, 1, 4, base_light, base_light, false);
        }
    } else if main_design == 1 {
        tk.generate_box(2, 1, 2, 2, 3, 2, base_light, base_light, false);
        tk.generate_box(2, 1, 5, 2, 3, 5, base_light, base_light, false);
        tk.generate_box(5, 1, 5, 5, 3, 5, base_light, base_light, false);
        tk.generate_box(5, 1, 2, 5, 3, 2, base_light, base_light, false);
        tk.place_block(lamp_block, 2, 2, 2);
        tk.place_block(lamp_block, 2, 2, 5);
        tk.place_block(lamp_block, 5, 2, 5);
        tk.place_block(lamp_block, 5, 2, 2);
        tk.generate_box(0, 1, 0, 1, 3, 0, base_light, base_light, false);
        tk.generate_box(0, 1, 1, 0, 3, 1, base_light, base_light, false);
        tk.generate_box(0, 1, 7, 1, 3, 7, base_light, base_light, false);
        tk.generate_box(0, 1, 6, 0, 3, 6, base_light, base_light, false);
        tk.generate_box(6, 1, 7, 7, 3, 7, base_light, base_light, false);
        tk.generate_box(7, 1, 6, 7, 3, 6, base_light, base_light, false);
        tk.generate_box(6, 1, 0, 7, 3, 0, base_light, base_light, false);
        tk.generate_box(7, 1, 1, 7, 3, 1, base_light, base_light, false);
        tk.place_block(base_gray, 1, 2, 0);
        tk.place_block(base_gray, 0, 2, 1);
        tk.place_block(base_gray, 1, 2, 7);
        tk.place_block(base_gray, 0, 2, 6);
        tk.place_block(base_gray, 6, 2, 7);
        tk.place_block(base_gray, 7, 2, 6);
        tk.place_block(base_gray, 6, 2, 0);
        tk.place_block(base_gray, 7, 2, 1);
        if !g[room].open[3] {
            tk.generate_box(1, 3, 0, 6, 3, 0, base_light, base_light, false);
            tk.generate_box(1, 2, 0, 6, 2, 0, base_gray, base_gray, false);
            tk.generate_box(1, 1, 0, 6, 1, 0, base_light, base_light, false);
        }
        if !g[room].open[2] {
            tk.generate_box(1, 3, 7, 6, 3, 7, base_light, base_light, false);
            tk.generate_box(1, 2, 7, 6, 2, 7, base_gray, base_gray, false);
            tk.generate_box(1, 1, 7, 6, 1, 7, base_light, base_light, false);
        }
        if !g[room].open[4] {
            tk.generate_box(0, 3, 1, 0, 3, 6, base_light, base_light, false);
            tk.generate_box(0, 2, 1, 0, 2, 6, base_gray, base_gray, false);
            tk.generate_box(0, 1, 1, 0, 1, 6, base_light, base_light, false);
        }
        if !g[room].open[5] {
            tk.generate_box(7, 3, 1, 7, 3, 6, base_light, base_light, false);
            tk.generate_box(7, 2, 1, 7, 2, 6, base_gray, base_gray, false);
            tk.generate_box(7, 1, 1, 7, 1, 6, base_light, base_light, false);
        }
    } else if main_design == 2 {
        tk.generate_box(0, 1, 0, 0, 1, 7, base_light, base_light, false);
        tk.generate_box(7, 1, 0, 7, 1, 7, base_light, base_light, false);
        tk.generate_box(1, 1, 0, 6, 1, 0, base_light, base_light, false);
        tk.generate_box(1, 1, 7, 6, 1, 7, base_light, base_light, false);
        tk.generate_box(0, 2, 0, 0, 2, 7, base_black, base_black, false);
        tk.generate_box(7, 2, 0, 7, 2, 7, base_black, base_black, false);
        tk.generate_box(1, 2, 0, 6, 2, 0, base_black, base_black, false);
        tk.generate_box(1, 2, 7, 6, 2, 7, base_black, base_black, false);
        tk.generate_box(0, 3, 0, 0, 3, 7, base_light, base_light, false);
        tk.generate_box(7, 3, 0, 7, 3, 7, base_light, base_light, false);
        tk.generate_box(1, 3, 0, 6, 3, 0, base_light, base_light, false);
        tk.generate_box(1, 3, 7, 6, 3, 7, base_light, base_light, false);
        tk.generate_box(0, 1, 3, 0, 2, 4, base_black, base_black, false);
        tk.generate_box(7, 1, 3, 7, 2, 4, base_black, base_black, false);
        tk.generate_box(3, 1, 0, 4, 2, 0, base_black, base_black, false);
        tk.generate_box(3, 1, 7, 4, 2, 7, base_black, base_black, false);
        if g[room].open[3] {
            water_box(tk, p, 3, 1, 0, 4, 2, 0);
        }
        if g[room].open[2] {
            water_box(tk, p, 3, 1, 7, 4, 2, 7);
        }
        if g[room].open[4] {
            water_box(tk, p, 0, 1, 3, 0, 2, 4);
        }
        if g[room].open[5] {
            water_box(tk, p, 7, 1, 3, 7, 2, 4);
        }
    }
    if center_pillar {
        tk.generate_box(3, 1, 3, 4, 1, 4, base_light, base_light, false);
        tk.generate_box(3, 2, 3, 4, 2, 4, base_gray, base_gray, false);
        tk.generate_box(3, 3, 3, 4, 3, 4, base_light, base_light, false);
    }
}

#[allow(unused_variables, clippy::all)]
pub(super) fn room_simple_top(
    tk: &mut Toolkit,
    p: &Pal,
    g: &[Room],
    room: usize,
    random: &mut FRandom,
    main_design: i32,
) {
    let (base_gray, base_light, base_black, dot_deco_data, lamp_block) =
        (p.gray, p.light, p.black, p.light, p.lamp);
    if g[room].index / 25 > 0 {
        default_floor(tk, p, 0, 0, g[room].open[0]);
    }
    if g[room].conn[1] == NONE {
        fill_only(tk, p, 1, 4, 1, 6, 4, 6, base_gray);
    }
    for x in 1..=6 {
        for z in 1..=6 {
            if random.next_int_bounded(3) != 0 {
                let mut y0: i32 = 2
                    + (if random.next_int_bounded(4) == 0 {
                        0
                    } else {
                        1
                    });
                let mut wet_sponge = tk.state("minecraft:wet_sponge");
                tk.generate_box(x, y0, z, x, 3, z, wet_sponge, wet_sponge, false);
            }
        }
    }
    tk.generate_box(0, 1, 0, 0, 1, 7, base_light, base_light, false);
    tk.generate_box(7, 1, 0, 7, 1, 7, base_light, base_light, false);
    tk.generate_box(1, 1, 0, 6, 1, 0, base_light, base_light, false);
    tk.generate_box(1, 1, 7, 6, 1, 7, base_light, base_light, false);
    tk.generate_box(0, 2, 0, 0, 2, 7, base_black, base_black, false);
    tk.generate_box(7, 2, 0, 7, 2, 7, base_black, base_black, false);
    tk.generate_box(1, 2, 0, 6, 2, 0, base_black, base_black, false);
    tk.generate_box(1, 2, 7, 6, 2, 7, base_black, base_black, false);
    tk.generate_box(0, 3, 0, 0, 3, 7, base_light, base_light, false);
    tk.generate_box(7, 3, 0, 7, 3, 7, base_light, base_light, false);
    tk.generate_box(1, 3, 0, 6, 3, 0, base_light, base_light, false);
    tk.generate_box(1, 3, 7, 6, 3, 7, base_light, base_light, false);
    tk.generate_box(0, 1, 3, 0, 2, 4, base_black, base_black, false);
    tk.generate_box(7, 1, 3, 7, 2, 4, base_black, base_black, false);
    tk.generate_box(3, 1, 0, 4, 2, 0, base_black, base_black, false);
    tk.generate_box(3, 1, 7, 4, 2, 7, base_black, base_black, false);
    if g[room].open[3] {
        water_box(tk, p, 3, 1, 0, 4, 2, 0);
    }
}

#[allow(unused_variables, clippy::all)]
pub(super) fn room_wing(
    tk: &mut Toolkit,
    p: &Pal,
    g: &[Room],
    room: usize,
    random: &mut FRandom,
    main_design: i32,
) {
    let (base_gray, base_light, base_black, dot_deco_data, lamp_block) =
        (p.gray, p.light, p.black, p.light, p.lamp);
    if main_design == 0 {
        for i in 0..4 {
            tk.generate_box(
                10 - i,
                3 - i,
                20 - i,
                12 + i,
                3 - i,
                20,
                base_light,
                base_light,
                false,
            );
        }
        tk.generate_box(7, 0, 6, 15, 0, 16, base_light, base_light, false);
        tk.generate_box(6, 0, 6, 6, 3, 20, base_light, base_light, false);
        tk.generate_box(16, 0, 6, 16, 3, 20, base_light, base_light, false);
        tk.generate_box(7, 1, 7, 7, 1, 20, base_light, base_light, false);
        tk.generate_box(15, 1, 7, 15, 1, 20, base_light, base_light, false);
        tk.generate_box(7, 1, 6, 9, 3, 6, base_light, base_light, false);
        tk.generate_box(13, 1, 6, 15, 3, 6, base_light, base_light, false);
        tk.generate_box(8, 1, 7, 9, 1, 7, base_light, base_light, false);
        tk.generate_box(13, 1, 7, 14, 1, 7, base_light, base_light, false);
        tk.generate_box(9, 0, 5, 13, 0, 5, base_light, base_light, false);
        tk.generate_box(10, 0, 7, 12, 0, 7, base_black, base_black, false);
        tk.generate_box(8, 0, 10, 8, 0, 12, base_black, base_black, false);
        tk.generate_box(14, 0, 10, 14, 0, 12, base_black, base_black, false);
        {
            let mut z: i32 = 18;
            while z >= 7 {
                tk.place_block(lamp_block, 6, 3, z);
                tk.place_block(lamp_block, 16, 3, z);
                z -= 3;
            }
        }
        tk.place_block(lamp_block, 10, 0, 10);
        tk.place_block(lamp_block, 12, 0, 10);
        tk.place_block(lamp_block, 10, 0, 12);
        tk.place_block(lamp_block, 12, 0, 12);
        tk.place_block(lamp_block, 8, 3, 6);
        tk.place_block(lamp_block, 14, 3, 6);
        tk.place_block(base_light, 4, 2, 4);
        tk.place_block(lamp_block, 4, 1, 4);
        tk.place_block(base_light, 4, 0, 4);
        tk.place_block(base_light, 18, 2, 4);
        tk.place_block(lamp_block, 18, 1, 4);
        tk.place_block(base_light, 18, 0, 4);
        tk.place_block(base_light, 4, 2, 18);
        tk.place_block(lamp_block, 4, 1, 18);
        tk.place_block(base_light, 4, 0, 18);
        tk.place_block(base_light, 18, 2, 18);
        tk.place_block(lamp_block, 18, 1, 18);
        tk.place_block(base_light, 18, 0, 18);
        tk.place_block(base_light, 9, 7, 20);
        tk.place_block(base_light, 13, 7, 20);
        tk.generate_box(6, 0, 21, 7, 4, 21, base_light, base_light, false);
        tk.generate_box(15, 0, 21, 16, 4, 21, base_light, base_light, false);
        // сущность (старший страж) не создаётся
    } else if main_design == 1 {
        tk.generate_box(9, 3, 18, 13, 3, 20, base_light, base_light, false);
        tk.generate_box(9, 0, 18, 9, 2, 18, base_light, base_light, false);
        tk.generate_box(13, 0, 18, 13, 2, 18, base_light, base_light, false);
        let mut x: i32 = 9;
        let mut z: i32 = 20;
        let mut y: i32 = 5;
        for i in 0..2 {
            tk.place_block(base_light, x, 6, 20);
            tk.place_block(lamp_block, x, 5, 20);
            tk.place_block(base_light, x, 4, 20);
            x = 13;
        }
        tk.generate_box(7, 3, 7, 15, 3, 14, base_light, base_light, false);
        let mut var14: i32 = 10;
        for i in 0..2 {
            tk.generate_box(var14, 0, 10, var14, 6, 10, base_light, base_light, false);
            tk.generate_box(var14, 0, 12, var14, 6, 12, base_light, base_light, false);
            tk.place_block(lamp_block, var14, 0, 10);
            tk.place_block(lamp_block, var14, 0, 12);
            tk.place_block(lamp_block, var14, 4, 10);
            tk.place_block(lamp_block, var14, 4, 12);
            var14 = 12;
        }
        var14 = 8;
        for i in 0..2 {
            tk.generate_box(var14, 0, 7, var14, 2, 7, base_light, base_light, false);
            tk.generate_box(var14, 0, 14, var14, 2, 14, base_light, base_light, false);
            var14 = 14;
        }
        tk.generate_box(8, 3, 8, 8, 3, 13, base_black, base_black, false);
        tk.generate_box(14, 3, 8, 14, 3, 13, base_black, base_black, false);
        // сущность (старший страж) не создаётся
    }
}

#[allow(unused_variables, unused_mut, clippy::all)]
fn building_base(tk: &mut Toolkit, p: &Pal) {
    let (base_gray, base_light, base_black, dot_deco_data, lamp_block) =
        (p.gray, p.light, p.black, p.light, p.lamp);
    let mut water_height: i32 = p.sea.max(64) - tk.frame.bbox.min_y;
    water_box(tk, p, 0, 0, 0, 58, water_height, 58);
    building_wing(tk, p, false, 0);
    building_wing(tk, p, true, 33);
    building_entrance_archs(tk, p);
    building_entrance_wall(tk, p);
    building_roof_piece(tk, p);
    building_lower_wall(tk, p);
    building_middle_wall(tk, p);
    building_upper_wall(tk, p);
    for pillar_x in 0..7 {
        let mut pillar_z: i32 = 0;
        while pillar_z < 7 {
            if pillar_z == 0 && pillar_x == 3 {
                pillar_z = 6;
            }
            let mut bx: i32 = pillar_x * 9;
            let mut bz: i32 = pillar_z * 9;
            for w in 0..4 {
                for d in 0..4 {
                    tk.place_block(base_light, bx + w, 0, bz + d);
                    tk.fill_column_down(base_light, bx + w, -1, bz + d);
                }
            }
            if pillar_x != 0 && pillar_x != 6 {
                pillar_z += 6;
            } else {
                pillar_z += 1;
            }
        }
    }
    for i in 0..5 {
        water_box(tk, p, -1 - i, 0 + i * 2, -1 - i, -1 - i, 23, 58 + i);
        water_box(tk, p, 58 + i, 0 + i * 2, -1 - i, 58 + i, 23, 58 + i);
        water_box(tk, p, 0 - i, 0 + i * 2, -1 - i, 57 + i, 23, -1 - i);
        water_box(tk, p, 0 - i, 0 + i * 2, 58 + i, 57 + i, 23, 58 + i);
    }
}

#[allow(unused_variables, clippy::all)]
fn building_wing(tk: &mut Toolkit, p: &Pal, is_flipped: bool, xoff: i32) {
    let (base_gray, base_light, base_black, dot_deco_data, lamp_block) =
        (p.gray, p.light, p.black, p.light, p.lamp);
    let mut section_width: i32 = 24;
    if chunk_intersects(tk, xoff, 0, xoff + 23, 20) {
        tk.generate_box(
            xoff + 0,
            0,
            0,
            xoff + 24,
            0,
            20,
            base_gray,
            base_gray,
            false,
        );
        water_box(tk, p, xoff + 0, 1, 0, xoff + 24, 10, 20);
        for i in 0..4 {
            tk.generate_box(
                xoff + i,
                i + 1,
                i,
                xoff + i,
                i + 1,
                20,
                base_light,
                base_light,
                false,
            );
            tk.generate_box(
                xoff + i + 7,
                i + 5,
                i + 7,
                xoff + i + 7,
                i + 5,
                20,
                base_light,
                base_light,
                false,
            );
            tk.generate_box(
                xoff + 17 - i,
                i + 5,
                i + 7,
                xoff + 17 - i,
                i + 5,
                20,
                base_light,
                base_light,
                false,
            );
            tk.generate_box(
                xoff + 24 - i,
                i + 1,
                i,
                xoff + 24 - i,
                i + 1,
                20,
                base_light,
                base_light,
                false,
            );
            tk.generate_box(
                xoff + i + 1,
                i + 1,
                i,
                xoff + 23 - i,
                i + 1,
                i,
                base_light,
                base_light,
                false,
            );
            tk.generate_box(
                xoff + i + 8,
                i + 5,
                i + 7,
                xoff + 16 - i,
                i + 5,
                i + 7,
                base_light,
                base_light,
                false,
            );
        }
        tk.generate_box(xoff + 4, 4, 4, xoff + 6, 4, 20, base_gray, base_gray, false);
        tk.generate_box(xoff + 7, 4, 4, xoff + 17, 4, 6, base_gray, base_gray, false);
        tk.generate_box(
            xoff + 18,
            4,
            4,
            xoff + 20,
            4,
            20,
            base_gray,
            base_gray,
            false,
        );
        tk.generate_box(
            xoff + 11,
            8,
            11,
            xoff + 13,
            8,
            20,
            base_gray,
            base_gray,
            false,
        );
        tk.place_block(dot_deco_data, xoff + 12, 9, 12);
        tk.place_block(dot_deco_data, xoff + 12, 9, 15);
        tk.place_block(dot_deco_data, xoff + 12, 9, 18);
        let mut left_pos: i32 = xoff + (if is_flipped { 19 } else { 5 });
        let mut right_pos: i32 = xoff + (if is_flipped { 5 } else { 19 });
        {
            let mut z: i32 = 20;
            while z >= 5 {
                tk.place_block(dot_deco_data, left_pos, 5, z);
                z -= 3;
            }
        }
        {
            let mut z: i32 = 19;
            while z >= 7 {
                tk.place_block(dot_deco_data, right_pos, 5, z);
                z -= 3;
            }
        }
        for i in 0..4 {
            let mut pos: i32 = if is_flipped {
                xoff + 24 - (17 - i * 3)
            } else {
                xoff + 17 - i * 3
            };
            tk.place_block(dot_deco_data, pos, 5, 5);
        }
        tk.place_block(dot_deco_data, right_pos, 5, 5);
        tk.generate_box(
            xoff + 11,
            1,
            12,
            xoff + 13,
            7,
            12,
            base_gray,
            base_gray,
            false,
        );
        tk.generate_box(
            xoff + 12,
            1,
            11,
            xoff + 12,
            7,
            13,
            base_gray,
            base_gray,
            false,
        );
    }
}

#[allow(unused_variables, clippy::all)]
fn building_entrance_archs(tk: &mut Toolkit, p: &Pal) {
    let (base_gray, base_light, base_black, dot_deco_data, lamp_block) =
        (p.gray, p.light, p.black, p.light, p.lamp);
    if chunk_intersects(tk, 22, 5, 35, 17) {
        water_box(tk, p, 25, 0, 0, 32, 8, 20);
        for i in 0..4 {
            tk.generate_box(
                24,
                2,
                5 + i * 4,
                24,
                4,
                5 + i * 4,
                base_light,
                base_light,
                false,
            );
            tk.generate_box(
                22,
                4,
                5 + i * 4,
                23,
                4,
                5 + i * 4,
                base_light,
                base_light,
                false,
            );
            tk.place_block(base_light, 25, 5, 5 + i * 4);
            tk.place_block(base_light, 26, 6, 5 + i * 4);
            tk.place_block(lamp_block, 26, 5, 5 + i * 4);
            tk.generate_box(
                33,
                2,
                5 + i * 4,
                33,
                4,
                5 + i * 4,
                base_light,
                base_light,
                false,
            );
            tk.generate_box(
                34,
                4,
                5 + i * 4,
                35,
                4,
                5 + i * 4,
                base_light,
                base_light,
                false,
            );
            tk.place_block(base_light, 32, 5, 5 + i * 4);
            tk.place_block(base_light, 31, 6, 5 + i * 4);
            tk.place_block(lamp_block, 31, 5, 5 + i * 4);
            tk.generate_box(
                27,
                6,
                5 + i * 4,
                30,
                6,
                5 + i * 4,
                base_gray,
                base_gray,
                false,
            );
        }
    }
}

#[allow(unused_variables, clippy::all)]
fn building_entrance_wall(tk: &mut Toolkit, p: &Pal) {
    let (base_gray, base_light, base_black, dot_deco_data, lamp_block) =
        (p.gray, p.light, p.black, p.light, p.lamp);
    if chunk_intersects(tk, 15, 20, 42, 21) {
        tk.generate_box(15, 0, 21, 42, 0, 21, base_gray, base_gray, false);
        water_box(tk, p, 26, 1, 21, 31, 3, 21);
        tk.generate_box(21, 12, 21, 36, 12, 21, base_gray, base_gray, false);
        tk.generate_box(17, 11, 21, 40, 11, 21, base_gray, base_gray, false);
        tk.generate_box(16, 10, 21, 41, 10, 21, base_gray, base_gray, false);
        tk.generate_box(15, 7, 21, 42, 9, 21, base_gray, base_gray, false);
        tk.generate_box(16, 6, 21, 41, 6, 21, base_gray, base_gray, false);
        tk.generate_box(17, 5, 21, 40, 5, 21, base_gray, base_gray, false);
        tk.generate_box(21, 4, 21, 36, 4, 21, base_gray, base_gray, false);
        tk.generate_box(22, 3, 21, 26, 3, 21, base_gray, base_gray, false);
        tk.generate_box(31, 3, 21, 35, 3, 21, base_gray, base_gray, false);
        tk.generate_box(23, 2, 21, 25, 2, 21, base_gray, base_gray, false);
        tk.generate_box(32, 2, 21, 34, 2, 21, base_gray, base_gray, false);
        tk.generate_box(28, 4, 20, 29, 4, 21, base_light, base_light, false);
        tk.place_block(base_light, 27, 3, 21);
        tk.place_block(base_light, 30, 3, 21);
        tk.place_block(base_light, 26, 2, 21);
        tk.place_block(base_light, 31, 2, 21);
        tk.place_block(base_light, 25, 1, 21);
        tk.place_block(base_light, 32, 1, 21);
        for i in 0..7 {
            tk.place_block(base_black, 28 - i, 6 + i, 21);
            tk.place_block(base_black, 29 + i, 6 + i, 21);
        }
        for i in 0..4 {
            tk.place_block(base_black, 28 - i, 9 + i, 21);
            tk.place_block(base_black, 29 + i, 9 + i, 21);
        }
        tk.place_block(base_black, 28, 12, 21);
        tk.place_block(base_black, 29, 12, 21);
        for i in 0..3 {
            tk.place_block(base_black, 22 - i * 2, 8, 21);
            tk.place_block(base_black, 22 - i * 2, 9, 21);
            tk.place_block(base_black, 35 + i * 2, 8, 21);
            tk.place_block(base_black, 35 + i * 2, 9, 21);
        }
        water_box(tk, p, 15, 13, 21, 42, 15, 21);
        water_box(tk, p, 15, 1, 21, 15, 6, 21);
        water_box(tk, p, 16, 1, 21, 16, 5, 21);
        water_box(tk, p, 17, 1, 21, 20, 4, 21);
        water_box(tk, p, 21, 1, 21, 21, 3, 21);
        water_box(tk, p, 22, 1, 21, 22, 2, 21);
        water_box(tk, p, 23, 1, 21, 24, 1, 21);
        water_box(tk, p, 42, 1, 21, 42, 6, 21);
        water_box(tk, p, 41, 1, 21, 41, 5, 21);
        water_box(tk, p, 37, 1, 21, 40, 4, 21);
        water_box(tk, p, 36, 1, 21, 36, 3, 21);
        water_box(tk, p, 33, 1, 21, 34, 1, 21);
        water_box(tk, p, 35, 1, 21, 35, 2, 21);
    }
}

#[allow(unused_variables, clippy::all)]
fn building_roof_piece(tk: &mut Toolkit, p: &Pal) {
    let (base_gray, base_light, base_black, dot_deco_data, lamp_block) =
        (p.gray, p.light, p.black, p.light, p.lamp);
    if chunk_intersects(tk, 21, 21, 36, 36) {
        tk.generate_box(21, 0, 22, 36, 0, 36, base_gray, base_gray, false);
        water_box(tk, p, 21, 1, 22, 36, 23, 36);
        for i in 0..4 {
            tk.generate_box(
                21 + i,
                13 + i,
                21 + i,
                36 - i,
                13 + i,
                21 + i,
                base_light,
                base_light,
                false,
            );
            tk.generate_box(
                21 + i,
                13 + i,
                36 - i,
                36 - i,
                13 + i,
                36 - i,
                base_light,
                base_light,
                false,
            );
            tk.generate_box(
                21 + i,
                13 + i,
                22 + i,
                21 + i,
                13 + i,
                35 - i,
                base_light,
                base_light,
                false,
            );
            tk.generate_box(
                36 - i,
                13 + i,
                22 + i,
                36 - i,
                13 + i,
                35 - i,
                base_light,
                base_light,
                false,
            );
        }
        tk.generate_box(25, 16, 25, 32, 16, 32, base_gray, base_gray, false);
        tk.generate_box(25, 17, 25, 25, 19, 25, base_light, base_light, false);
        tk.generate_box(32, 17, 25, 32, 19, 25, base_light, base_light, false);
        tk.generate_box(25, 17, 32, 25, 19, 32, base_light, base_light, false);
        tk.generate_box(32, 17, 32, 32, 19, 32, base_light, base_light, false);
        tk.place_block(base_light, 26, 20, 26);
        tk.place_block(base_light, 27, 21, 27);
        tk.place_block(lamp_block, 27, 20, 27);
        tk.place_block(base_light, 26, 20, 31);
        tk.place_block(base_light, 27, 21, 30);
        tk.place_block(lamp_block, 27, 20, 30);
        tk.place_block(base_light, 31, 20, 31);
        tk.place_block(base_light, 30, 21, 30);
        tk.place_block(lamp_block, 30, 20, 30);
        tk.place_block(base_light, 31, 20, 26);
        tk.place_block(base_light, 30, 21, 27);
        tk.place_block(lamp_block, 30, 20, 27);
        tk.generate_box(28, 21, 27, 29, 21, 27, base_gray, base_gray, false);
        tk.generate_box(27, 21, 28, 27, 21, 29, base_gray, base_gray, false);
        tk.generate_box(28, 21, 30, 29, 21, 30, base_gray, base_gray, false);
        tk.generate_box(30, 21, 28, 30, 21, 29, base_gray, base_gray, false);
    }
}

#[allow(unused_variables, clippy::all)]
fn building_lower_wall(tk: &mut Toolkit, p: &Pal) {
    let (base_gray, base_light, base_black, dot_deco_data, lamp_block) =
        (p.gray, p.light, p.black, p.light, p.lamp);
    if chunk_intersects(tk, 0, 21, 6, 58) {
        tk.generate_box(0, 0, 21, 6, 0, 57, base_gray, base_gray, false);
        water_box(tk, p, 0, 1, 21, 6, 7, 57);
        tk.generate_box(4, 4, 21, 6, 4, 53, base_gray, base_gray, false);
        for i in 0..4 {
            tk.generate_box(
                i,
                i + 1,
                21,
                i,
                i + 1,
                57 - i,
                base_light,
                base_light,
                false,
            );
        }
        {
            let mut z: i32 = 23;
            while z < 53 {
                tk.place_block(dot_deco_data, 5, 5, z);
                z += 3;
            }
        }
        tk.place_block(dot_deco_data, 5, 5, 52);
        for i in 0..4 {
            tk.generate_box(
                i,
                i + 1,
                21,
                i,
                i + 1,
                57 - i,
                base_light,
                base_light,
                false,
            );
        }
        tk.generate_box(4, 1, 52, 6, 3, 52, base_gray, base_gray, false);
        tk.generate_box(5, 1, 51, 5, 3, 53, base_gray, base_gray, false);
    }
    if chunk_intersects(tk, 51, 21, 58, 58) {
        tk.generate_box(51, 0, 21, 57, 0, 57, base_gray, base_gray, false);
        water_box(tk, p, 51, 1, 21, 57, 7, 57);
        tk.generate_box(51, 4, 21, 53, 4, 53, base_gray, base_gray, false);
        for i in 0..4 {
            tk.generate_box(
                57 - i,
                i + 1,
                21,
                57 - i,
                i + 1,
                57 - i,
                base_light,
                base_light,
                false,
            );
        }
        {
            let mut z: i32 = 23;
            while z < 53 {
                tk.place_block(dot_deco_data, 52, 5, z);
                z += 3;
            }
        }
        tk.place_block(dot_deco_data, 52, 5, 52);
        tk.generate_box(51, 1, 52, 53, 3, 52, base_gray, base_gray, false);
        tk.generate_box(52, 1, 51, 52, 3, 53, base_gray, base_gray, false);
    }
    if chunk_intersects(tk, 0, 51, 57, 57) {
        tk.generate_box(7, 0, 51, 50, 0, 57, base_gray, base_gray, false);
        water_box(tk, p, 7, 1, 51, 50, 10, 57);
        for i in 0..4 {
            tk.generate_box(
                i + 1,
                i + 1,
                57 - i,
                56 - i,
                i + 1,
                57 - i,
                base_light,
                base_light,
                false,
            );
        }
    }
}

#[allow(unused_variables, clippy::all)]
fn building_middle_wall(tk: &mut Toolkit, p: &Pal) {
    let (base_gray, base_light, base_black, dot_deco_data, lamp_block) =
        (p.gray, p.light, p.black, p.light, p.lamp);
    if chunk_intersects(tk, 7, 21, 13, 50) {
        tk.generate_box(7, 0, 21, 13, 0, 50, base_gray, base_gray, false);
        water_box(tk, p, 7, 1, 21, 13, 10, 50);
        tk.generate_box(11, 8, 21, 13, 8, 53, base_gray, base_gray, false);
        for i in 0..4 {
            tk.generate_box(
                i + 7,
                i + 5,
                21,
                i + 7,
                i + 5,
                54,
                base_light,
                base_light,
                false,
            );
        }
        {
            let mut z: i32 = 21;
            while z <= 45 {
                tk.place_block(dot_deco_data, 12, 9, z);
                z += 3;
            }
        }
    }
    if chunk_intersects(tk, 44, 21, 50, 54) {
        tk.generate_box(44, 0, 21, 50, 0, 50, base_gray, base_gray, false);
        water_box(tk, p, 44, 1, 21, 50, 10, 50);
        tk.generate_box(44, 8, 21, 46, 8, 53, base_gray, base_gray, false);
        for i in 0..4 {
            tk.generate_box(
                50 - i,
                i + 5,
                21,
                50 - i,
                i + 5,
                54,
                base_light,
                base_light,
                false,
            );
        }
        {
            let mut z: i32 = 21;
            while z <= 45 {
                tk.place_block(dot_deco_data, 45, 9, z);
                z += 3;
            }
        }
    }
    if chunk_intersects(tk, 8, 44, 49, 54) {
        tk.generate_box(14, 0, 44, 43, 0, 50, base_gray, base_gray, false);
        water_box(tk, p, 14, 1, 44, 43, 10, 50);
        {
            let mut x: i32 = 12;
            while x <= 45 {
                tk.place_block(dot_deco_data, x, 9, 45);
                tk.place_block(dot_deco_data, x, 9, 52);
                if x == 12 || x == 18 || x == 24 || x == 33 || x == 39 || x == 45 {
                    tk.place_block(dot_deco_data, x, 9, 47);
                    tk.place_block(dot_deco_data, x, 9, 50);
                    tk.place_block(dot_deco_data, x, 10, 45);
                    tk.place_block(dot_deco_data, x, 10, 46);
                    tk.place_block(dot_deco_data, x, 10, 51);
                    tk.place_block(dot_deco_data, x, 10, 52);
                    tk.place_block(dot_deco_data, x, 11, 47);
                    tk.place_block(dot_deco_data, x, 11, 50);
                    tk.place_block(dot_deco_data, x, 12, 48);
                    tk.place_block(dot_deco_data, x, 12, 49);
                }
                x += 3;
            }
        }
        for i in 0..3 {
            tk.generate_box(
                8 + i,
                5 + i,
                54,
                49 - i,
                5 + i,
                54,
                base_gray,
                base_gray,
                false,
            );
        }
        tk.generate_box(11, 8, 54, 46, 8, 54, base_light, base_light, false);
        tk.generate_box(14, 8, 44, 43, 8, 53, base_gray, base_gray, false);
    }
}

#[allow(unused_variables, clippy::all)]
fn building_upper_wall(tk: &mut Toolkit, p: &Pal) {
    let (base_gray, base_light, base_black, dot_deco_data, lamp_block) =
        (p.gray, p.light, p.black, p.light, p.lamp);
    if chunk_intersects(tk, 14, 21, 20, 43) {
        tk.generate_box(14, 0, 21, 20, 0, 43, base_gray, base_gray, false);
        water_box(tk, p, 14, 1, 22, 20, 14, 43);
        tk.generate_box(18, 12, 22, 20, 12, 39, base_gray, base_gray, false);
        tk.generate_box(18, 12, 21, 20, 12, 21, base_light, base_light, false);
        for i in 0..4 {
            tk.generate_box(
                i + 14,
                i + 9,
                21,
                i + 14,
                i + 9,
                43 - i,
                base_light,
                base_light,
                false,
            );
        }
        {
            let mut z: i32 = 23;
            while z <= 39 {
                tk.place_block(dot_deco_data, 19, 13, z);
                z += 3;
            }
        }
    }
    if chunk_intersects(tk, 37, 21, 43, 43) {
        tk.generate_box(37, 0, 21, 43, 0, 43, base_gray, base_gray, false);
        water_box(tk, p, 37, 1, 22, 43, 14, 43);
        tk.generate_box(37, 12, 22, 39, 12, 39, base_gray, base_gray, false);
        tk.generate_box(37, 12, 21, 39, 12, 21, base_light, base_light, false);
        for i in 0..4 {
            tk.generate_box(
                43 - i,
                i + 9,
                21,
                43 - i,
                i + 9,
                43 - i,
                base_light,
                base_light,
                false,
            );
        }
        {
            let mut z: i32 = 23;
            while z <= 39 {
                tk.place_block(dot_deco_data, 38, 13, z);
                z += 3;
            }
        }
    }
    if chunk_intersects(tk, 15, 37, 42, 43) {
        tk.generate_box(21, 0, 37, 36, 0, 43, base_gray, base_gray, false);
        water_box(tk, p, 21, 1, 37, 36, 14, 43);
        tk.generate_box(21, 12, 37, 36, 12, 39, base_gray, base_gray, false);
        for i in 0..4 {
            tk.generate_box(
                15 + i,
                i + 9,
                43 - i,
                42 - i,
                i + 9,
                43 - i,
                base_light,
                base_light,
                false,
            );
        }
        {
            let mut x: i32 = 21;
            while x <= 36 {
                tk.place_block(dot_deco_data, x, 13, 38);
                x += 3;
            }
        }
    }
}
