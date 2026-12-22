//! `BlockState.canSurvive` для блоков, которые ставят фичи.
//!
//! Блок поддержан, если его класс (`kind` из отчета) разобран здесь; для остальных
//! размещенные фичи отключаются при разборе, чтобы не выдавать молча неверный результат.

use super::level::{BlockData, BlockView, flag};
use crate::blocks::StateId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rule {
    /// `Block.canSurvive` по умолчанию: всегда.
    Always,
    /// `VegetationBlock`: снизу блок из тега `supports_vegetation`.
    Vegetation,
    DryVegetation,
    Azalea,
    DoublePlant,
    Seagrass,
    TallSeagrass,
    Kelp,
    SeaPickle,
    SugarCane,
    Cactus,
    LilyPad,
    Mushroom,
    Propagule,
    SnowLayer,
    Bamboo,
    CactusFlower,
    LeafLitter,
    SporeBlossom,
    CaveVines,
    Carpet,
    MossyCarpet,
    SmallDripleaf,
    BigDripleaf,
    BigDripleafStem,
    HangingRoots,
    /// `NetherRootsBlock`, `NetherFungusBlock`: снизу блок из тега `support_blocks` самого блока.
    SupportBlocks,
    NetherSprouts,
    Fire,
    SoulFire,
}

fn rule_of(kind: &str) -> Option<Rule> {
    Some(match kind {
        "minecraft:block"
        | "minecraft:pumpkin"
        | "minecraft:liquid"
        | "minecraft:potent_sulfur" => Rule::Always,
        "minecraft:flower"
        | "minecraft:tall_grass"
        | "minecraft:bush"
        | "minecraft:sapling"
        | "minecraft:sweet_berry_bush"
        | "minecraft:firefly_bush"
        | "minecraft:eyeblossom"
        | "minecraft:flower_bed" => Rule::Vegetation,
        "minecraft:dry_vegetation" | "minecraft:short_dry_grass" | "minecraft:tall_dry_grass" => {
            Rule::DryVegetation
        }
        "minecraft:azalea" => Rule::Azalea,
        "minecraft:double_plant" | "minecraft:tall_flower" => Rule::DoublePlant,
        "minecraft:seagrass" => Rule::Seagrass,
        "minecraft:tall_seagrass" => Rule::TallSeagrass,
        "minecraft:kelp" | "minecraft:kelp_plant" => Rule::Kelp,
        "minecraft:sea_pickle" => Rule::SeaPickle,
        "minecraft:sugar_cane" => Rule::SugarCane,
        "minecraft:cactus" => Rule::Cactus,
        "minecraft:lily_pad" => Rule::LilyPad,
        "minecraft:mushroom" => Rule::Mushroom,
        "minecraft:mangrove_propagule" => Rule::Propagule,
        "minecraft:snow_layer" => Rule::SnowLayer,
        "minecraft:bamboo_stalk" => Rule::Bamboo,
        "minecraft:cactus_flower" => Rule::CactusFlower,
        "minecraft:leaf_litter" => Rule::LeafLitter,
        "minecraft:spore_blossom" => Rule::SporeBlossom,
        "minecraft:cave_vines" | "minecraft:cave_vines_plant" => Rule::CaveVines,
        "minecraft:carpet" => Rule::Carpet,
        "minecraft:mossy_carpet" => Rule::MossyCarpet,
        "minecraft:small_dripleaf" => Rule::SmallDripleaf,
        "minecraft:big_dripleaf" => Rule::BigDripleaf,
        "minecraft:big_dripleaf_stem" => Rule::BigDripleafStem,
        "minecraft:hanging_roots" => Rule::HangingRoots,
        "minecraft:nether_roots" | "minecraft:nether_fungus" => Rule::SupportBlocks,
        "minecraft:nether_sprouts" => Rule::NetherSprouts,
        "minecraft:fire" => Rule::Fire,
        "minecraft:soul_fire" => Rule::SoulFire,
        _ => return None,
    })
}

/// Разобрано ли поведение `canSurvive` для состояния.
pub fn is_supported(data: &BlockData, state: StateId) -> bool {
    rule_of(&data.reg.block_of(state).kind).is_some()
}

/// Шесть направлений в порядке `Direction.values()`: вниз, вверх, север, юг, запад, восток.
pub const DIRECTIONS: [(i32, i32, i32); 6] = [
    (0, -1, 0),
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
    (-1, 0, 0),
    (1, 0, 0),
];

/// Имя свойства грани многогранного блока.
pub fn face_name(d: (i32, i32, i32)) -> &'static str {
    match d {
        (0, -1, 0) => "down",
        (0, 1, 0) => "up",
        (0, 0, -1) => "north",
        (0, 0, 1) => "south",
        (-1, 0, 0) => "west",
        _ => "east",
    }
}

