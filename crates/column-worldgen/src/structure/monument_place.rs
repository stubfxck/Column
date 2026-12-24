//! Постановка океанского монумента: здание и его комнаты.
//!
//! Геометрия описана через несколько примитивов [`Painter`]: объем, кольцо стен, затопление,
//! заплатка потолка, проем. Симметричные детали задаются один раз и отражаются. Координаты
//! локальные для части. Там, где объемы из разных материалов пересекаются, порядок вызовов важен.
//! Стражи-старейшины стоят в крыльях и надстройке.

use std::ops::RangeInclusive;

use super::bbox::BoundingBox;
use super::monument::{ChildKind, DOWN, EAST, NONE, NORTH, Room, SOUTH, UP, WEST, count_openings};
use super::piece::{Piece, PieceData};
use super::toolkit::{Frame, Toolkit};
use crate::blocks::StateId;
use crate::features::FRandom;
use crate::features::finalize;
use crate::features::level::FeatureLevel;
use crate::features::spawned;
use crate::random::Random;

use Mat::{Dark, Gold, Gray, Lamp, Light, Sponge};

/// Материал: призмарин, кирпичи, темный призмарин, морской фонарь, золото, мокрая губка.
#[derive(Clone, Copy)]
enum Mat {
    Gray,
    Light,
    Dark,
    Lamp,
    Gold,
    Sponge,
}

/// Отрезок по одной оси, обе границы включительно.
#[derive(Clone, Copy)]
struct Span(i32, i32);

impl From<i32> for Span {
    fn from(v: i32) -> Self {
        Self(v, v)
    }
}

impl From<RangeInclusive<i32>> for Span {
    fn from(r: RangeInclusive<i32>) -> Self {
        Self(*r.start(), *r.end())
    }
}

impl Span {
    /// Отражение: `sum` это сумма симметричных координат.
    fn mirrored(self, sum: i32) -> Self {
        Self(sum - self.1, sum - self.0)
    }
}

/// Преобразование локального `x`: сдвиг (крылья) или отражение (правая половина стен).
#[derive(Clone, Copy)]
enum XMap {
    Shift(i32),
    Reflect(i32),
}

impl XMap {
    fn apply(self, s: Span) -> Span {
        match self {
            Self::Shift(d) => Span(s.0 + d, s.1 + d),
            Self::Reflect(sum) => s.mirrored(sum),
        }
    }
}

/// Состояния блоков монумента и параметры воды.
struct Palette {
    states: [StateId; 6],
    water: StateId,
    /// Блоки, которые затопление не трогает: лед трех видов и сама вода.
    keep: [u32; 4],
    sea: i32,
}

impl Palette {
    fn new(level: &FeatureLevel) -> Self {
        let data = level.data;
        let state = |name: &str| {
            data.state(name)
                .unwrap_or_else(|e| panic!("состояние {name}: {e}"))
        };
        let index = |name: &str| data.reg.block_index(name).expect("блок монумента");
        Self {
            states: [
                state("minecraft:prismarine"),
                state("minecraft:prismarine_bricks"),
                state("minecraft:dark_prismarine"),
                state("minecraft:sea_lantern"),
                state("minecraft:gold_block"),
                state("minecraft:wet_sponge"),
            ],
            water: state("minecraft:water"),
            keep: [
                index("minecraft:ice"),
                index("minecraft:packed_ice"),
                index("minecraft:blue_ice"),
                index("minecraft:water"),
            ],
            sea: level.sea_level,
        }
    }
}

/// Кисть одной части: переводит локальные объемы в блоки мира в пределах рамки чанка.
struct Painter<'a, 'l, 'p> {
    tk: Toolkit<'a, 'l>,
    pal: &'p Palette,
    x_map: XMap,
}

