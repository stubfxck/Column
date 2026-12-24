//! Размещение частей структур в чанке: `StructureStart.placeInChunk` и `StructurePiece.postProcess`.
//!
//! Часть может менять свое состояние при размещении (положение шаблона, ограничивающий объем,
//! признак "высота подогнана"), и следующие чанки той же структуры видят уже измененное. Поэтому
//! размещение идет над "живой" копией частей, а старт, по которому считаются ссылки и борода,
//! остается таким, каким был создан.

use super::bbox::BoundingBox;
use super::generate::Generator;
use super::jigsaw::{Element, Projection};
use super::piece::{Piece, PieceData, TemplateExtra};
use crate::features::FRandom;
use crate::features::finalize;
use crate::features::level::{BlockData, FeatureLevel, Heightmap};
use crate::features::spawned;
use crate::features::template::{
    Mirror, PlaceSettings, Processor, Rotation, Template, set_block, transform_pos,
};
use crate::random::Random;

type Pos = (i32, i32, i32);

/// Что нужно размещению от мира: шаблоны и таблицы блоков.
pub struct PlaceEnv<'a, 'g> {
    pub generator: &'a Generator<'g>,
    pub blocks: &'a BlockData,
    pub decorator: &'a crate::features::Decorator,
}

/// `StructureStart.placeInChunk`: части, пересекающие записываемую область чанка, по порядку.
pub fn place_in_chunk(
    pieces: &mut [Piece],
    env: &PlaceEnv,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk: (i32, i32),
) {
    if pieces.is_empty() {
        return;
    }
    // `getWritableArea`: чанк по горизонтали, по вертикали от `minY + 1` до верха мира.
    let min_y = level.min_y();
    let chunk_bb = BoundingBox::new(
        chunk.0 * 16,
        min_y + 1,
        chunk.1 * 16,
        chunk.0 * 16 + 15,
        level.max_y(),
        chunk.1 * 16 + 15,
    );
    let first = pieces[0].bbox;
    let center = first.center();
    let reference = (center.0, first.min_y, center.2);
    for piece in pieces.iter_mut() {
        if piece.bbox.intersects(&chunk_bb) {
            post_process(piece, env, level, random, &chunk_bb, reference);
        }
    }
    // `Structure.afterPlace`.
    if pieces[0].kind == "wmp" {
        super::mansion_place::after_place(pieces, level, &chunk_bb);
    }
    if pieces[0].kind == "tedp" {
        super::scattered::desert_pyramid_after_place(pieces, level, &chunk_bb);
    }
}

fn post_process(
    piece: &mut Piece,
    env: &PlaceEnv,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
    reference: Pos,
) {
    match piece.kind {
        "btp" => buried_treasure(piece, level, random, chunk_bb),
        "shipwreck" => shipwreck(piece, env, level, random, chunk_bb, reference),
        "orp" => ocean_ruin(piece, env, level, random, chunk_bb, reference),
        "iglu" => igloo(piece, env, level, random, chunk_bb, reference),
        "tedp" => super::scattered::desert_pyramid(piece, level, random, chunk_bb),
        "tejp" => super::scattered::jungle_temple(piece, level, random, chunk_bb),
        "tesh" => super::scattered::swamp_hut(piece, level, random, chunk_bb),
        "nefos" => nether_fossil(piece, env, level, random, chunk_bb, reference),
        "rupo" => ruined_portal(piece, env, level, random, chunk_bb, reference),
        "msroom" | "mscorridor" | "mscrossing" | "msstairs" => {
            super::mineshaft_place::post_process(piece, env, level, random, chunk_bb)
        }
        "shstart" | "shs" | "shph" | "shlt" | "shrt" | "shrc" | "shssd" | "shsd" | "sh5c"
        | "shcc" | "shli" | "shpr" | "shfc" => {
            super::stronghold_place::post_process(piece, level, random, chunk_bb)
        }
        "omb" => super::monument_place::post_process(piece, level, random, chunk_bb),
        "wmp" => super::mansion_place::post_process(piece, env, level, random, chunk_bb, reference),
        "nebcr" | "nebef" | "nebs" | "neccs" | "nectb" | "nece" | "nescsc" | "nesclt" | "nesc"
        | "nescrt" | "necsr" | "nemt" | "nerc" | "nesr" => {
            super::fortress_place::post_process(piece, level, random, chunk_bb)
        }
        "ecp" => super::end_city::post_process(piece, env, level, random, chunk_bb, reference),
        "jigsaw" => jigsaw(piece, env, level, random, chunk_bb, reference),
        // Остальные части еще не портированы: пока они ничего не строят.
        _ => {}
    }
}

