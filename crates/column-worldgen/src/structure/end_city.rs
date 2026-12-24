//! Город Края (`EndCityPieces`): дом, башни, мосты и корабль собираются из шаблонов.

use super::bbox::{BoundingBox, Dir};
use super::generate::{GenContext, Stub};
use super::piece::{Piece, PieceData, TemplateExtra};
use super::place::{PlaceEnv, bounds_of, place_template};
use crate::features::FRandom;
use crate::features::level::FeatureLevel;
use crate::features::spawned;
use crate::features::template::{Mirror, PlaceSettings, Processor, Rotation, rotate_dir};
use crate::nbt::Tag;
use crate::random::Random;

type Pos = (i32, i32, i32);

/// Глубже этого ветки не растут.
const MAX_DEPTH: i32 = 8;

/// Мосты от обычной башни: поворот относительно башни и смещение.
const TOWER_BRIDGES: [(Rotation, Pos); 4] = [
    (Rotation::None, (1, -1, 0)),
    (Rotation::Clockwise90, (6, -1, 1)),
    (Rotation::Counterclockwise90, (0, -1, 5)),
    (Rotation::Clockwise180, (5, -1, 6)),
];

/// То же для толстой башни.
const FAT_TOWER_BRIDGES: [(Rotation, Pos); 4] = [
    (Rotation::None, (4, -1, 0)),
    (Rotation::Clockwise90, (12, -1, 4)),
    (Rotation::Counterclockwise90, (0, -1, 8)),
    (Rotation::Clockwise180, (8, -1, 12)),
];

#[derive(Clone, Copy)]
enum Section {
    House,
    Tower,
    Bridge,
    FatTower,
}

/// Часть, от которой строится следующая.
#[derive(Clone, Copy)]
struct Link {
    position: Pos,
    rotation: Rotation,
    depth: i32,
}

struct City<'c, 'g> {
    ctx: &'c mut GenContext<'g>,
    /// Корабль в городе один.
    ship: bool,
}

pub fn find_generation_point(ctx: &mut GenContext) -> Option<Stub> {
    let rotation = Rotation::random(&mut ctx.random);
    let start = ctx.start_on_five_by_five(rotation)?;
    Some(Stub {
        position: start,
        build: Box::new(move |ctx, out| {
            let mut city = City { ctx, ship: false };
            out.pieces = city.start(start, rotation);
        }),
    })
}

impl City<'_, '_> {
    fn start(&mut self, origin: Pos, rotation: Rotation) -> Vec<Piece> {
        let mut pieces = Vec::new();
        let base = self.put(&mut pieces, origin, "base_floor", rotation, true);
        let second = self.add(&mut pieces, base, (-1, 0, -1), "second_floor_1", false);
        let third = self.add(&mut pieces, second, (-1, 4, -1), "third_floor_1", false);
        let roof = self.add(&mut pieces, third, (-1, 8, -1), "third_roof", true);
        self.grow(Section::Tower, 1, roof, (0, 0, 0), &mut pieces);
        pieces
    }

    fn put(
        &mut self,
        pieces: &mut Vec<Piece>,
        position: Pos,
        name: &str,
        rotation: Rotation,
        overwrite: bool,
    ) -> Link {
        let id = format!("minecraft:end_city/{name}");
        let template = self.ctx.generator.template(&id);
        pieces.push(Piece::template(
            "ecp",
            0,
            &template,
            &id,
            position,
            rotation,
            Mirror::None,
            (0, 0, 0),
            TemplateExtra::EndCity { overwrite },
        ));
        Link {
            position,
            rotation,
            depth: 0,
        }
    }

    /// `addPiece`: смещение задано в осях родителя.
    fn add(
        &mut self,
        pieces: &mut Vec<Piece>,
        parent: Link,
        offset: Pos,
        name: &str,
        overwrite: bool,
    ) -> Link {
        self.add_turned(pieces, parent, offset, name, parent.rotation, overwrite)
    }

    fn add_turned(
        &mut self,
        pieces: &mut Vec<Piece>,
        parent: Link,
        offset: Pos,
        name: &str,
        rotation: Rotation,
        overwrite: bool,
    ) -> Link {
        let (dx, dy, dz) = parent.rotation.transform(offset);
        let (x, y, z) = parent.position;
        self.put(pieces, (x + dx, y + dy, z + dz), name, rotation, overwrite)
    }