impl Painter<'_, '_, '_> {
    /// `OceanMonumentPiece.spawnElder`.
    fn elder(&mut self, x: i32, y: i32, z: i32) {
        let at = self.tk.frame.world_pos(x, y, z);
        if self.tk.chunk_bb.is_inside(at.0, at.1, at.2) {
            let elder = spawned::resident("minecraft:elder_guardian", at);
            finalize::add(self.tk.level, elder);
        }
    }

    fn each(&mut self, x: Span, y: Span, z: Span, mut f: impl FnMut(&mut Self, i32, i32, i32)) {
        let x = self.x_map.apply(x);
        for py in y.0..=y.1 {
            for px in x.0..=x.1 {
                for pz in z.0..=z.1 {
                    f(self, px, py, pz);
                }
            }
        }
    }

    fn fill(&mut self, m: Mat, x: impl Into<Span>, y: impl Into<Span>, z: impl Into<Span>) {
        let state = self.pal.states[m as usize];
        self.each(x.into(), y.into(), z.into(), |p, x, y, z| {
            p.tk.place_block(state, x, y, z);
        });
    }

    /// Затопление объема: ниже уровня моря вода, выше воздух; лед и вода остаются.
    fn flood(&mut self, x: impl Into<Span>, y: impl Into<Span>, z: impl Into<Span>) {
        self.each(x.into(), y.into(), z.into(), |p, x, y, z| {
            let block = p.tk.get_block(x, y, z);
            if !p
                .pal
                .keep
                .contains(&p.tk.level.data.reg.block_index_of(block))
            {
                let dry = p.tk.frame.world_y(y) >= p.pal.sea;
                let state = if dry { p.tk.air() } else { p.pal.water };
                p.tk.place_block(state, x, y, z);
            }
        });
    }

    /// Заплатка потолка: призмарин только там, где сейчас вода.
    fn cap(&mut self, x: impl Into<Span>, y: i32, z: impl Into<Span>) {
        let gray = self.pal.states[Gray as usize];
        self.each(x.into(), y.into(), z.into(), |p, x, y, z| {
            if p.tk.get_block(x, y, z) == p.pal.water {
                p.tk.place_block(gray, x, y, z);
            }
        });
    }

    /// Один и тот же объем и его отражение по `x` (`sum` это сумма симметричных координат).
    fn pair_x(
        &mut self,
        sum: i32,
        m: Mat,
        x: impl Into<Span>,
        y: impl Into<Span>,
        z: impl Into<Span>,
    ) {
        let (x, y, z) = (x.into(), y.into(), z.into());
        self.fill(m, x, y, z);
        self.fill(m, x.mirrored(sum), y, z);
    }

    /// Четыре отражения по `x` и `z`.
    fn quad(
        &mut self,
        (sum_x, sum_z): (i32, i32),
        m: Mat,
        x: impl Into<Span>,
        y: impl Into<Span>,
        z: impl Into<Span>,
    ) {
        let (x, y, z) = (x.into(), y.into(), z.into());
        self.pair_x(sum_x, m, x, y, z);
        self.pair_x(sum_x, m, x, y, z.mirrored(sum_z));
    }

    /// Стены по периметру `0..=x1` на `0..=z1` на высоте `y`.
    fn ring(&mut self, m: Mat, x1: i32, y: i32, z1: i32) {
        self.fill(m, 0, y, 0..=z1);
        self.fill(m, x1, y, 0..=z1);
        self.fill(m, 1..=x1, y, 0);
        self.fill(m, 1..=x1 - 1, y, z1);
    }

    /// Объем у стены `dir` ячейки 8 на 8: `along` вдоль стены, `depth` от нее внутрь.
    fn side(
        &mut self,
        dir: usize,
        m: Mat,
        along: impl Into<Span>,
        y: impl Into<Span>,
        depth: impl Into<Span>,
    ) {
        let (along, depth) = (along.into(), depth.into());
        let (x, z) = match dir {
            SOUTH => (along, depth),
            NORTH => (along, depth.mirrored(7)),
            WEST => (depth, along),
            _ => (depth.mirrored(7), along),
        };
        self.fill(m, x, y, z);
    }

    /// Проемы ячейки с углом `(x, y, z)`: 2 на 2 посередине тех стен из `dirs`, что открыты.
    fn doors(&mut self, room: &Room, dirs: &[usize], (x, y, z): (i32, i32, i32)) {
        for &dir in dirs.iter().filter(|&&d| room.open[d]) {
            let (dx, dz) = match dir {
                SOUTH => ((3, 4), (0, 0)),
                NORTH => ((3, 4), (7, 7)),
                WEST => ((0, 0), (3, 4)),
                _ => ((7, 7), (3, 4)),
            };
            self.flood(x + dx.0..=x + dx.1, y..=y + 1, z + dz.0..=z + dz.1);
        }
    }

    /// Пол ячейки с углом `(x, z)`; при проходе вниз в середине остается отверстие с каймой.
    fn floor(&mut self, x: i32, z: i32, hole: bool) {
        if !hole {
            self.fill(Gray, x..=x + 7, 0, z..=z + 7);
            return;
        }
        self.fill(Gray, x..=x + 2, 0, z..=z + 7);
        self.fill(Gray, x + 5..=x + 7, 0, z..=z + 7);
        self.fill(Gray, x + 3..=x + 4, 0, z..=z + 2);
        self.fill(Gray, x + 3..=x + 4, 0, z + 5..=z + 7);
        self.fill(Light, x + 3..=x + 4, 0, z + 2);
        self.fill(Light, x + 3..=x + 4, 0, z + 5);
        self.fill(Light, x + 2, 0, z + 3..=z + 4);
        self.fill(Light, x + 5, 0, z + 3..=z + 4);
    }

    /// Пересекает ли прямоугольник части (без преобразования `x`) рамку чанка.
    fn visible(&self, (x0, z0, x1, z1): (i32, i32, i32, i32)) -> bool {
        let f = &self.tk.frame;
        let (ax, az) = (f.world_x(x0, z0), f.world_z(x0, z0));
        let (bx, bz) = (f.world_x(x1, z1), f.world_z(x1, z1));
        self.tk
            .chunk_bb
            .intersects_xz(ax.min(bx), az.min(bz), ax.max(bx), az.max(bz))
    }
}

