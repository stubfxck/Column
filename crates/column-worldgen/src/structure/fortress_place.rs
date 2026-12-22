//! Постановка частей крепости (`NetherFortressPieces.*.postProcess`).

use super::bbox::BoundingBox;
use super::piece::{Piece, PieceData};
use super::toolkit::{Frame, Toolkit};
use crate::blocks::StateId;
use crate::features::FRandom;
use crate::features::level::{BlockView, FeatureLevel};
use crate::features::template::set_block;
use crate::random::{LegacyRandom, Random};

const LOOT: &str = "minecraft:chests/nether_bridge";

/// Инструменты и повторяющиеся состояния одной части.
struct Build<'a, 'l> {
    tk: Toolkit<'a, 'l>,
    brick: StateId,
}

impl Build<'_, '_> {
    /// Заборчик с соединениями по перечисленным сторонам.
    fn fence(&self, sides: &str) -> StateId {
        let props: Vec<String> = sides
            .chars()
            .map(|c| {
                let side = match c {
                    'n' => "north",
                    's' => "south",
                    'w' => "west",
                    _ => "east",
                };
                format!("{side}=true")
            })
            .collect();
        if props.is_empty() {
            self.tk.state("minecraft:nether_brick_fence")
        } else {
            self.tk.state(&format!(
                "minecraft:nether_brick_fence[{}]",
                props.join(",")
            ))
        }
    }

    fn stairs(&self, facing: &str) -> StateId {
        self.tk
            .state(&format!("minecraft:nether_brick_stairs[facing={facing}]"))
    }

    /// `generateBox` одним состоянием.
    fn fill(&mut self, state: StateId, from: (i32, i32, i32), to: (i32, i32, i32)) {
        self.tk.generate_box(
            from.0, from.1, from.2, to.0, to.1, to.2, state, state, false,
        );
    }

    fn bricks(&mut self, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32) {
        let brick = self.brick;
        self.fill(brick, (x0, y0, z0), (x1, y1, z1));
    }

    fn air(&mut self, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32) {
        self.tk.generate_air_box(x0, y0, z0, x1, y1, z1);
    }

    fn put(&mut self, state: StateId, x: i32, y: i32, z: i32) {
        self.tk.place_block(state, x, y, z);
    }

    /// Опоры вниз под прямоугольником основания.
    fn columns(&mut self, x0: i32, x1: i32, z0: i32, z1: i32) {
        for x in x0..=x1 {
            for z in z0..=z1 {
                self.tk.fill_column_down(self.brick, x, -1, z);
            }
        }
    }

    fn column(&mut self, x: i32, z: i32) {
        self.tk.fill_column_down(self.brick, x, -1, z);
    }
}

/// `postProcess` частей крепости.
pub fn post_process(
    piece: &mut Piece,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
) {
    let PieceData::Fortress { flag, seed } = piece.data else {
        unreachable!("часть крепости без своих данных");
    };
    let mut flag = flag;
    let kind = piece.kind;
    let frame = Frame::of(piece);
    let tk = Toolkit::new(level, chunk_bb, frame);
    let brick = tk.state("minecraft:nether_bricks");
    let mut b = Build { tk, brick };
    match kind {
        "nebcr" => bridge_crossing(&mut b),
        "nebef" => end_filler(&mut b, seed),
        "nebs" => bridge_straight(&mut b),
        "neccs" => corridor_stairs(&mut b),
        "nectb" => balcony(&mut b),
        "nece" => entrance(&mut b),
        "nescsc" => corridor_crossing(&mut b),
        "nesclt" => left_turn(&mut b, random, &mut flag),
        "nesc" => corridor(&mut b),
        "nescrt" => right_turn(&mut b, random, &mut flag),
        "necsr" => stalk_room(&mut b),
        "nemt" => throne(&mut b, &mut flag),
        "nerc" => room_crossing(&mut b),
        "nesr" => stairs_room(&mut b),
        other => unreachable!("часть крепости {other}"),
    }
    piece.data = PieceData::Fortress { flag, seed };
}