/// Индекс направления для таблицы `flag::FACE_FULL`: вниз, вверх, север, юг, запад, восток.
pub fn face_index(d: (i32, i32, i32)) -> usize {
    match d {
        (0, -1, 0) => 0,
        (0, 1, 0) => 1,
        (0, 0, -1) => 2,
        (0, 0, 1) => 3,
        (-1, 0, 0) => 4,
        _ => 5,
    }
}

/// `VineBlock.isAcceptableNeighbour`: у соседа в направлении `d` полная противоположная грань.
pub fn vine_acceptable(level: &impl BlockView, p: (i32, i32, i32), d: (i32, i32, i32)) -> bool {
    let opposite = (-d.0, -d.1, -d.2);
    let s = level.get(p.0, p.1, p.2);
    level.data().has(s, flag::FACE_FULL[face_index(opposite)])
}

fn tag_has(level: &impl BlockView, tag: &str, state: StateId) -> bool {
    level.data().tag(tag).expect("тег блоков")[state as usize]
}

fn same_block(level: &impl BlockView, a: StateId, b: StateId) -> bool {
    level.data().reg.block_index_of(a) == level.data().reg.block_index_of(b)
}

fn is_lower_half(level: &impl BlockView, state: StateId) -> bool {
    level.data().reg.property(state, "half") == Some("lower")
}

fn seagrass_may_place_on(level: &impl BlockView, below: StateId) -> bool {
    level.data().has(below, flag::STURDY_UP)
        && !tag_has(level, "minecraft:cannot_support_seagrass", below)
}