/// Полоса стен высоких комнат: призмарин на втором и шестом уровне, иначе кирпичи.
fn stripe(y: i32) -> Mat {
    if y == 2 || y == 6 { Gray } else { Light }
}

/// У комнат выше нижнего этажа есть собственный пол.
fn raised(room: &Room) -> bool {
    room.index / 25 > 0
}

// Здание

fn building(p: &mut Painter, waterline: i32) {
    p.flood(0..=58, 0..=waterline, 0..=58);
    wing(p, 0, false);
    wing(p, 33, true);
    entrance_arches(p);
    entrance_wall(p);
    roof(p);
    lower_wall(p);
    middle_wall(p);
    upper_wall(p);
    foundation(p);
    // ступенчатый ров вокруг основания
    for i in 0..5 {
        let y = i * 2..=23;
        p.flood(-1 - i, y.clone(), -1 - i..=58 + i);
        p.flood(58 + i, y.clone(), -1 - i..=58 + i);
        p.flood(-i..=57 + i, y.clone(), -1 - i);
        p.flood(-i..=57 + i, y, 58 + i);
    }
}

/// Крыло у входа; правое крыло сдвинуто на 33 блока и зеркально расставляет вставки.
fn wing(p: &mut Painter, offset: i32, right: bool) {
    if !p.visible((offset, 0, offset + 23, 20)) {
        return;
    }
    p.x_map = XMap::Shift(offset);
    p.fill(Gray, 0..=24, 0, 0..=20);
    p.flood(0..=24, 1..=10, 0..=20);
    // ступенчатый двухъярусный карниз
    for i in 0..4 {
        p.pair_x(24, Light, i, i + 1, i..=20);
        p.pair_x(24, Light, i + 7, i + 5, i + 7..=20);
        p.fill(Light, i + 1..=23 - i, i + 1, i);
        p.fill(Light, i + 8..=16 - i, i + 5, i + 7);
    }
    p.pair_x(24, Gray, 4..=6, 4, 4..=20);
    p.fill(Gray, 7..=17, 4, 4..=6);
    p.fill(Gray, 11..=13, 8, 11..=20);
    for z in [12, 15, 18] {
        p.fill(Light, 12, 9, z);
    }
    let (inner, outer) = if right { (19, 5) } else { (5, 19) };
    for z in (5..=20).rev().step_by(3) {
        p.fill(Light, inner, 5, z);
    }
    for z in (7..=19).rev().step_by(3) {
        p.fill(Light, outer, 5, z);
    }
    for i in 0..4 {
        let x = 17 - i * 3;
        p.fill(Light, if right { 24 - x } else { x }, 5, 5);
    }
    p.fill(Light, outer, 5, 5);
    p.fill(Gray, 11..=13, 1..=7, 12);
    p.fill(Gray, 12, 1..=7, 11..=13);
    p.x_map = XMap::Shift(0);
}

/// Четыре арки прохода к входу.
fn entrance_arches(p: &mut Painter) {
    if !p.visible((22, 5, 35, 17)) {
        return;
    }
    p.flood(25..=32, 0..=8, 0..=20);
    for z in [5, 9, 13, 17] {
        p.pair_x(57, Light, 24, 2..=4, z);
        p.pair_x(57, Light, 22..=23, 4, z);
        p.pair_x(57, Light, 25, 5, z);
        p.pair_x(57, Light, 26, 6, z);
        p.pair_x(57, Lamp, 26, 5, z);
        p.fill(Gray, 27..=30, 6, z);
    }
}

/// Фронтон с темным узором; все детали симметричны относительно оси входа.
fn entrance_wall(p: &mut Painter) {
    if !p.visible((15, 20, 42, 21)) {
        return;
    }
    p.fill(Gray, 15..=42, 0, 21);
    p.flood(26..=31, 1..=3, 21);
    for (y, x) in [(12, 21), (11, 17), (10, 16), (6, 16), (5, 17), (4, 21)] {
        p.fill(Gray, x..=57 - x, y, 21);
    }
    p.fill(Gray, 15..=42, 7..=9, 21);
    p.pair_x(57, Gray, 22..=26, 3, 21);
    p.pair_x(57, Gray, 23..=25, 2, 21);
    p.fill(Light, 28..=29, 4, 20..=21);
    for (x, y) in [(27, 3), (26, 2), (25, 1)] {
        p.pair_x(57, Light, x, y, 21);
    }
    for i in 0..7 {
        p.pair_x(57, Dark, 28 - i, 6 + i, 21);
    }
    for i in 0..4 {
        p.pair_x(57, Dark, 28 - i, 9 + i, 21);
    }
    p.pair_x(57, Dark, 28, 12, 21);
    for x in [22, 20, 18] {
        p.pair_x(57, Dark, x, 8..=9, 21);
    }
    p.flood(15..=42, 13..=15, 21);
    // ступенчатые проемы по бокам входа: (первый x, последний x, верх)
    for (x0, x1, top) in [
        (15, 15, 6),
        (16, 16, 5),
        (17, 20, 4),
        (21, 21, 3),
        (22, 22, 2),
        (23, 24, 1),
    ] {
        p.flood(x0..=x1, 1..=top, 21);
        p.flood(57 - x1..=57 - x0, 1..=top, 21);
    }
}