    /// `recursiveChildren`: ветка остается, только если не задевает чужие части.
    fn grow(
        &mut self,
        section: Section,
        depth: i32,
        parent: Link,
        offset: Pos,
        pieces: &mut Vec<Piece>,
    ) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        let mut children = Vec::new();
        let built = match section {
            Section::House => self.house(depth, parent, offset, &mut children),
            Section::Tower => self.tower(depth, parent, &mut children),
            Section::Bridge => self.bridge(depth, parent, &mut children),
            Section::FatTower => self.fat_tower(depth, parent, &mut children),
        };
        if !built {
            return false;
        }
        let tag = self.ctx.random.next_int();
        for child in &mut children {
            child.gen_depth = tag;
            let touched = pieces.iter().find(|p| p.bbox.intersects(&child.bbox));
            if touched.is_some_and(|p| p.gen_depth != parent.depth) {
                return false;
            }
        }
        pieces.append(&mut children);
        true
    }

    fn house(&mut self, depth: i32, parent: Link, offset: Pos, out: &mut Vec<Piece>) -> bool {
        let floor = self.add(out, parent, offset, "base_floor", true);
        match self.ctx.random.next_int_bounded(3) {
            0 => {
                self.add(out, floor, (-1, 4, -1), "base_roof", true);
            }
            1 => {
                let second = self.add(out, floor, (-1, 0, -1), "second_floor_2", false);
                let roof = self.add(out, second, (-1, 8, -1), "second_roof", false);
                self.grow(Section::Tower, depth + 1, roof, (0, 0, 0), out);
            }
            _ => {
                let second = self.add(out, floor, (-1, 0, -1), "second_floor_2", false);
                let third = self.add(out, second, (-1, 4, -1), "third_floor_2", false);
                let roof = self.add(out, third, (-1, 8, -1), "third_roof", true);
                self.grow(Section::Tower, depth + 1, roof, (0, 0, 0), out);
            }
        }
        true
    }

    fn tower(&mut self, depth: i32, parent: Link, out: &mut Vec<Piece>) -> bool {
        let x = 3 + self.ctx.random.next_int_bounded(2);
        let z = 3 + self.ctx.random.next_int_bounded(2);
        let base = self.add(out, parent, (x, -3, z), "tower_base", true);
        let mut last = self.add(out, base, (0, 7, 0), "tower_piece", true);
        let mut branch = (self.ctx.random.next_int_bounded(3) == 0).then_some(last);
        let height = 1 + self.ctx.random.next_int_bounded(3);
        for i in 0..height {
            last = self.add(out, last, (0, 4, 0), "tower_piece", true);
            if i < height - 1 && self.ctx.random.next_bool() {
                branch = Some(last);
            }
        }

        if let Some(from) = branch {
            for (turn, offset) in TOWER_BRIDGES {
                self.side_bridge(depth, from, turn, offset, out);
            }
        } else if depth != 7 {
            return self.grow(Section::FatTower, depth + 1, last, (0, 0, 0), out);
        }
        self.add(out, last, (-1, 4, -1), "tower_top", true);
        true
    }

    /// С половинным шансом начинает мост вбок от башни.
    fn side_bridge(
        &mut self,
        depth: i32,
        from: Link,
        turn: Rotation,
        offset: Pos,
        out: &mut Vec<Piece>,
    ) {
        if !self.ctx.random.next_bool() {
            return;
        }
        let rotation = from.rotation.turned(turn);
        let start = self.add_turned(out, from, offset, "bridge_end", rotation, true);
        self.grow(Section::Bridge, depth + 1, start, (0, 0, 0), out);
    }

    fn bridge(&mut self, depth: i32, parent: Link, out: &mut Vec<Piece>) -> bool {
        let length = self.ctx.random.next_int_bounded(4) + 1;
        let mut last = self.add(out, parent, (0, 0, -4), "bridge_piece", true);
        if let Some(first) = out.last_mut() {
            first.gen_depth = -1;
        }
        let mut rise = 0;
        for _ in 0..length {
            if self.ctx.random.next_bool() {
                last = self.add(out, last, (0, rise, -4), "bridge_piece", true);
                rise = 0;
            } else {
                last = if self.ctx.random.next_bool() {
                    self.add(out, last, (0, rise, -4), "bridge_steep_stairs", true)
                } else {
                    self.add(out, last, (0, rise, -8), "bridge_gentle_stairs", true)
                };
                rise = 4;
            }
        }

        if !self.ship && self.ctx.random.next_int_bounded(10 - depth) == 0 {
            let x = -8 + self.ctx.random.next_int_bounded(8);
            let z = -70 + self.ctx.random.next_int_bounded(10);
            self.add(out, last, (x, rise, z), "ship", true);
            self.ship = true;
        } else if !self.grow(Section::House, depth + 1, last, (-3, rise + 1, -11), out) {
            return false;
        }

        let back = last.rotation.turned(Rotation::Clockwise180);
        self.add_turned(out, last, (4, rise, 0), "bridge_end", back, true);
        if let Some(end) = out.last_mut() {
            end.gen_depth = -1;
        }
        true
    }

    fn fat_tower(&mut self, depth: i32, parent: Link, out: &mut Vec<Piece>) -> bool {
        let base = self.add(out, parent, (-3, 4, -3), "fat_tower_base", true);
        let mut last = self.add(out, base, (0, 4, 0), "fat_tower_middle", true);
        for _ in 0..2 {
            if self.ctx.random.next_int_bounded(3) == 0 {
                break;
            }
            last = self.add(out, last, (0, 8, 0), "fat_tower_middle", true);
            for (turn, offset) in FAT_TOWER_BRIDGES {
                self.side_bridge(depth, last, turn, offset, out);
            }
        }
        self.add(out, last, (-2, 8, -2), "fat_tower_top", true);
        true
    }
}