pub fn can_survive(level: &impl BlockView, state: StateId, x: i32, y: i32, z: i32) -> bool {
    let kind = &level.data().reg.block_of(state).kind;
    let rule = rule_of(kind).unwrap_or_else(|| panic!("canSurvive не разобран для {kind}"));
    let below_state = level.get(x, y - 1, z);
    match rule {
        Rule::Always => true,
        Rule::Vegetation => tag_has(level, "minecraft:supports_vegetation", below_state),
        Rule::DryVegetation => tag_has(level, "minecraft:supports_dry_vegetation", below_state),
        Rule::Azalea => tag_has(level, "minecraft:supports_azalea", below_state),
        Rule::DoublePlant => {
            if is_lower_half(level, state) {
                tag_has(level, "minecraft:supports_vegetation", below_state)
            } else {
                same_block(level, below_state, state) && is_lower_half(level, below_state)
            }
        }
        Rule::Seagrass => seagrass_may_place_on(level, below_state),
        Rule::TallSeagrass => {
            if !is_lower_half(level, state) {
                same_block(level, below_state, state) && is_lower_half(level, below_state)
            } else {
                let here = level.get(x, y, z);
                seagrass_may_place_on(level, below_state)
                    && level.data().has(here, flag::WATER)
                    && level.data().has(here, flag::FLUID_FULL)
            }
        }
        Rule::Kelp => {
            let reg = &level.data().reg;
            let kelp = reg.block_index("minecraft:kelp").unwrap();
            let plant = reg.block_index("minecraft:kelp_plant").unwrap();
            let b = reg.block_index_of(below_state);
            if tag_has(level, "minecraft:cannot_support_kelp", below_state) {
                return false;
            }
            b == kelp || b == plant || level.data().has(below_state, flag::STURDY_UP)
        }
        Rule::SeaPickle => {
            level.data().has(below_state, flag::COLLISION_UP)
                || level.data().has(below_state, flag::STURDY_UP)
        }
        Rule::SugarCane => {
            if same_block(level, below_state, state) {
                return true;
            }
            if !tag_has(level, "minecraft:supports_sugar_cane", below_state) {
                return false;
            }
            [(0, 1), (0, -1), (-1, 0), (1, 0)].iter().any(|&(dx, dz)| {
                let n = level.get(x + dx, y - 1, z + dz);
                level.data().has(n, flag::WATER)
                    || tag_has(level, "minecraft:supports_sugar_cane_adjacently", n)
            })
        }
        Rule::LilyPad => {
            let here = level.get(x, y, z);
            (level.data().has(below_state, flag::WATER)
                || tag_has(level, "minecraft:supports_lily_pad", below_state))
                && !level.data().has(here, flag::FLUID)
        }
        // `MushroomBlock.canSurvive`: на обычном блоке гриб живет только в полумраке.
        Rule::Mushroom => {
            tag_has(
                level,
                "minecraft:overrides_mushroom_light_requirement",
                below_state,
            ) || level.brightness(x, y, z) < 13 && level.data().has(below_state, flag::SOLID_RENDER)
        }
        Rule::SnowLayer => {
            if tag_has(level, "minecraft:cannot_support_snow_layer", below_state) {
                false
            } else if tag_has(level, "minecraft:support_override_snow_layer", below_state) {
                true
            } else {
                level.data().has(below_state, flag::COLLISION_FULL_UP)
                    || same_block(level, below_state, state)
                        && level.data().reg.property(below_state, "layers") == Some("8")
            }
        }
        Rule::Bamboo => tag_has(level, "minecraft:supports_bamboo", below_state),
        Rule::CactusFlower => {
            tag_has(
                level,
                "minecraft:support_override_cactus_flower",
                below_state,
            ) || level.data().has(below_state, flag::STURDY_UP_CENTER)
        }
        Rule::LeafLitter => level.data().has(below_state, flag::STURDY_UP),
        Rule::SporeBlossom => {
            let above = level.get(x, y + 1, z);
            let here = level.get(x, y, z);
            !tag_has(level, "minecraft:unstable_bottom_center", above)
                && level.data().has(above, flag::STURDY_DOWN_CENTER)
                && !level.data().has(here, flag::WATER)
        }
        Rule::CaveVines => {
            // `GrowingPlantBlock.canSurvive` для роста вниз: держится на блоке сверху.
            let above = level.get(x, y + 1, z);
            let reg = &level.data().reg;
            let ab = reg.block_index_of(above);
            let vines = reg.block_index("minecraft:cave_vines").unwrap();
            let plant = reg.block_index("minecraft:cave_vines_plant").unwrap();
            ab == vines || ab == plant || level.data().has(above, flag::STURDY_DOWN)
        }
        Rule::Carpet => !level.data().has(below_state, flag::AIR),
        Rule::MossyCarpet => {
            if level.data().reg.property(state, "bottom") == Some("true") {
                !level.data().has(below_state, flag::AIR)
            } else {
                same_block(level, below_state, state)
                    && level.data().reg.property(below_state, "bottom") == Some("true")
            }
        }
        Rule::SmallDripleaf => {
            if !is_lower_half(level, state) {
                same_block(level, below_state, state) && is_lower_half(level, below_state)
            } else {
                let here = level.get(x, y, z);
                tag_has(level, "minecraft:supports_small_dripleaf", below_state)
                    || level.data().has(here, flag::WATER)
                        && level.data().has(here, flag::SOURCE)
                        && tag_has(level, "minecraft:supports_vegetation", below_state)
            }
        }
        Rule::BigDripleaf => {
            same_block(level, below_state, state)
                || level.data().reg.block_of(below_state).kind == "minecraft:big_dripleaf_stem"
                || tag_has(level, "minecraft:supports_big_dripleaf", below_state)
        }
        Rule::BigDripleafStem => {
            let above = level.get(x, y + 1, z);
            let above_kind = &level.data().reg.block_of(above).kind;
            (same_block(level, below_state, state)
                || tag_has(level, "minecraft:supports_big_dripleaf", below_state))
                && (same_block(level, above, state) || above_kind == "minecraft:big_dripleaf")
        }
        Rule::HangingRoots => {
            let above = level.get(x, y + 1, z);
            level.data().has(above, flag::STURDY_DOWN)
        }
        Rule::Propagule => {
            if level.data().reg.property(state, "hanging") == Some("true") {
                let above = level.get(x, y + 1, z);
                tag_has(
                    level,
                    "minecraft:supports_hanging_mangrove_propagule",
                    above,
                )
            } else {
                tag_has(level, "minecraft:supports_mangrove_propagule", below_state)
            }
        }
        Rule::SupportBlocks => {
            let tag = level
                .data()
                .reg
                .block_of(state)
                .support_blocks
                .clone()
                .expect("support_blocks");
            tag_has(level, &tag, below_state)
        }
        Rule::NetherSprouts => tag_has(level, "minecraft:supports_nether_sprouts", below_state),
        Rule::SoulFire => tag_has(level, "minecraft:soul_fire_base_blocks", below_state),
        // `FireBlock.canSurvive`: опора снизу или рядом горючий блок.
        Rule::Fire => {
            level.data().has(below_state, flag::STURDY_UP)
                || super::survival::DIRECTIONS.iter().any(|d| {
                    let n = level.get(x + d.0, y + d.1, z + d.2);
                    level.data().has(n, flag::FLAMMABLE)
                })
        }
        Rule::Cactus => {
            for (dx, dz) in [(0, -1), (0, 1), (-1, 0), (1, 0)] {
                let n = level.get(x + dx, y, z + dz);
                if level.data().has(n, flag::SOLID) || level.data().has(n, flag::LAVA) {
                    return false;
                }
            }
            let above = level.get(x, y + 1, z);
            let above_kind = &level.data().reg.block_of(above).kind;
            (same_block(level, below_state, state)
                || tag_has(level, "minecraft:supports_cactus", below_state))
                && above_kind != "minecraft:liquid"
                && above_kind != "minecraft:bubble_column"
        }
    }
}