fn is_block(level: &FeatureLevel, state: u16, name: &str) -> bool {
    level.data.reg.name(state) == name
}

fn is_liquid_block(level: &FeatureLevel, state: u16) -> bool {
    is_block(level, state, "minecraft:water") || is_block(level, state, "minecraft:lava")
}

/// `Direction.values()`: вниз, вверх, север, юг, запад, восток.
const DIRECTIONS: [Pos; 6] = [
    (0, -1, 0),
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
    (-1, 0, 0),
    (1, 0, 0),
];

/// `StructurePiece.reorient`: сундук поворачивается лицом от стены.
fn reorient_chest(level: &FeatureLevel, pos: Pos, chest: u16) -> u16 {
    use crate::features::level::flag;
    const HORIZONTAL: [(&str, Pos); 4] = [
        ("north", (0, 0, -1)),
        ("east", (1, 0, 0)),
        ("south", (0, 0, 1)),
        ("west", (-1, 0, 0)),
    ];
    let data = level.data;
    let at = |d: Pos| level.get(pos.0 + d.0, pos.1 + d.1, pos.2 + d.2);
    let solid = |d: Pos| data.has(at(d), flag::SOLID_RENDER);
    let mut solid_neighbor: Option<usize> = None;
    for (i, (_, d)) in HORIZONTAL.iter().enumerate() {
        if is_block(level, at(*d), "minecraft:chest") {
            return chest;
        }
        if solid(*d) {
            if solid_neighbor.is_some() {
                solid_neighbor = None;
                break;
            }
            solid_neighbor = Some(i);
        }
    }
    let set = |facing: usize| {
        data.reg
            .with_property(chest, "facing", HORIZONTAL[facing].0)
            .unwrap_or(chest)
    };
    if let Some(i) = solid_neighbor {
        return set((i + 2) % 4);
    }
    // Лицо по умолчанию смотрит на север.
    let mut dir = data
        .reg
        .property(chest, "facing")
        .and_then(|f| HORIZONTAL.iter().position(|(n, _)| *n == f))
        .unwrap_or(0);
    if solid(HORIZONTAL[dir].1) {
        dir = (dir + 2) % 4;
    }
    if solid(HORIZONTAL[dir].1) {
        dir = (dir + 1) % 4;
    }
    if solid(HORIZONTAL[dir].1) {
        dir = (dir + 2) % 4;
    }
    set(dir)
}

/// `StructurePiece.createChest(level, chunkBB, random, pos, lootTable, null)`.
pub fn create_chest(
    level: &mut FeatureLevel,
    chunk_bb: &BoundingBox,
    random: &mut FRandom,
    pos: Pos,
    loot_table: &str,
) -> bool {
    if !chunk_bb.is_inside(pos.0, pos.1, pos.2) {
        return false;
    }
    let existing = level.get(pos.0, pos.1, pos.2);
    if is_block(level, existing, "minecraft:chest") {
        return false;
    }
    let chest = level
        .data
        .reg
        .default_state("minecraft:chest")
        .expect("в данных нет сундука");
    let state = reorient_chest(level, pos, chest);
    set_block(level, pos, state, 2);
    level.set_loot_table(pos, loot_table, random.next_long());
    true
}

/// `BuriedTreasurePieces.BuriedTreasurePiece.postProcess`.
fn buried_treasure(
    piece: &mut Piece,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
) {
    let (min_x, min_z) = (piece.bbox.min_x, piece.bbox.min_z);
    let y = level.height(Heightmap::OceanFloorWg, min_x, min_z);
    let mut pos = (min_x, y, min_z);
    let sand = level
        .data
        .reg
        .default_state("minecraft:sand")
        .expect("в данных нет песка");
    while pos.1 > level.min_y() {
        let current = level.get(pos.0, pos.1, pos.2);
        let below = level.get(pos.0, pos.1 - 1, pos.2);
        if ["sandstone", "stone", "andesite", "granite", "diorite"]
            .iter()
            .any(|n| is_block(level, below, &format!("minecraft:{n}")))
        {
            let air = |level: &FeatureLevel, s: u16| level.data.is_air_state(s);
            let soft = if !air(level, current) && !is_liquid_block(level, current) {
                current
            } else {
                sand
            };
            for d in DIRECTIONS {
                let rel = (pos.0 + d.0, pos.1 + d.1, pos.2 + d.2);
                let rel_state = level.get(rel.0, rel.1, rel.2);
                if air(level, rel_state) || is_liquid_block(level, rel_state) {
                    let below_rel = level.get(rel.0, rel.1 - 1, rel.2);
                    if (air(level, below_rel) || is_liquid_block(level, below_rel))
                        && d != (0, 1, 0)
                    {
                        set_block(level, rel, below, 3);
                    } else {
                        set_block(level, rel, soft, 3);
                    }
                }
            }
            piece.bbox = BoundingBox::new(pos.0, pos.1, pos.2, pos.0, pos.1, pos.2);
            create_chest(
                level,
                chunk_bb,
                random,
                pos,
                "minecraft:chests/buried_treasure",
            );
            return;
        }
        pos.1 -= 1;
    }
}