fn bridge_crossing(b: &mut Build) {
    b.bricks(7, 3, 0, 11, 4, 18);
    b.bricks(0, 3, 7, 18, 4, 11);
    b.air(8, 5, 0, 10, 7, 18);
    b.air(0, 5, 8, 18, 7, 10);
    b.bricks(7, 5, 0, 7, 5, 7);
    b.bricks(7, 5, 11, 7, 5, 18);
    b.bricks(11, 5, 0, 11, 5, 7);
    b.bricks(11, 5, 11, 11, 5, 18);
    b.bricks(0, 5, 7, 7, 5, 7);
    b.bricks(11, 5, 7, 18, 5, 7);
    b.bricks(0, 5, 11, 7, 5, 11);
    b.bricks(11, 5, 11, 18, 5, 11);
    b.bricks(7, 2, 0, 11, 2, 5);
    b.bricks(7, 2, 13, 11, 2, 18);
    b.bricks(7, 0, 0, 11, 1, 3);
    b.bricks(7, 0, 15, 11, 1, 18);
    for x in 7..=11 {
        for z in 0..=2 {
            b.column(x, z);
            b.column(x, 18 - z);
        }
    }
    b.bricks(0, 2, 7, 5, 2, 11);
    b.bricks(13, 2, 7, 18, 2, 11);
    b.bricks(0, 0, 7, 3, 1, 11);
    b.bricks(15, 0, 7, 18, 1, 11);
    for x in 0..=2 {
        for z in 7..=11 {
            b.column(x, z);
            b.column(18 - x, z);
        }
    }
}

/// Обломанный конец моста: длина каждой балки из своего ГСЧ части.
fn end_filler(b: &mut Build, seed: i32) {
    let mut own = LegacyRandom::new(i64::from(seed));
    for x in 0..=4 {
        for y in 3..=4 {
            let z = own.next_int_bounded(8);
            b.bricks(x, y, 0, x, y, z);
        }
    }
    let z = own.next_int_bounded(8);
    b.bricks(0, 5, 0, 0, 5, z);
    let z = own.next_int_bounded(8);
    b.bricks(4, 5, 0, 4, 5, z);
    for x in 0..=4 {
        let z = own.next_int_bounded(5);
        b.bricks(x, 2, 0, x, 2, z);
    }
    for x in 0..=4 {
        for y in 0..=1 {
            let z = own.next_int_bounded(3);
            b.bricks(x, y, 0, x, y, z);
        }
    }
}

fn bridge_straight(b: &mut Build) {
    b.bricks(0, 3, 0, 4, 4, 18);
    b.air(1, 5, 0, 3, 7, 18);
    b.bricks(0, 5, 0, 0, 5, 18);
    b.bricks(4, 5, 0, 4, 5, 18);
    b.bricks(0, 2, 0, 4, 2, 5);
    b.bricks(0, 2, 13, 4, 2, 18);
    b.bricks(0, 0, 0, 4, 1, 3);
    b.bricks(0, 0, 15, 4, 1, 18);
    for x in 0..=4 {
        for z in 0..=2 {
            b.column(x, z);
            b.column(x, 18 - z);
        }
    }
    let east = b.fence("nse");
    let west = b.fence("nsw");
    for (state, x) in [(east, 0), (west, 4)] {
        b.fill(state, (x, 1, 1), (x, 4, 1));
        b.fill(state, (x, 3, 4), (x, 4, 4));
        b.fill(state, (x, 3, 14), (x, 4, 14));
        b.fill(state, (x, 1, 17), (x, 4, 17));
    }
}

fn corridor_stairs(b: &mut Build) {
    let stairs = b.stairs("south");
    let ns = b.fence("ns");
    for step in 0..=9 {
        let floor = 1.max(7 - step);
        let roof = (floor + 5).max(14 - step).min(13);
        let z = step;
        b.bricks(0, 0, z, 4, floor, z);
        b.air(1, floor + 1, z, 3, roof - 1, z);
        if step <= 6 {
            for x in 1..=3 {
                b.put(stairs, x, floor + 1, z);
            }
        }
        b.bricks(0, roof, z, 4, roof, z);
        b.bricks(0, floor + 1, z, 0, roof - 1, z);
        b.bricks(4, floor + 1, z, 4, roof - 1, z);
        if step & 1 == 0 {
            b.fill(ns, (0, floor + 2, z), (0, floor + 3, z));
            b.fill(ns, (4, floor + 2, z), (4, floor + 3, z));
        }
        b.columns(0, 4, z, z);
    }
}

