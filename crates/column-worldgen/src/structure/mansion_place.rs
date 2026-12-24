//! Постановка частей лесного особняка (`WoodlandMansionPiece`) и `WoodlandMansionStructure.afterPlace`.

use super::bbox::{BoundingBox, Dir};
use super::piece::{Piece, PieceData};
use super::place::{PlaceEnv, bounds_of, place_template};
use crate::features::FRandom;
use crate::features::finalize;
use crate::features::level::FeatureLevel;
use crate::features::spawned;
use crate::features::template::{PlaceSettings, Processor, rotate_dir, set_block};
use crate::random::Random;

type Pos = (i32, i32, i32);

fn dir_name(d: Dir) -> &'static str {
    match d {
        Dir::North => "north",
        Dir::South => "south",
        Dir::West => "west",
        Dir::East => "east",
        Dir::Up => "up",
        Dir::Down => "down",
    }
}

/// `WoodlandMansionPiece.postProcess` (через `TemplateStructurePiece.postProcess`).
pub fn post_process(
    piece: &mut Piece,
    env: &PlaceEnv,
    level: &mut FeatureLevel,
    random: &mut FRandom,
    chunk_bb: &BoundingBox,
    reference: Pos,
) {
    let (rotation, mirror) = match &piece.data {
        PieceData::Template {
            rotation, mirror, ..
        } => (*rotation, *mirror),
        _ => unreachable!(),
    };
    let ignore = Processor::block_ignore(env.blocks, &["minecraft:structure_block"])
        .expect("в данных нет блока-структуры");
    let processors = [ignore];
    let mut settings = PlaceSettings::new(rotation);
    settings.mirror = mirror;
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
        |level, random, marker, pos| {
            if marker.starts_with("Chest") {
                let facing = match marker {
                    "ChestWest" => Some(Dir::West),
                    "ChestEast" => Some(Dir::East),
                    "ChestSouth" => Some(Dir::South),
                    "ChestNorth" => Some(Dir::North),
                    _ => None,
                };
                let text = match facing {
                    Some(d) => format!(
                        "minecraft:chest[facing={}]",
                        dir_name(rotate_dir(d, rotation))
                    ),
                    None => "minecraft:chest".to_string(),
                };
                let state = level.data.state(&text).expect("сундук");
                // `StructurePiece.createChest(..., pos, loot, state)` с заданным состоянием.
                if chunk_bb.is_inside(pos.0, pos.1, pos.2) {
                    let existing = level.get(pos.0, pos.1, pos.2);
                    if level.data.reg.name(existing) != "minecraft:chest" {
                        set_block(level, pos, state, 2);
                        level.set_loot_table(
                            pos,
                            "minecraft:chests/woodland_mansion",
                            random.next_long(),
                        );
                    }
                }
            } else {
                let (id, count) = match marker {
                    "Mage" => ("minecraft:evoker", 1),
                    "Warrior" => ("minecraft:vindicator", 1),
                    "Group of Allays" => {
                        let count = level.region_random().next_int_bounded(3) + 1;
                        ("minecraft:allay", count)
                    }
                    _ => ("", 0),
                };
                if count > 0 {
                    for _ in 0..count {
                        finalize::add(level, spawned::resident(id, pos));
                    }
                    let air = level.data.air;
                    set_block(level, pos, air, 2);
                }
            }
        },
    );
}

/// `WoodlandMansionStructure.afterPlace`: булыжник под зданием до опоры.
pub fn after_place(pieces: &[Piece], level: &mut FeatureLevel, chunk_bb: &BoundingBox) {
    let min_y = level.min_y();
    let mut union = pieces[0].bbox;
    for p in &pieces[1..] {
        union.encapsulate(&p.bbox);
    }
    let y_start = union.min_y;
    let cobble = level
        .data
        .reg
        .default_state("minecraft:cobblestone")
        .expect("булыжник");
    for x in chunk_bb.min_x..=chunk_bb.max_x {
        for z in chunk_bb.min_z..=chunk_bb.max_z {
            if level.is_air(x, y_start, z)
                || !union.is_inside(x, y_start, z)
                || !pieces.iter().any(|p| p.bbox.is_inside(x, y_start, z))
            {
                continue;
            }
            let mut y = y_start - 1;
            while y > min_y {
                let s = level.get(x, y, z);
                let name = level.data.reg.name(s);
                let liquid = matches!(
                    name,
                    "minecraft:water" | "minecraft:lava" | "minecraft:bubble_column"
                );
                if !level.data.is_air_state(s) && !liquid {
                    break;
                }
                set_block(level, (x, y, z), cobble, 2);
                y -= 1;
            }
        }
    }
}