/// Шаблонная часть: данные размещения, общие для `TemplateStructurePiece`.
struct TemplateParts<'a> {
    id: &'a str,
    position: Pos,
    rotation: Rotation,
}

fn template_parts(piece: &Piece) -> TemplateParts<'_> {
    match &piece.data {
        PieceData::Template {
            id,
            position,
            rotation,
            ..
        } => TemplateParts {
            id,
            position: *position,
            rotation: *rotation,
        },
        _ => panic!("часть {} не на шаблоне", piece.kind),
    }
}

/// `TemplateStructurePiece.postProcess`: размещение шаблона и разбор меток данных.
#[allow(clippy::too_many_arguments)]
pub(super) fn place_template(
    piece: &mut Piece,
    env: &PlaceEnv,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
    reference: Pos,
    settings: &PlaceSettings,
    mut data_marker: impl FnMut(&mut FeatureLevel, &mut FRandom, &str, Pos),
) {
    let (template, position) = {
        let p = template_parts(piece);
        (env.generator.template(p.id), p.position)
    };
    piece.bbox = bounding_box_of(&template, position, settings);
    if !template.place_with(level, position, reference, settings, random, 2) {
        return;
    }
    let data = env.blocks;
    for marker in template.filter_blocks(data, position, settings, "minecraft:structure_block") {
        let Some(nbt) = &marker.nbt else { continue };
        if nbt.get("mode").and_then(crate::nbt::Tag::as_str) == Some("DATA") {
            let metadata = nbt
                .get("metadata")
                .and_then(crate::nbt::Tag::as_str)
                .unwrap_or("");
            data_marker(level, random, metadata, marker.pos);
        }
    }
    for jigsaw in template.filter_blocks(data, position, settings, "minecraft:jigsaw") {
        let Some(nbt) = &jigsaw.nbt else { continue };
        let text = nbt
            .get("final_state")
            .and_then(crate::nbt::Tag::as_str)
            .unwrap_or("minecraft:air");
        let state = data
            .reg
            .parse_state(text)
            .unwrap_or_else(|_| data.reg.default_state("minecraft:air").unwrap());
        set_block(level, jigsaw.pos, state, 3);
    }
    let _ = chunk_bb;
}

fn bounding_box_of(template: &Template, position: Pos, settings: &PlaceSettings) -> BoundingBox {
    let b =
        template.bounding_box_with(position, settings.rotation, settings.pivot, settings.mirror);
    BoundingBox::new(b.min.0, b.min.1, b.min.2, b.max.0, b.max.1, b.max.2)
}

/// Границы чанка как ограничивающий объем настроек.
pub(super) fn bounds_of(bb: &BoundingBox) -> crate::features::tree::Bounds {
    crate::features::tree::Bounds {
        min: (bb.min_x, bb.min_y, bb.min_z),
        max: (bb.max_x, bb.max_y, bb.max_z),
    }
}

/// Метки данных кораблекрушений, у которых под меткой лежит сундук с добычей.
fn shipwreck_loot(marker: &str) -> Option<&'static str> {
    match marker {
        "map_chest" => Some("minecraft:chests/shipwreck_map"),
        "treasure_chest" => Some("minecraft:chests/shipwreck_treasure"),
        "supply_chest" => Some("minecraft:chests/shipwreck_supply"),
        _ => None,
    }
}