/// Крыша над центральной частью: ступени, шпили и фонари.
fn roof(p: &mut Painter) {
    if !p.visible((21, 21, 36, 36)) {
        return;
    }
    p.fill(Gray, 21..=36, 0, 22..=36);
    p.flood(21..=36, 1..=23, 22..=36);
    for i in 0..4 {
        let (lo, hi, y) = (21 + i, 36 - i, 13 + i);
        p.fill(Light, lo..=hi, y, lo);
        p.fill(Light, lo..=hi, y, hi);
        p.fill(Light, lo, y, lo + 1..=hi - 1);
        p.fill(Light, hi, y, lo + 1..=hi - 1);
    }
    p.fill(Gray, 25..=32, 16, 25..=32);
    let both = (57, 57);
    p.quad(both, Light, 25, 17..=19, 25);
    p.quad(both, Light, 26, 20, 26);
    p.quad(both, Light, 27, 21, 27);
    p.quad(both, Lamp, 27, 20, 27);
    p.fill(Gray, 28..=29, 21, 27);
    p.fill(Gray, 27, 21, 28..=29);
    p.fill(Gray, 28..=29, 21, 30);
    p.fill(Gray, 30, 21, 28..=29);
}

/// Нижний пояс стен: левая и правая стороны зеркальны, затем задняя.
fn lower_wall(p: &mut Painter) {
    for (right, guard) in [(false, (0, 21, 6, 58)), (true, (51, 21, 58, 58))] {
        if !p.visible(guard) {
            continue;
        }
        p.x_map = if right {
            XMap::Reflect(57)
        } else {
            XMap::Shift(0)
        };
        p.fill(Gray, 0..=6, 0, 21..=57);
        p.flood(0..=6, 1..=7, 21..=57);
        p.fill(Gray, 4..=6, 4, 21..=53);
        for i in 0..4 {
            p.fill(Light, i, i + 1, 21..=57 - i);
        }
        for z in (23..53).step_by(3) {
            p.fill(Light, 5, 5, z);
        }
        p.fill(Light, 5, 5, 52);
        p.fill(Gray, 4..=6, 1..=3, 52);
        p.fill(Gray, 5, 1..=3, 51..=53);
        p.x_map = XMap::Shift(0);
    }
    if p.visible((0, 51, 57, 57)) {
        p.fill(Gray, 7..=50, 0, 51..=57);
        p.flood(7..=50, 1..=10, 51..=57);
        for i in 0..4 {
            p.fill(Light, i + 1..=56 - i, i + 1, 57 - i);
        }
    }
}

/// Средний пояс: боковые стороны и задняя с лестницей из вставок.
fn middle_wall(p: &mut Painter) {
    for (right, guard) in [(false, (7, 21, 13, 50)), (true, (44, 21, 50, 54))] {
        if !p.visible(guard) {
            continue;
        }
        p.x_map = if right {
            XMap::Reflect(57)
        } else {
            XMap::Shift(0)
        };
        p.fill(Gray, 7..=13, 0, 21..=50);
        p.flood(7..=13, 1..=10, 21..=50);
        p.fill(Gray, 11..=13, 8, 21..=53);
        for i in 0..4 {
            p.fill(Light, i + 7, i + 5, 21..=54);
        }
        for z in (21..=45).step_by(3) {
            p.fill(Light, 12, 9, z);
        }
        p.x_map = XMap::Shift(0);
    }
    if !p.visible((8, 44, 49, 54)) {
        return;
    }
    p.fill(Gray, 14..=43, 0, 44..=50);
    p.flood(14..=43, 1..=10, 44..=50);
    for x in (12..=45).step_by(3) {
        p.fill(Light, x, 9, 45);
        p.fill(Light, x, 9, 52);
        // через шаг на вставках стоят пирамидки
        if [12, 18, 24, 33, 39, 45].contains(&x) {
            for (y, z) in [(9, 47), (9, 50), (10, 45), (10, 46), (10, 51), (10, 52)] {
                p.fill(Light, x, y, z);
            }
            for (y, z) in [(11, 47), (11, 50), (12, 48), (12, 49)] {
                p.fill(Light, x, y, z);
            }
        }
    }
    for i in 0..3 {
        p.fill(Gray, 8 + i..=49 - i, 5 + i, 54);
    }
    p.fill(Light, 11..=46, 8, 54);
    p.fill(Gray, 14..=43, 8, 44..=53);
}