fn balcony(b: &mut Build) {
    let ns = b.fence("ns");
    let we = b.fence("we");
    b.bricks(0, 0, 0, 8, 1, 8);
    b.air(0, 2, 0, 8, 5, 8);
    b.bricks(0, 6, 0, 8, 6, 5);
    b.bricks(0, 2, 0, 2, 5, 0);
    b.bricks(6, 2, 0, 8, 5, 0);
    b.fill(we, (1, 3, 0), (1, 4, 0));
    b.fill(we, (7, 3, 0), (7, 4, 0));
    b.bricks(0, 2, 4, 8, 2, 8);
    b.air(1, 1, 4, 2, 2, 4);
    b.air(6, 1, 4, 7, 2, 4);
    b.fill(we, (1, 3, 8), (7, 3, 8));
    let es = b.fence("es");
    let ws = b.fence("ws");
    b.put(es, 0, 3, 8);
    b.put(ws, 8, 3, 8);
    b.fill(ns, (0, 3, 6), (0, 3, 7));
    b.fill(ns, (8, 3, 6), (8, 3, 7));
    b.bricks(0, 3, 4, 0, 5, 5);
    b.bricks(8, 3, 4, 8, 5, 5);
    b.bricks(1, 3, 5, 2, 5, 5);
    b.bricks(6, 3, 5, 7, 5, 5);
    b.fill(we, (1, 4, 5), (1, 5, 5));
    b.fill(we, (7, 4, 5), (7, 5, 5));
    for z in 0..=5 {
        for x in 0..=8 {
            b.column(x, z);
        }
    }
}

/// Стены и зубцы большого зала: общие для входа и комнаты с незерским наростом.
fn hall(b: &mut Build) {
    b.bricks(0, 3, 0, 12, 4, 12);
    b.air(0, 5, 0, 12, 13, 12);
    b.bricks(0, 5, 0, 1, 12, 12);
    b.bricks(11, 5, 0, 12, 12, 12);
    b.bricks(2, 5, 11, 4, 12, 12);
    b.bricks(8, 5, 11, 10, 12, 12);
    b.bricks(5, 9, 11, 7, 12, 12);
    b.bricks(2, 5, 0, 4, 12, 1);
    b.bricks(8, 5, 0, 10, 12, 1);
    b.bricks(5, 9, 0, 7, 12, 1);
    b.bricks(2, 11, 2, 10, 12, 10);
}

fn battlements(b: &mut Build) {
    let we = b.fence("we");
    let ns = b.fence("ns");
    let brick = b.brick;
    for i in (1..=11).step_by(2) {
        b.fill(we, (i, 10, 0), (i, 11, 0));
        b.fill(we, (i, 10, 12), (i, 11, 12));
        b.fill(ns, (0, 10, i), (0, 11, i));
        b.fill(ns, (12, 10, i), (12, 11, i));
        b.put(brick, i, 13, 0);
        b.put(brick, i, 13, 12);
        b.put(brick, 0, 13, i);
        b.put(brick, 12, 13, i);
        if i != 11 {
            b.put(we, i + 1, 13, 0);
            b.put(we, i + 1, 13, 12);
            b.put(ns, 0, 13, i + 1);
            b.put(ns, 12, 13, i + 1);
        }
    }
    for (sides, x, z) in [("ne", 0, 0), ("se", 0, 12), ("sw", 12, 12), ("nw", 12, 0)] {
        let corner = b.fence(sides);
        b.put(corner, x, 13, z);
    }
    let nsw = b.fence("nsw");
    let nse = b.fence("nse");
    for z in (3..=9).step_by(2) {
        b.fill(nsw, (1, 7, z), (1, 8, z));
        b.fill(nse, (11, 7, z), (11, 8, z));
    }
}