/// `ShipwreckPieces.ShipwreckPiece.postProcess`.
fn shipwreck(
    piece: &mut Piece,
    env: &PlaceEnv,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
    reference: Pos,
) {
    let (template, position) = {
        let p = template_parts(piece);
        (env.generator.template(p.id), p.position)
    };
    let (beached, height_adjusted) = match &piece.data {
        PieceData::Template {
            extra:
                TemplateExtra::Shipwreck {
                    beached,
                    height_adjusted,
                },
            ..
        } => (*beached, *height_adjusted),
        _ => unreachable!(),
    };
    let size = template.size();
    let too_big = size.0 > 32 || size.1 > 32;
    if !height_adjusted && !too_big {
        let mut min_y = level.max_y() + 1;
        let mut mean = 0;
        let map = if beached {
            Heightmap::WorldSurfaceWg
        } else {
            Heightmap::OceanFloorWg
        };
        let base = size.0 * size.2;
        if base == 0 {
            mean = level.height(map, position.0, position.2);
        } else {
            // `BlockPos.betweenClosed(position, corner)`: x снаружи, затем y, затем z.
            for x in position.0..=position.0 + size.0 - 1 {
                for z in position.2..=position.2 + size.2 - 1 {
                    let h = level.height(map, x, z);
                    mean += h;
                    min_y = min_y.min(h);
                }
            }
            mean /= base;
        }
        let new_height = if beached {
            min_y - size.1 / 2 - random.next_int_bounded(3)
        } else {
            mean
        };
        if let PieceData::Template {
            position, extra, ..
        } = &mut piece.data
        {
            position.1 = new_height;
            if let TemplateExtra::Shipwreck {
                height_adjusted, ..
            } = extra
            {
                *height_adjusted = true;
            }
        }
    }
    let ignore =
        Processor::block_ignore(env.blocks, &["minecraft:air", "minecraft:structure_block"])
            .expect("в данных нет воздуха");
    let rotation = template_parts(piece).rotation;
    let processors = [ignore];
    let mut settings = PlaceSettings::new(rotation);
    settings.pivot = (4, 0, 15);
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
        |level, random, marker, pos| {
            if let Some(table) = shipwreck_loot(marker) {
                // `RandomizableContainer.setBlockEntityLootTable(level, random, pos.below(), table)`.
                let below = (pos.0, pos.1 - 1, pos.2);
                if level.has_randomizable_container(below) {
                    level.set_loot_table(below, table, random.next_long());
                }
            }
        },
    );
}

/// `OceanRuinPieces.OceanRuinPiece.getHeight`: опускает постройку, если под ней обрыв.
fn ocean_ruin_height(level: &FeatureLevel, pos: Pos, corner: Pos) -> i32 {
    use crate::features::level::flag;
    let mut new_y = pos.1;
    let mut min_y = 512;
    let top_y = new_y - 1;
    let mut area = 0;
    let (x0, x1) = (pos.0.min(corner.0), pos.0.max(corner.0));
    let (z0, z1) = (pos.2.min(corner.2), pos.2.max(corner.2));
    let ice = level.data.tag("minecraft:ice").expect("тег льда");
    for z in z0..=z1 {
        for x in x0..=x1 {
            let mut floor_y = pos.1 - 1;
            let mut state = level.get(x, floor_y, z);
            while (level.data.is_air_state(state)
                || level.data.has(state, flag::WATER)
                || ice[state as usize])
                && floor_y > level.min_y() + 1
            {
                floor_y -= 1;
                state = level.get(x, floor_y, z);
            }
            min_y = min_y.min(floor_y);
            if floor_y < top_y - 2 {
                area += 1;
            }
        }
    }
    let width = (pos.0 - corner.0).abs();
    if top_y - min_y > 2 && area > width - 2 {
        new_y = min_y + 1;
    }
    new_y
}