/// Верхний пояс: боковые стороны и задняя.
fn upper_wall(p: &mut Painter) {
    for (right, guard) in [(false, (14, 21, 20, 43)), (true, (37, 21, 43, 43))] {
        if !p.visible(guard) {
            continue;
        }
        p.x_map = if right {
            XMap::Reflect(57)
        } else {
            XMap::Shift(0)
        };
        p.fill(Gray, 14..=20, 0, 21..=43);
        p.flood(14..=20, 1..=14, 22..=43);
        p.fill(Gray, 18..=20, 12, 22..=39);
        p.fill(Light, 18..=20, 12, 21);
        for i in 0..4 {
            p.fill(Light, i + 14, i + 9, 21..=43 - i);
        }
        for z in (23..=39).step_by(3) {
            p.fill(Light, 19, 13, z);
        }
        p.x_map = XMap::Shift(0);
    }
    if !p.visible((15, 37, 42, 43)) {
        return;
    }
    p.fill(Gray, 21..=36, 0, 37..=43);
    p.flood(21..=36, 1..=14, 37..=43);
    p.fill(Gray, 21..=36, 12, 37..=39);
    for i in 0..4 {
        p.fill(Light, 15 + i..=42 - i, i + 9, 43 - i);
    }
    for x in (21..=36).step_by(3) {
        p.fill(Light, x, 13, 38);
    }
}

/// Тумбы 4 на 4 по краю сетки 7 на 7 с шагом 9, до самого дна; перед входом тумбы нет.
fn foundation(p: &mut Painter) {
    let light = p.pal.states[Light as usize];
    for gx in 0..7 {
        for gz in 0..7 {
            let edge = gx == 0 || gx == 6 || gz == 0 || gz == 6;
            if !edge || (gx == 3 && gz == 0) {
                continue;
            }
            for x in gx * 9..gx * 9 + 4 {
                for z in gz * 9..gz * 9 + 4 {
                    p.tk.place_block(light, x, 0, z);
                    p.tk.fill_column_down(light, x, -1, z);
                }
            }
        }
    }
}

// Комнаты

/// Входной зал: ступенчатый свод и опоры у дверей.
fn entry(p: &mut Painter, room: &Room) {
    p.pair_x(7, Light, 0..=2, 3, 0..=7);
    p.pair_x(7, Light, 0..=1, 2, 0..=7);
    p.pair_x(7, Light, 0, 1, 0..=7);
    p.fill(Light, 0..=7, 1..=3, 7);
    p.pair_x(7, Light, 1..=2, 1..=3, 0);
    // боковые двери здесь глубиной в два блока
    if room.open[NORTH] {
        p.flood(3..=4, 1..=2, 7);
    }
    if room.open[WEST] {
        p.flood(0..=1, 1..=2, 3..=4);
    }
    if room.open[EAST] {
        p.flood(6..=7, 1..=2, 3..=4);
    }
}

/// Сердцевина: зал 16 на 16 с золотым ядром.
fn core(p: &mut Painter) {
    let both = (15, 15);
    p.cap(1..=14, 8, 0..=14);
    p.ring(Light, 15, 7, 15);
    for y in 1..=6 {
        let m = stripe(y);
        // боковые стены с двумя проходами, задняя и передняя
        for z in [0..=1, 6..=9, 14..=15] {
            p.pair_x(15, m, 0, y, z);
        }
        p.fill(m, 1, y, 0);
        p.fill(m, 6..=9, y, 0);
        p.fill(m, 14, y, 0);
        p.fill(m, 1..=14, y, 15);
    }
    p.fill(Dark, 6..=9, 3..=6, 6..=9);
    p.fill(Gold, 7..=8, 4..=5, 7..=8);
    for y in [3, 6] {
        p.quad(both, Lamp, 6, y, 6);
    }
    // опоры вокруг ядра
    p.quad(both, Light, 5, 1..=2, 6);
    p.quad(both, Light, 6, 1..=2, 5);
    p.quad(both, Light, 5, 2..=6, 5);
    // балки под потолком
    p.quad(both, Light, 5, 7, 1..=6);
    p.quad(both, Light, 1..=6, 7, 5);
    // ступеньки в углах
    p.quad(both, Light, 2, 1, 2..=3);
    p.quad(both, Light, 3, 1, 2);
}

/// Две комнаты вдоль `x`.
fn double_x(p: &mut Painter, rooms: &[Room], i: usize) {
    let west = &rooms[i];
    let east = &rooms[rooms[i].conn[EAST]];
    if raised(west) {
        p.floor(8, 0, east.open[DOWN]);
        p.floor(0, 0, west.open[DOWN]);
    }
    if west.conn[UP] == NONE {
        p.cap(1..=7, 4, 1..=6);
    }
    if east.conn[UP] == NONE {
        p.cap(8..=14, 4, 1..=6);
    }
    for (y, m) in [(3, Light), (2, Gray), (1, Light)] {
        p.ring(m, 15, y, 7);
    }
    // ниша у передней стены
    p.fill(Light, 5..=10, 1, 0..=4);
    p.fill(Gray, 6..=9, 2, 0..=3);
    p.fill(Light, 5..=10, 3, 0..=4);
    p.pair_x(15, Lamp, 6, 2, 3);
    p.doors(west, &[SOUTH, NORTH, WEST], (0, 1, 0));
    p.doors(east, &[SOUTH, NORTH, EAST], (8, 1, 0));
}

