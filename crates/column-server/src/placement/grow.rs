//! Рост дерева из саженца (`TreeGrower.growTree`). Порядок обращений к случайным числам тот же,
//! что у ванили.

use column_worldgen::blocks::StateId;
use column_worldgen::features::FRandom;
use column_worldgen::features::growth::Trees;
use column_worldgen::features::level::{BlockData, FeatureLevel, ShapeRules};
use column_worldgen::random::Random;

use super::update::{notify, replace_quietly, updated};
use super::{Pos, at, emptied, tagged};

/// Правила блоков сервера для краев дерева: рядом может стоять что угодно, например забор или
/// ковер игрока.
pub fn shape_rules() -> ShapeRules {
    ShapeRules {
        update: update_edge,
        set: set_edge,
        notify: notify_tree,
    }
}

fn update_edge(
    level: &mut FeatureLevel,
    random: &mut FRandom,
    state: StateId,
    pos: Pos,
    dir: Pos,
    neighbour: StateId,
) -> StateId {
    let data = level.data;
    updated(data, level, state, pos, dir, neighbour, random)
}

fn set_edge(level: &mut FeatureLevel, random: &mut FRandom, pos: Pos, state: StateId) {
    let data = level.data;
    replace_quietly(data, level, pos, state, random);
}

fn notify_tree(level: &mut FeatureLevel, random: &mut FRandom, pos: Pos) {
    let data = level.data;
    // дерево пишет на место воздуха и растений, от них весть ничего не меняет
    notify(data, level, pos, data.air, random);
}

/// Какие деревья растит саженец: имена настроенных фич.
struct Grower {
    /// Шанс взять запасное дерево.
    secondary_chance: f32,
    /// Дерево из квадрата 2x2.
    mega: Option<&'static str>,
    secondary_mega: Option<&'static str>,
    tree: Option<&'static str>,
    secondary: Option<&'static str>,
    /// Деревья с пчелиными гнездами, когда рядом есть цветы.
    flowers: Option<&'static str>,
    secondary_flowers: Option<&'static str>,
}

const NOTHING: Grower = Grower {
    secondary_chance: 0.0,
    mega: None,
    secondary_mega: None,
    tree: None,
    secondary: None,
    flowers: None,
    secondary_flowers: None,
};

fn grower(sapling: &str) -> Option<Grower> {
    Some(match sapling {
        "minecraft:oak_sapling" => Grower {
            secondary_chance: 0.1,
            tree: Some("oak"),
            secondary: Some("fancy_oak"),
            flowers: Some("oak_bees_005"),
            secondary_flowers: Some("fancy_oak_bees_005"),
            ..NOTHING
        },
        "minecraft:spruce_sapling" => Grower {
            secondary_chance: 0.5,
            mega: Some("mega_spruce"),
            secondary_mega: Some("mega_pine"),
            tree: Some("spruce"),
            ..NOTHING
        },
        "minecraft:mangrove_propagule" => Grower {
            secondary_chance: 0.85,
            tree: Some("mangrove"),
            secondary: Some("tall_mangrove"),
            ..NOTHING
        },
        "minecraft:birch_sapling" => Grower {
            tree: Some("birch"),
            flowers: Some("birch_bees_005"),
            ..NOTHING
        },
        "minecraft:jungle_sapling" => Grower {
            mega: Some("mega_jungle_tree"),
            tree: Some("jungle_tree_no_vine"),
            ..NOTHING
        },
        "minecraft:acacia_sapling" => Grower {
            tree: Some("acacia"),
            ..NOTHING
        },
        "minecraft:cherry_sapling" => Grower {
            tree: Some("cherry"),
            flowers: Some("cherry_bees_005"),
            ..NOTHING
        },
        "minecraft:dark_oak_sapling" => Grower {
            mega: Some("dark_oak"),
            ..NOTHING
        },
        "minecraft:pale_oak_sapling" => Grower {
            mega: Some("pale_oak_bonemeal"),
            ..NOTHING
        },
        _ => return None,
    })
}

/// Высота ствола обычного дерева саженца (`base_height` из настроенной фичи, 0, если растет только
/// квадратом): мука не берет саженец, над которым столько не помещается.
pub(super) fn trunk_height(sapling: &str) -> i32 {
    match grower(sapling).and_then(|g| g.tree) {
        Some("oak" | "jungle_tree_no_vine") => 4,
        Some("spruce" | "birch" | "acacia") => 5,
        Some("cherry") => 7,
        Some("mangrove") => 2,
        _ => 0,
    }
}

/// Убирает саженец и ставит на его месте дерево; если дереву не хватило места, саженец остается.
pub fn grow_tree(
    data: &BlockData,
    trees: &Trees,
    level: &mut FeatureLevel,
    pos: Pos,
    random: &mut FRandom,
) {
    let state = at(level, pos);
    let Some(grower) = grower(data.reg.name(state)) else {
        return;
    };
    let mega = match grower.secondary_mega {
        Some(other) if random.next_float() < grower.secondary_chance => Some(other),
        _ => grower.mega,
    };
    let block = data.reg.block_index_of(state);
    if let Some(mega) = mega {
        for dx in [0, -1] {
            for dz in [0, -1] {
                let corner = (pos.0 + dx, pos.1, pos.2 + dz);
                let square = [(0, 0), (1, 0), (0, 1), (1, 1)]
                    .map(|(x, z)| (corner.0 + x, corner.1, corner.2 + z));
                let same = |&p: &Pos| data.reg.block_index_of(at(level, p)) == block;
                if !square.iter().all(same) {
                    continue;
                }
                for p in square {
                    replace_quietly(data, level, p, data.air, random);
                }
                if !trees.place(mega, level, random, corner) {
                    for p in square {
                        replace_quietly(data, level, p, state, random);
                    }
                }
                return;
            }
        }
    }
    let flowers = (-2..=2).any(|dx| {
        (-1..=1).any(|dy| {
            (-2..=2).any(|dz| {
                let near = at(level, (pos.0 + dx, pos.1 + dy, pos.2 + dz));
                tagged(data, "minecraft:flowers", near)
            })
        })
    });
    let lucky = random.next_float() < grower.secondary_chance;
    let spare = flowers
        .then_some(grower.secondary_flowers)
        .flatten()
        .or(grower.secondary);
    let usual = grower.flowers.filter(|_| flowers).or(grower.tree);
    let Some(tree) = spare.filter(|_| lucky).or(usual) else {
        return;
    };
    replace_quietly(data, level, pos, emptied(data, state), random);
    if !trees.place(tree, level, random, pos) {
        replace_quietly(data, level, pos, state, random);
    }
}