/// Пол крестом и опоры под большим залом.
fn hall_base(b: &mut Build) {
    b.bricks(4, 2, 0, 8, 2, 12);
    b.bricks(0, 2, 4, 12, 2, 8);
    b.bricks(4, 0, 0, 8, 1, 3);
    b.bricks(4, 0, 9, 8, 1, 12);
    b.bricks(0, 0, 4, 3, 1, 8);
    b.bricks(9, 0, 4, 12, 1, 8);
    for x in 4..=8 {
        for z in 0..=2 {
            b.column(x, z);
            b.column(x, 12 - z);
        }
    }
    for x in 0..=2 {
        for z in 4..=8 {
            b.column(x, z);
            b.column(12 - x, z);
        }
    }
}

fn entrance(b: &mut Build) {
    hall(b);
    let plain = b.fence("");
    b.fill(plain, (5, 8, 0), (7, 8, 0));
    battlements(b);
    hall_base(b);
    b.bricks(5, 5, 5, 7, 5, 7);
    b.air(6, 1, 6, 6, 4, 6);
    let brick = b.brick;
    b.put(brick, 6, 0, 6);
    let lava = b.tk.state("minecraft:lava");
    b.put(lava, 6, 5, 6);
    let pos = b.tk.world_pos(6, 5, 6);
    if b.tk.chunk_bb.is_inside(pos.0, pos.1, pos.2) {
        let fluid = crate::fluid::Fluid::of(b.tk.level.data, lava).expect("лава без жидкости");
        BlockView::schedule_fluid_tick(b.tk.level, pos.0, pos.1, pos.2, fluid.kind(), 0);
    }
}

fn corridor_crossing(b: &mut Build) {
    b.bricks(0, 0, 0, 4, 1, 4);
    b.air(0, 2, 0, 4, 5, 4);
    b.bricks(0, 2, 0, 0, 5, 0);
    b.bricks(4, 2, 0, 4, 5, 0);
    b.bricks(0, 2, 4, 0, 5, 4);
    b.bricks(4, 2, 4, 4, 5, 4);
    b.bricks(0, 6, 0, 4, 6, 4);
    b.columns(0, 4, 0, 4);
}

/// Сундук поворота коридора ставится один раз, в том чанке, где лежит его клетка.
fn corner_chest(b: &mut Build, random: &mut FRandom, needed: &mut bool, x: i32) {
    let pos = b.tk.world_pos(x, 2, 3);
    if *needed && b.tk.chunk_bb.is_inside(pos.0, pos.1, pos.2) {
        *needed = false;
        b.tk.create_chest(random, x, 2, 3, LOOT);
    }
}

fn left_turn(b: &mut Build, random: &mut FRandom, chest: &mut bool) {
    b.bricks(0, 0, 0, 4, 1, 4);
    b.air(0, 2, 0, 4, 5, 4);
    let we = b.fence("we");
    let ns = b.fence("ns");
    b.bricks(4, 2, 0, 4, 5, 4);
    b.fill(ns, (4, 3, 1), (4, 4, 1));
    b.fill(ns, (4, 3, 3), (4, 4, 3));
    b.bricks(0, 2, 0, 0, 5, 0);
    b.bricks(0, 2, 4, 3, 5, 4);
    b.fill(we, (1, 3, 4), (1, 4, 4));
    b.fill(we, (3, 3, 4), (3, 4, 4));
    corner_chest(b, random, chest, 3);
    b.bricks(0, 6, 0, 4, 6, 4);
    b.columns(0, 4, 0, 4);
}

fn corridor(b: &mut Build) {
    b.bricks(0, 0, 0, 4, 1, 4);
    b.air(0, 2, 0, 4, 5, 4);
    let ns = b.fence("ns");
    b.bricks(0, 2, 0, 0, 5, 4);
    b.bricks(4, 2, 0, 4, 5, 4);
    b.fill(ns, (0, 3, 1), (0, 4, 1));
    b.fill(ns, (0, 3, 3), (0, 4, 3));
    b.fill(ns, (4, 3, 1), (4, 4, 1));
    b.fill(ns, (4, 3, 3), (4, 4, 3));
    b.bricks(0, 6, 0, 4, 6, 4);
    b.columns(0, 4, 0, 4);
}