/// Четыре комнаты: две вдоль `x` и две над ними.
fn double_xy(p: &mut Painter, rooms: &[Room], i: usize) {
    let east_index = rooms[i].conn[EAST];
    let west = &rooms[i];
    let east = &rooms[east_index];
    let west_up = &rooms[rooms[i].conn[UP]];
    let east_up = &rooms[rooms[east_index].conn[UP]];
    if raised(west) {
        p.floor(8, 0, east.open[DOWN]);
        p.floor(0, 0, west.open[DOWN]);
    }
    if west_up.conn[UP] == NONE {
        p.cap(1..=7, 8, 1..=6);
    }
    if east_up.conn[UP] == NONE {
        p.cap(8..=14, 8, 1..=6);
    }
    for y in 1..=7 {
        p.ring(stripe(y), 15, y, 7);
    }
    // шахты у торцов
    p.pair_x(15, Light, 2, 1..=7, 3..=4);
    for z in [2, 5] {
        p.pair_x(15, Light, 3..=4, 1..=7, z);
    }
    // середина: опоры, перекрытие и стойки под ним
    p.pair_x(15, Light, 5, 1..=3, 3..=4);
    p.fill(Light, 5..=10, 7, 2..=5);
    for z in [2, 5] {
        p.pair_x(15, Light, 5, 5..=7, z);
        p.pair_x(15, Light, 6, 6, z);
    }
    p.pair_x(15, Light, 5..=6, 4, 3..=4);
    for z in [2, 5] {
        p.pair_x(15, Lamp, 5, 4, z);
    }
    p.doors(west, &[SOUTH, NORTH, WEST], (0, 1, 0));
    p.doors(east, &[SOUTH, NORTH, EAST], (8, 1, 0));
    p.doors(west_up, &[SOUTH, NORTH, WEST], (0, 5, 0));
    p.doors(east_up, &[SOUTH, NORTH, EAST], (8, 5, 0));
}

/// Комната в два этажа: у каждой стороны каждого этажа своя стена или арка.
fn double_y(p: &mut Painter, rooms: &[Room], i: usize) {
    let room = &rooms[i];
    let above = &rooms[rooms[i].conn[UP]];
    if raised(room) {
        p.floor(0, 0, room.open[DOWN]);
    }
    if above.conn[UP] == NONE {
        p.cap(1..=6, 8, 1..=6);
    }
    // уступ между этажами с уголками
    p.ring(Light, 7, 4, 7);
    p.quad((7, 7), Light, 2, 4, 1..=2);
    p.quad((7, 7), Light, 1, 4, 2);
    for (y, cell) in [(1, room), (5, above)] {
        for dir in [SOUTH, NORTH, WEST, EAST] {
            if cell.open[dir] {
                for along in [2, 5] {
                    p.side(dir, Light, along, y..=y + 2, 0);
                }
                p.side(dir, Light, 3..=4, y + 2, 0);
            } else {
                p.side(dir, Light, 0..=7, y..=y + 2, 0);
                p.side(dir, Gray, 0..=7, y + 1, 0);
            }
        }
    }
}

/// Два этажа по две комнаты вдоль `z`.
fn double_yz(p: &mut Painter, rooms: &[Room], i: usize) {
    let north_index = rooms[i].conn[NORTH];
    let south = &rooms[i];
    let north = &rooms[north_index];
    let south_up = &rooms[rooms[i].conn[UP]];
    let north_up = &rooms[rooms[north_index].conn[UP]];
    if raised(south) {
        p.floor(0, 8, north.open[DOWN]);
        p.floor(0, 0, south.open[DOWN]);
    }
    if south_up.conn[UP] == NONE {
        p.cap(1..=6, 8, 1..=7);
    }
    if north_up.conn[UP] == NONE {
        p.cap(1..=6, 8, 8..=14);
    }
    for y in 1..=7 {
        p.ring(stripe(y), 7, y, 15);
    }
    // центральный столб
    for y in 1..=7 {
        let m = if y == 2 || y == 6 { Lamp } else { Dark };
        p.fill(m, 3..=4, y, 7..=8);
    }
    p.doors(south, &[SOUTH, EAST, WEST], (0, 1, 0));
    p.doors(north, &[NORTH, WEST, EAST], (0, 1, 8));
    p.doors(south_up, &[SOUTH], (0, 5, 0));
    for dir in [EAST, WEST] {
        if south_up.open[dir] {
            p.doors(south_up, &[dir], (0, 5, 0));
            balcony(p, dir, 2);
        }
    }
    p.doors(north_up, &[NORTH], (0, 5, 8));
    for dir in [WEST, EAST] {
        if north_up.open[dir] {
            p.doors(north_up, &[dir], (0, 5, 8));
            balcony(p, dir, 10);
        }
    }
}

/// Площадка на двух стойках под боковой дверью верхнего этажа; `z` это ее начало.
fn balcony(p: &mut Painter, dir: usize, z: i32) {
    p.side(dir, Light, z..=z + 3, 4, 1..=2);
    for post in [z, z + 3] {
        p.side(dir, Light, post, 1..=3, 1);
    }
}