/// `OceanRuinPieces.OceanRuinPiece.postProcess`.
fn ocean_ruin(
    piece: &mut Piece,
    env: &PlaceEnv,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
    reference: Pos,
) {
    let (template, mut position, rotation) = {
        let p = template_parts(piece);
        (env.generator.template(p.id), p.position, p.rotation)
    };
    let (integrity, cold, large) = match &piece.data {
        PieceData::Template {
            extra:
                TemplateExtra::OceanRuin {
                    integrity,
                    cold,
                    large,
                },
            ..
        } => (*integrity, *cold, *large),
        _ => unreachable!(),
    };
    position.1 = level.height(Heightmap::OceanFloorWg, position.0, position.2);
    let size = template.size();
    let t = transform_pos(
        (size.0 - 1, 0, size.2 - 1),
        Mirror::None,
        rotation,
        (0, 0, 0),
    );
    let corner = (t.0 + position.0, t.1 + position.1, t.2 + position.2);
    position.1 = ocean_ruin_height(level, position, corner);
    if let PieceData::Template { position: p, .. } = &mut piece.data {
        *p = position;
    }
    let (candidate, replacement, table) = if cold {
        (
            "minecraft:gravel",
            "minecraft:suspicious_gravel",
            "minecraft:archaeology/ocean_ruin_cold",
        )
    } else {
        (
            "minecraft:sand",
            "minecraft:suspicious_sand",
            "minecraft:archaeology/ocean_ruin_warm",
        )
    };
    let processors = [
        Processor::block_rot(integrity),
        Processor::block_ignore(env.blocks, &["minecraft:structure_block", "minecraft:air"])
            .expect("в данных нет воздуха"),
        Processor::archaeology(env.blocks, candidate, replacement, table)
            .expect("нет блоков археологии"),
    ];
    let mut settings = PlaceSettings::new(rotation);
    settings.processors = &processors;
    settings.bounding_box = Some(bounds_of(chunk_bb));
    let sea_level = level.sea_level;
    place_template(
        piece,
        env,
        level,
        random,
        chunk_bb,
        reference,
        &settings,
        |level, random, marker, pos| match marker {
            "chest" => {
                let here = level.get(pos.0, pos.1, pos.2);
                let water = level.data.has(here, crate::features::level::flag::WATER);
                let chest = level
                    .data
                    .reg
                    .default_state("minecraft:chest")
                    .and_then(|c| {
                        level.data.reg.with_property(
                            c,
                            "waterlogged",
                            if water { "true" } else { "false" },
                        )
                    })
                    .expect("в данных нет сундука");
                set_block(level, pos, chest, 2);
                let table = if large {
                    "minecraft:chests/underwater_ruin_big"
                } else {
                    "minecraft:chests/underwater_ruin_small"
                };
                level.set_loot_table(pos, table, random.next_long());
            }
            "drowned" => {
                finalize::add(level, spawned::resident("minecraft:drowned", pos));
                let name = if pos.1 > sea_level {
                    "minecraft:air"
                } else {
                    "minecraft:water"
                };
                let state = level.data.reg.default_state(name).expect("нет блока");
                set_block(level, pos, state, 2);
            }
            _ => {}
        },
    );
}

/// `IglooPieces.IglooPiece.postProcess`.
/// `NetherFossilPieces.NetherFossilPiece.postProcess`: окаменелость целиком, затем сушеный гаст.
fn nether_fossil(
    piece: &mut Piece,
    env: &PlaceEnv,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
    reference: Pos,
) {
    use crate::random::{PositionalRandom, Random};
    let (position, rotation, id) = {
        let p = template_parts(piece);
        (p.position, p.rotation, p.id.to_string())
    };
    let ignore =
        Processor::block_ignore(env.blocks, &["minecraft:air", "minecraft:structure_block"])
            .expect("в данных нет блока-структуры");
    let processors = [ignore];
    let mut settings = PlaceSettings::new(rotation);
    settings.processors = &processors;
    let template = env.generator.template(&id);
    let fossil = bounding_box_of(&template, position, &settings);
    // `chunkBB.encapsulate(fossilBB)`: окаменелость пишется целиком.
    let mut whole = *chunk_bb;
    whole.encapsulate(&fossil);
    settings.bounding_box = Some(bounds_of(&whole));
    place_template(
        piece,
        env,
        level,
        random,
        &whole,
        reference,
        &settings,
        |_, _, _, _| {},
    );
    let mut seeded = crate::random::LegacyRandom::new(level.seed);
    let center = fossil.center();
    let mut positional = seeded.fork_positional().at(center.0, center.1, center.2);
    if positional.next_float() < 0.5 {
        let x = fossil.min_x + positional.next_int_bounded(fossil.x_span());
        let y = fossil.min_y;
        let z = fossil.min_z + positional.next_int_bounded(fossil.z_span());
        if level.is_air(x, y, z) && whole.is_inside(x, y, z) {
            let ghast = env
                .blocks
                .reg
                .default_state("minecraft:dried_ghast")
                .expect("в данных нет сушеного гаста");
            let turn = Rotation::random(&mut positional);
            let state = crate::features::template::rotate_state(env.blocks, ghast, turn);
            set_block(level, (x, y, z), state, 2);
        }
    }
}