/// Нужна ли части запись воздуха из шаблона.
fn overwrites(data: &PieceData) -> bool {
    matches!(
        data,
        PieceData::Template {
            extra: TemplateExtra::EndCity { overwrite: true },
            ..
        }
    )
}

/// Метки `Sentry*` и `Elytra` у `EndCityPiece.handleDataMarker`: шалкер и рамка с элитрами.
fn sentry_or_elytra(level: &mut FeatureLevel, marker: &str, at: (i32, i32, i32), turn: Rotation) {
    if marker.starts_with("Sentry") {
        let pos = [
            f64::from(at.0) + 0.5,
            f64::from(at.1),
            f64::from(at.2) + 0.5,
        ];
        let extra = vec![("PersistenceRequired", Tag::Byte(1))];
        level.add_entity(spawned::record("minecraft:shulker", pos, 0.0, extra));
    } else if marker.starts_with("Elytra") {
        // рамка смотрит туда, куда повернут юг, и стоит у противоположной грани клетки
        let (step, facing, yaw) = match rotate_dir(Dir::South, turn) {
            Dir::North => ((0, -1), 2, 180.0),
            Dir::West => ((-1, 0), 4, 90.0),
            Dir::East => ((1, 0), 5, 270.0),
            _ => ((0, 1), 3, 0.0),
        };
        let center = |v: i32, step: i32| f64::from(v) + 0.5 - f64::from(step) * 0.46875;
        let pos = [center(at.0, step.0), center(at.1, 0), center(at.2, step.1)];
        let elytra = Tag::Compound(vec![
            ("id".into(), Tag::String("minecraft:elytra".into())),
            ("count".into(), Tag::Int(1)),
        ]);
        let extra = vec![
            ("block_pos", Tag::IntArray(vec![at.0, at.1, at.2])),
            ("Facing", Tag::Byte(facing)),
            ("Item", elytra),
        ];
        level.add_entity(spawned::record("minecraft:item_frame", pos, yaw, extra));
    }
}

/// `TemplateStructurePiece.postProcess` с метками `handleDataMarker`: сундукам достается таблица
/// добычи.
pub fn post_process(
    piece: &mut Piece,
    env: &PlaceEnv,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
    reference: Pos,
) {
    let PieceData::Template { rotation, .. } = piece.data else {
        return;
    };
    let ignored: &[&str] = if overwrites(&piece.data) {
        &["minecraft:structure_block"]
    } else {
        &["minecraft:structure_block", "minecraft:air"]
    };
    let ignore = Processor::block_ignore(env.blocks, ignored).expect("в данных нет воздуха");
    let processors = [ignore];
    let mut settings = PlaceSettings::new(rotation);
    settings.ignore_entities = true;
    settings.processors = &processors;
    settings.bounding_box = Some(bounds_of(chunk_bb));
    place_template(
        piece,
        env,
        level,
        random,
        chunk_bb,
        reference,
        &settings,
        |level, random, marker, (x, y, z)| {
            if !marker.starts_with("Chest") {
                if chunk_bb.is_inside(x, y, z) {
                    sentry_or_elytra(level, marker, (x, y, z), rotation);
                }
                return;
            }
            if !chunk_bb.is_inside(x, y - 1, z) {
                return;
            }
            let below = level.get(x, y - 1, z);
            if level.data.reg.name(below) == "minecraft:chest" {
                let table = "minecraft:chests/end_city_treasure";
                level.set_loot_table((x, y - 1, z), table, random.next_long());
            }
        },
    );
}