/// Две комнаты вдоль `z`.
fn double_z(p: &mut Painter, rooms: &[Room], i: usize) {
    let south = &rooms[i];
    let north = &rooms[rooms[i].conn[NORTH]];
    if raised(south) {
        p.floor(0, 8, north.open[DOWN]);
        p.floor(0, 0, south.open[DOWN]);
    }
    if south.conn[UP] == NONE {
        p.cap(1..=6, 4, 1..=7);
    }
    if north.conn[UP] == NONE {
        p.cap(1..=6, 4, 8..=14);
    }
    for (y, m) in [(3, Light), (2, Gray), (1, Light)] {
        p.ring(m, 7, y, 15);
    }
    let both = (7, 15);
    // выступы в торцах
    for y in [1, 3] {
        p.quad(both, Light, 1, y, 1..=2);
    }
    // две арки посередине
    p.quad(both, Light, 2, 1..=3, 6);
    for z in [6, 9] {
        p.fill(Light, 3..=4, 2, z);
    }
    p.pair_x(7, Light, 2, 2, 7..=8);
    p.quad(both, Lamp, 2, 2, 5);
    p.quad(both, Light, 2, 3, 5);
    p.doors(south, &[SOUTH, EAST, WEST], (0, 1, 0));
    p.doors(north, &[NORTH, WEST, EAST], (0, 1, 8));
}

/// Одиночная комната: один из трех видов отделки и иногда колонна посередине.
fn simple(p: &mut Painter, room: &Room, design: i32, random: &mut FRandom) {
    if raised(room) {
        p.floor(0, 0, room.open[DOWN]);
    }
    if room.conn[UP] == NONE {
        p.cap(1..=6, 4, 1..=6);
    }
    // бросок делается для видов 1 и 2 независимо от остальных условий
    let column = design != 0
        && random.next_bool()
        && !room.open[DOWN]
        && !room.open[UP]
        && count_openings(room) > 1;
    match design {
        0 => simple_niches(p, room),
        1 => simple_pillars(p, room),
        2 => {
            banded_walls(p);
            p.doors(room, &[SOUTH, NORTH, WEST, EAST], (0, 1, 0));
        }
        _ => {}
    }
    if column {
        for (y, m) in [(1, Light), (2, Gray), (3, Light)] {
            p.fill(m, 3..=4, y, 3..=4);
        }
    }
}

/// Четыре угловые ниши с фонарями; сплошная стена получает выступ посередине.
fn simple_niches(p: &mut Painter, room: &Room) {
    let both = (7, 7);
    for y in [1, 3] {
        p.quad(both, Light, 0..=2, y, 0..=2);
    }
    p.quad(both, Gray, 0, 2, 0..=2);
    p.quad(both, Gray, 1..=2, 2, 0);
    p.quad(both, Lamp, 1, 2, 1);
    for dir in [SOUTH, NORTH, WEST, EAST] {
        if room.open[dir] {
            p.side(dir, Light, 3..=4, 3, 0);
        } else {
            p.side(dir, Light, 3..=4, 3, 0..=1);
            p.side(dir, Gray, 3..=4, 2, 0);
            p.side(dir, Light, 3..=4, 1, 0..=1);
        }
    }
}

/// Четыре столба с фонарями, уголки и глухие стены там, где нет прохода.
fn simple_pillars(p: &mut Painter, room: &Room) {
    let both = (7, 7);
    p.quad(both, Light, 2, 1..=3, 2);
    p.quad(both, Lamp, 2, 2, 2);
    p.quad(both, Light, 0..=1, 1..=3, 0);
    p.quad(both, Light, 0, 1..=3, 1);
    p.quad(both, Gray, 1, 2, 0);
    p.quad(both, Gray, 0, 2, 1);
    for dir in [SOUTH, NORTH, WEST, EAST] {
        if !room.open[dir] {
            for (y, m) in [(3, Light), (2, Gray), (1, Light)] {
                p.side(dir, m, 1..=6, y, 0);
            }
        }
    }
}

/// Стены с темным поясом и темными панелями посередине каждой стороны.
fn banded_walls(p: &mut Painter) {
    for (y, m) in [(1, Light), (2, Dark), (3, Light)] {
        p.ring(m, 7, y, 7);
    }
    for dir in [WEST, EAST, SOUTH, NORTH] {
        p.side(dir, Dark, 3..=4, 1..=2, 0);
    }
}

/// Комната под крышей: губки свисают с потолка случайными столбиками.
fn simple_top(p: &mut Painter, room: &Room, random: &mut FRandom) {
    if raised(room) {
        p.floor(0, 0, room.open[DOWN]);
    }
    if room.conn[UP] == NONE {
        p.cap(1..=6, 4, 1..=6);
    }
    for x in 1..=6 {
        for z in 1..=6 {
            if random.next_int_bounded(3) != 0 {
                let low = 2 + i32::from(random.next_int_bounded(4) != 0);
                p.fill(Sponge, x, low..=3, z);
            }
        }
    }
    banded_walls(p);
    p.doors(room, &[SOUTH], (0, 1, 0));
}