fn igloo(
    piece: &mut Piece,
    env: &PlaceEnv,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
    reference: Pos,
) {
    let (position, rotation, pivot, id) = match &piece.data {
        PieceData::Template {
            id,
            position,
            rotation,
            pivot,
            ..
        } => (*position, *rotation, *pivot, id.clone()),
        _ => unreachable!(),
    };
    let offset = match id.as_str() {
        "minecraft:igloo/middle" => (2, -3, 4),
        "minecraft:igloo/bottom" => (0, -3, -2),
        _ => (0, 0, 0),
    };
    let relative = |p: Pos| transform_pos(p, Mirror::None, rotation, pivot);
    let entrance = relative((3 - offset.0, 0, -offset.2));
    let entrance = (
        position.0 + entrance.0,
        position.1 + entrance.1,
        position.2 + entrance.2,
    );
    let height = level.height(Heightmap::WorldSurfaceWg, entrance.0, entrance.2);
    let shifted = (position.0, position.1 + height - 90 - 1, position.2);
    let ignore = Processor::block_ignore(env.blocks, &["minecraft:structure_block"])
        .expect("в данных нет блока-структуры");
    let processors = [ignore];
    let mut settings = PlaceSettings::new(rotation);
    settings.pivot = pivot;
    settings.processors = &processors;
    settings.bounding_box = Some(bounds_of(chunk_bb));
    // `LiquidSettings.IGNORE_WATERLOGGING`.
    settings.apply_waterlogging = false;
    // Положение шаблона временно сдвигается на высоту поверхности.
    if let PieceData::Template { position: p, .. } = &mut piece.data {
        *p = shifted;
    }
    place_template(
        piece,
        env,
        level,
        random,
        chunk_bb,
        reference,
        &settings,
        |level, random, marker, pos| {
            if marker == "chest" {
                let air = level.data.air;
                set_block(level, pos, air, 3);
                let below = (pos.0, pos.1 - 1, pos.2);
                let chest = level.get(below.0, below.1, below.2);
                if level.data.reg.block_of(chest).kind == "minecraft:chest" {
                    level.set_loot_table(below, "minecraft:chests/igloo_chest", random.next_long());
                }
            }
        },
    );
    if id == "minecraft:igloo/top" {
        let t = relative((3, 0, 5));
        let trap = (shifted.0 + t.0, shifted.1 + t.1, shifted.2 + t.2);
        let below = level.get(trap.0, trap.1 - 1, trap.2);
        if !level.data.is_air_state(below) && level.data.reg.name(below) != "minecraft:ladder" {
            let snow = level
                .data
                .reg
                .default_state("minecraft:snow_block")
                .expect("в данных нет снежного блока");
            set_block(level, trap, snow, 3);
        }
    }
    if let PieceData::Template { position: p, .. } = &mut piece.data {
        *p = position;
    }
}

/// `PoolElementStructurePiece.postProcess` -> `StructurePoolElement.place`.
fn jigsaw(
    piece: &mut Piece,
    env: &PlaceEnv,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
    reference: Pos,
) {
    let PieceData::Jigsaw(jp) = &piece.data else {
        unreachable!()
    };
    let liquid_apply = jp.liquid_settings != "ignore_waterlogging";
    place_element(
        &jp.element.clone(),
        jp.position,
        jp.rotation,
        env,
        level,
        random,
        chunk_bb,
        reference,
        liquid_apply,
        false,
    );
}

/// `StructurePoolElement.place`.
#[allow(clippy::too_many_arguments)]
fn place_element(
    element: &std::sync::Arc<Element>,
    position: Pos,
    rotation: Rotation,
    env: &PlaceEnv,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
    reference: Pos,
    liquid_apply: bool,
    keep_jigsaws: bool,
) -> bool {
    match element.as_ref() {
        Element::Empty => true,
        Element::List { elements, .. } => {
            for e in elements {
                if !place_element(
                    e,
                    position,
                    rotation,
                    env,
                    level,
                    random,
                    chunk_bb,
                    reference,
                    liquid_apply,
                    keep_jigsaws,
                ) {
                    return false;
                }
            }
            true
        }
        Element::Feature { feature, .. } => {
            let placed = env.generator.placed_feature(feature);
            env.decorator.place_placed(&placed, level, random, position)
        }
        Element::Single {
            location,
            projection,
            legacy,
            processors,
            liquid,
        } => {
            let template = env.generator.template(location);
            let key = (std::sync::Arc::as_ptr(element) as usize, keep_jigsaws);
            let list = env.generator.element_processors(key, || {
                let mut list = vec![
                    Processor::block_ignore(env.blocks, &["minecraft:structure_block"])
                        .expect("в данных нет блока-структуры"),
                ];
                if !keep_jigsaws {
                    list.push(Processor::jigsaw_replacement());
                }
                list.extend(
                    crate::features::template::load_processors(
                        env.generator.data(),
                        env.blocks,
                        processors,
                    )
                    .unwrap_or_else(|e| panic!("процессоры {location}: {e}")),
                );
                if *projection == Projection::TerrainMatching {
                    list.push(Processor::gravity(Heightmap::WorldSurfaceWg, -1));
                }
                if *legacy {
                    // `popProcessor(STRUCTURE_BLOCK)` и `addProcessor(STRUCTURE_AND_AIR)`.
                    list.remove(0);
                    list.push(
                        Processor::block_ignore(
                            env.blocks,
                            &["minecraft:structure_block", "minecraft:air"],
                        )
                        .expect("в данных нет воздуха"),
                    );
                }
                list
            });
            let mut settings = PlaceSettings::new(rotation);
            settings.processors = &list;
            settings.bounding_box = Some(bounds_of(chunk_bb));
            settings.known_shape = true;
            settings.shared_random = false;
            settings.finalize_entities = true;
            settings.apply_waterlogging = match liquid.as_deref() {
                Some(s) => s != "ignore_waterlogging",
                None => liquid_apply,
            };
            template.place_with(level, position, reference, &settings, random, 18)
        }
    }
}