fn right_turn(b: &mut Build, random: &mut FRandom, chest: &mut bool) {
    b.bricks(0, 0, 0, 4, 1, 4);
    b.air(0, 2, 0, 4, 5, 4);
    let we = b.fence("we");
    let ns = b.fence("ns");
    b.bricks(0, 2, 0, 0, 5, 4);
    b.fill(ns, (0, 3, 1), (0, 4, 1));
    b.fill(ns, (0, 3, 3), (0, 4, 3));
    b.bricks(4, 2, 0, 4, 5, 0);
    b.bricks(1, 2, 4, 4, 5, 4);
    b.fill(we, (1, 3, 4), (1, 4, 4));
    b.fill(we, (3, 3, 4), (3, 4, 4));
    corner_chest(b, random, chest, 1);
    b.bricks(0, 6, 0, 4, 6, 4);
    b.columns(0, 4, 0, 4);
}

fn stalk_room(b: &mut Build) {
    hall(b);
    battlements(b);
    let nse = b.fence("nse");
    let nsw = b.fence("nsw");
    let stairs = b.stairs("north");
    for i in 0..=6 {
        let z = i + 4;
        for x in 5..=7 {
            b.put(stairs, x, 5 + i, z);
        }
        if (5..=8).contains(&z) {
            b.bricks(5, 5, z, 7, i + 4, z);
        } else if (9..=10).contains(&z) {
            b.bricks(5, 8, z, 7, i + 4, z);
        }
        if i >= 1 {
            b.air(5, 6 + i, z, 7, 9 + i, z);
        }
    }
    for x in 5..=7 {
        b.put(stairs, x, 12, 11);
    }
    b.fill(nse, (5, 6, 7), (5, 7, 7));
    b.fill(nsw, (7, 6, 7), (7, 7, 7));
    b.air(5, 13, 12, 7, 13, 12);
    b.bricks(2, 5, 2, 3, 5, 3);
    b.bricks(2, 5, 9, 3, 5, 10);
    b.bricks(2, 5, 4, 2, 5, 8);
    b.bricks(9, 5, 2, 10, 5, 3);
    b.bricks(9, 5, 9, 10, 5, 10);
    b.bricks(10, 5, 4, 10, 5, 8);
    let east = b.stairs("east");
    let west = b.stairs("west");
    for z in [2, 3, 9, 10] {
        b.put(west, 4, 5, z);
    }
    for z in [2, 3, 9, 10] {
        b.put(east, 8, 5, z);
    }
    let soul_sand = b.tk.state("minecraft:soul_sand");
    let wart = b.tk.state("minecraft:nether_wart");
    b.fill(soul_sand, (3, 4, 4), (4, 4, 8));
    b.fill(soul_sand, (8, 4, 4), (9, 4, 8));
    b.fill(wart, (3, 5, 4), (4, 5, 8));
    b.fill(wart, (8, 5, 4), (9, 5, 8));
    hall_base(b);
}