/// Зал крыла: два варианта убранства.
fn wing_room(p: &mut Painter, design: i32) {
    let both = (22, 22);
    match design {
        0 => {
            for i in 0..4 {
                p.fill(Light, 10 - i..=12 + i, 3 - i, 20 - i..=20);
            }
            p.fill(Light, 7..=15, 0, 6..=16);
            p.pair_x(22, Light, 6, 0..=3, 6..=20);
            p.pair_x(22, Light, 7, 1, 7..=20);
            p.pair_x(22, Light, 7..=9, 1..=3, 6);
            p.pair_x(22, Light, 8..=9, 1, 7);
            p.fill(Light, 9..=13, 0, 5);
            p.fill(Dark, 10..=12, 0, 7);
            p.pair_x(22, Dark, 8, 0, 10..=12);
            for z in [18, 15, 12, 9] {
                p.pair_x(22, Lamp, 6, 3, z);
            }
            p.quad(both, Lamp, 10, 0, 10);
            p.pair_x(22, Lamp, 8, 3, 6);
            // тумбы с фонарями по углам
            for (y, m) in [(2, Light), (1, Lamp), (0, Light)] {
                p.quad(both, m, 4, y, 4);
            }
            p.pair_x(22, Light, 9, 7, 20);
            p.pair_x(22, Light, 6..=7, 0..=4, 21);
            p.elder(11, 2, 16);
        }
        1 => {
            p.fill(Light, 9..=13, 3, 18..=20);
            p.pair_x(22, Light, 9, 0..=2, 18);
            for (y, m) in [(6, Light), (5, Lamp), (4, Light)] {
                p.pair_x(22, m, 9, y, 20);
            }
            p.fill(Light, 7..=15, 3, 7..=14);
            p.quad(both, Light, 10, 0..=6, 10);
            for y in [0, 4] {
                p.quad(both, Lamp, 10, y, 10);
            }
            p.quad((22, 21), Light, 8, 0..=2, 7);
            p.pair_x(22, Dark, 8, 3, 8..=13);
            p.elder(11, 5, 13);
        }
        _ => {}
    }
}

/// Надстройка над сердцевиной.
fn penthouse(p: &mut Painter) {
    p.fill(Light, 2..=11, -1, 2..=11);
    p.pair_x(13, Gray, 0..=1, -1, 0..=11);
    p.fill(Gray, 2..=11, -1, 0..=1);
    p.fill(Gray, 2..=11, -1, 12..=13);
    p.ring(Light, 13, 0, 13);
    for i in [2, 5, 8, 11] {
        p.pair_x(13, Lamp, 0, 0, i);
        p.fill(Lamp, i, 0, 0);
    }
    p.pair_x(13, Light, 2..=4, 0, 3..=9);
    p.fill(Light, 4..=9, 0, 9..=11);
    p.pair_x(13, Light, 5, 0, 8);
    p.pair_x(13, Light, 3, 0, 10);
    p.pair_x(13, Dark, 3, 0, 3..=7);
    p.fill(Dark, 6..=7, 0, 10);
    for z in [2, 5, 8] {
        p.pair_x(13, Light, 3, 0..=2, z);
    }
    p.pair_x(13, Light, 5, 0..=2, 10);
    p.fill(Dark, 6..=7, -1, 7..=8);
    p.flood(6..=7, -1, 3..=4);
    p.elder(6, 1, 6);
}

/// `MonumentBuilding.postProcess`: здание и комнаты, пересекающие чанк.
pub fn post_process(
    piece: &mut Piece,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
) {
    let PieceData::Monument(data) = &piece.data else {
        return;
    };
    let palette = Palette::new(level);
    let orientation = piece.orientation;
    let waterline = level.sea_level.max(64) - piece.bbox.min_y;
    let mut painter = Painter {
        tk: Toolkit::new(level, chunk_bb, Frame::new(piece.bbox, orientation)),
        pal: &palette,
        x_map: XMap::Shift(0),
    };
    building(&mut painter, waterline);
    let rooms = &data.rooms;
    for child in &data.children {
        if !child.bbox.intersects(chunk_bb) {
            continue;
        }
        painter.tk.frame = Frame::new(child.bbox, orientation);
        let p = &mut painter;
        let i = child.room;
        match child.kind {
            ChildKind::Entry => entry(p, &rooms[i]),
            ChildKind::Core => core(p),
            ChildKind::DoubleX => double_x(p, rooms, i),
            ChildKind::DoubleXY => double_xy(p, rooms, i),
            ChildKind::DoubleY => double_y(p, rooms, i),
            ChildKind::DoubleYZ => double_yz(p, rooms, i),
            ChildKind::DoubleZ => double_z(p, rooms, i),
            ChildKind::Simple => simple(p, &rooms[i], child.main_design, random),
            ChildKind::SimpleTop => simple_top(p, &rooms[i], random),
            ChildKind::Wing => wing_room(p, child.main_design),
            ChildKind::Penthouse => penthouse(p),
        }
    }
}