/// `RuinedPortalPiece.postProcess`.
fn ruined_portal(
    piece: &mut Piece,
    env: &PlaceEnv,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
    reference: Pos,
) {
    use super::piece::{TemplateExtra, VerticalPlacement};
    let PieceData::Template {
        id,
        position,
        rotation,
        mirror,
        pivot,
        extra:
            TemplateExtra::RuinedPortal {
                placement,
                properties,
            },
    } = piece.data.clone()
    else {
        unreachable!()
    };
    let template = env.generator.template(&id);
    let blocks = env.blocks;
    let mut processors = vec![
        if properties.air_pocket {
            Processor::block_ignore(blocks, &["minecraft:structure_block"])
        } else {
            Processor::block_ignore(blocks, &["minecraft:structure_block", "minecraft:air"])
        }
        .expect("в данных нет блока-структуры"),
    ];
    processors.extend(
        Processor::ruined_portal(
            blocks,
            placement == VerticalPlacement::OnOceanFloor,
            properties.cold,
            properties.mossiness,
            properties.replace_with_blackstone,
        )
        .expect("процессоры портала"),
    );
    let mut settings = PlaceSettings::new(rotation);
    settings.mirror = mirror;
    settings.pivot = pivot;
    settings.processors = &processors;
    let template_bb = bounding_box_of(&template, position, &settings);
    let center = template_bb.center();
    if !chunk_bb.is_inside(center.0, center.1, center.2) {
        return;
    }
    // `chunkBB.encapsulate(boundingBox)`: запись разрешена по всей постройке.
    let mut area = *chunk_bb;
    area.encapsulate(&template_bb);
    settings.bounding_box = Some(bounds_of(&area));
    place_template(
        piece,
        env,
        level,
        random,
        &area,
        reference,
        &settings,
        |_, _, _, _| {},
    );
    let bb = piece.bbox;
    spread_netherrack(level, random, &bb, placement, &properties, blocks);
    // `addNetherrackDripColumnsBelowPortal`.
    for x in bb.min_x + 1..bb.max_x {
        for z in bb.min_z + 1..bb.max_z {
            if is_block(level, level.get(x, bb.min_y, z), "minecraft:netherrack") {
                drip_column(level, random, (x, bb.min_y - 1, z), &properties);
            }
        }
    }
    if properties.vines || properties.overgrown {
        for z in bb.min_z..=bb.max_z {
            for y in bb.min_y..=bb.max_y {
                for x in bb.min_x..=bb.max_x {
                    if properties.vines {
                        maybe_add_vines(level, random, (x, y, z));
                    }
                    if properties.overgrown {
                        maybe_add_leaves_above(level, random, (x, y, z));
                    }
                }
            }
        }
    }
}

fn place_netherrack_or_magma(
    level: &mut FeatureLevel,
    random: &mut FRandom,
    pos: Pos,
    properties: &super::piece::PortalProperties,
) {
    let name = if !properties.cold && random.next_float() < 0.07 {
        "minecraft:magma_block"
    } else {
        "minecraft:netherrack"
    };
    let state = level.data.reg.default_state(name).expect("блок");
    set_block(level, pos, state, 3);
}