fn throne(b: &mut Build, spawner_placed: &mut bool) {
    b.air(0, 2, 0, 6, 7, 7);
    b.bricks(1, 0, 0, 5, 1, 7);
    b.bricks(1, 2, 1, 5, 2, 7);
    b.bricks(1, 3, 2, 5, 3, 7);
    b.bricks(1, 4, 3, 5, 4, 7);
    b.bricks(1, 2, 0, 1, 4, 2);
    b.bricks(5, 2, 0, 5, 4, 2);
    b.bricks(1, 5, 2, 1, 5, 3);
    b.bricks(5, 5, 2, 5, 5, 3);
    b.bricks(0, 5, 3, 0, 5, 8);
    b.bricks(6, 5, 3, 6, 5, 8);
    b.bricks(1, 5, 8, 5, 5, 8);
    let we = b.fence("we");
    let ns = b.fence("ns");
    let w = b.fence("w");
    let e = b.fence("e");
    b.put(w, 1, 6, 3);
    b.put(e, 5, 6, 3);
    let en = b.fence("en");
    let wn = b.fence("wn");
    b.put(en, 0, 6, 3);
    b.put(wn, 6, 6, 3);
    b.fill(ns, (0, 6, 4), (0, 6, 7));
    b.fill(ns, (6, 6, 4), (6, 6, 7));
    let es = b.fence("es");
    let ws = b.fence("ws");
    b.put(es, 0, 6, 8);
    b.put(ws, 6, 6, 8);
    b.fill(we, (1, 6, 8), (5, 6, 8));
    b.put(e, 1, 7, 8);
    b.fill(we, (2, 7, 8), (4, 7, 8));
    b.put(w, 5, 7, 8);
    b.put(e, 2, 8, 8);
    b.put(we, 3, 8, 8);
    b.put(w, 4, 8, 8);
    if !*spawner_placed {
        let pos = b.tk.world_pos(3, 5, 5);
        if b.tk.chunk_bb.is_inside(pos.0, pos.1, pos.2) {
            *spawner_placed = true;
            let spawner = b.tk.state("minecraft:spawner");
            set_block(b.tk.level, pos, spawner, 2);
            b.tk.level.set_spawner_mob(pos, "minecraft:blaze");
        }
    }
    b.columns(0, 6, 0, 6);
}

fn room_crossing(b: &mut Build) {
    b.bricks(0, 0, 0, 6, 1, 6);
    b.air(0, 2, 0, 6, 7, 6);
    b.bricks(0, 2, 0, 1, 6, 0);
    b.bricks(0, 2, 6, 1, 6, 6);
    b.bricks(5, 2, 0, 6, 6, 0);
    b.bricks(5, 2, 6, 6, 6, 6);
    b.bricks(0, 2, 0, 0, 6, 1);
    b.bricks(0, 2, 5, 0, 6, 6);
    b.bricks(6, 2, 0, 6, 6, 1);
    b.bricks(6, 2, 5, 6, 6, 6);
    let we = b.fence("we");
    let ns = b.fence("ns");
    b.bricks(2, 6, 0, 4, 6, 0);
    b.fill(we, (2, 5, 0), (4, 5, 0));
    b.bricks(2, 6, 6, 4, 6, 6);
    b.fill(we, (2, 5, 6), (4, 5, 6));
    b.bricks(0, 6, 2, 0, 6, 4);
    b.fill(ns, (0, 5, 2), (0, 5, 4));
    b.bricks(6, 6, 2, 6, 6, 4);
    b.fill(ns, (6, 5, 2), (6, 5, 4));
    b.columns(0, 6, 0, 6);
}

fn stairs_room(b: &mut Build) {
    b.bricks(0, 0, 0, 6, 1, 6);
    b.air(0, 2, 0, 6, 10, 6);
    b.bricks(0, 2, 0, 1, 8, 0);
    b.bricks(5, 2, 0, 6, 8, 0);
    b.bricks(0, 2, 1, 0, 8, 6);
    b.bricks(6, 2, 1, 6, 8, 6);
    b.bricks(1, 2, 6, 5, 8, 6);
    let we = b.fence("we");
    let ns = b.fence("ns");
    b.fill(ns, (0, 3, 2), (0, 5, 4));
    b.fill(ns, (6, 3, 2), (6, 5, 2));
    b.fill(ns, (6, 3, 4), (6, 5, 4));
    let brick = b.brick;
    b.put(brick, 5, 2, 5);
    b.bricks(4, 2, 5, 4, 3, 5);
    b.bricks(3, 2, 5, 3, 4, 5);
    b.bricks(2, 2, 5, 2, 5, 5);
    b.bricks(1, 2, 5, 1, 6, 5);
    b.bricks(1, 7, 1, 5, 7, 4);
    b.air(6, 8, 2, 6, 8, 4);
    b.bricks(2, 6, 0, 4, 8, 0);
    b.fill(we, (2, 5, 0), (4, 5, 0));
    b.columns(0, 6, 0, 6);
}