fn drip_column(
    level: &mut FeatureLevel,
    random: &mut FRandom,
    pos: Pos,
    properties: &super::piece::PortalProperties,
) {
    let mut cur = pos;
    place_netherrack_or_magma(level, random, cur, properties);
    let mut cap = 8;
    while cap > 0 && random.next_float() < 0.5 {
        cur.1 -= 1;
        cap -= 1;
        place_netherrack_or_magma(level, random, cur, properties);
    }
}

fn maybe_add_leaves_above(level: &mut FeatureLevel, random: &mut FRandom, pos: Pos) {
    if random.next_float() < 0.5
        && is_block(
            level,
            level.get(pos.0, pos.1, pos.2),
            "minecraft:netherrack",
        )
        && level.is_air(pos.0, pos.1 + 1, pos.2)
    {
        let leaves = level
            .data
            .state("minecraft:jungle_leaves[persistent=true]")
            .expect("листва");
        set_block(level, (pos.0, pos.1 + 1, pos.2), leaves, 3);
    }
}

fn maybe_add_vines(level: &mut FeatureLevel, random: &mut FRandom, pos: Pos) {
    use crate::features::level::flag;
    let state = level.get(pos.0, pos.1, pos.2);
    if level.data.is_air_state(state) || is_block(level, state, "minecraft:vine") {
        return;
    }
    const HORIZONTAL: [(&str, Pos, &str); 4] = [
        ("north", (0, 0, -1), "south"),
        ("east", (1, 0, 0), "west"),
        ("south", (0, 0, 1), "north"),
        ("west", (-1, 0, 0), "east"),
    ];
    let (_, step, opposite) = HORIZONTAL[random.next_int_bounded(4) as usize];
    let neighbour = (pos.0 + step.0, pos.1 + step.1, pos.2 + step.2);
    if level.is_air(neighbour.0, neighbour.1, neighbour.2)
        && level.data.has(
            state,
            flag::FACE_FULL[crate::features::survival::face_index(step)],
        )
    {
        let vine = level
            .data
            .state(&format!("minecraft:vine[{opposite}=true]"))
            .expect("лоза");
        set_block(level, neighbour, vine, 3);
    }
}

/// `RuinedPortalPiece.spreadNetherrack`.
fn spread_netherrack(
    level: &mut FeatureLevel,
    random: &mut FRandom,
    bb: &BoundingBox,
    placement: super::piece::VerticalPlacement,
    properties: &super::piece::PortalProperties,
    blocks: &BlockData,
) {
    use super::piece::VerticalPlacement;
    const PROBABILITY: [f32; 14] = [
        1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.9, 0.9, 0.8, 0.7, 0.6, 0.4, 0.2,
    ];
    let follow_ground = matches!(
        placement,
        VerticalPlacement::OnLandSurface | VerticalPlacement::OnOceanFloor
    );
    let center = bb.center();
    let max_distance = PROBABILITY.len() as i32;
    let average_width = (bb.x_span() + bb.z_span()) / 2;
    let adjustment = random.next_int_bounded((8 - average_width / 2).max(1));
    let cannot_replace = blocks
        .tag("minecraft:features_cannot_replace")
        .expect("тег features_cannot_replace");
    let map = if placement == VerticalPlacement::OnOceanFloor {
        Heightmap::OceanFloorWg
    } else {
        Heightmap::WorldSurfaceWg
    };
    for x in center.0 - max_distance..=center.0 + max_distance {
        for z in center.2 - max_distance..=center.2 + max_distance {
            let distance = (x - center.0).abs() + (z - center.2).abs();
            let adjusted = (distance + adjustment).max(0);
            if adjusted >= max_distance {
                continue;
            }
            if random.next_double() >= PROBABILITY[adjusted as usize] as f64 {
                continue;
            }
            let surface_y = level.height(map, x, z) - 1;
            let y = if follow_ground {
                surface_y
            } else {
                bb.min_y.min(surface_y)
            };
            if (y - bb.min_y).abs() > 3 {
                continue;
            }
            let state = level.get(x, y, z);
            let replaceable = !is_block(level, state, "minecraft:air")
                && !is_block(level, state, "minecraft:obsidian")
                && !cannot_replace[state as usize]
                && (placement == VerticalPlacement::InNether
                    || !is_block(level, state, "minecraft:lava"));
            if replaceable {
                place_netherrack_or_magma(level, random, (x, y, z), properties);
                if properties.overgrown {
                    maybe_add_leaves_above(level, random, (x, y, z));
                }
                drip_column(level, random, (x, y - 1, z), properties);
            }
        }
    }
}
