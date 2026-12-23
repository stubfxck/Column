//! Состояние блока при установке (`getStateForPlacement`): поворот по взгляду и грани щелчка,
//! половины, соединения с соседями.

use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{BlockData, BlockView, flag};
use column_worldgen::features::simple::mossy_updated_state;
use column_worldgen::features::survival::{DIRECTIONS, face_name};
use column_worldgen::features::tree::shape::{self as tree_shape, new_shape};
use column_worldgen::random::Random;

use super::redstone;
use super::signal;
use super::update::{self, family, growth, survives, touches_water, tuned};
use super::wire;
use super::{
    Context, DOWN, EAST, HORIZONTAL, NORTH, Pos, SOUTH, UP, WEST, at, bool_text, carry, clockwise,
    counter_clockwise, facing, flagged, get, kind, multiface_holds, offset, opposite, replaceable,
    same_block, set, sturdy, tagged, vine_holds, water_source, wire_connects,
};

/// `TrapDoorBlock`, `StairBlock`: свойство `half`.
fn half(bottom: bool) -> &'static str {
    if bottom { "bottom" } else { "top" }
}

/// `DoorBlock.getHinge`.
fn hinge(data: &BlockData, view: &impl BlockView, ctx: &Context, facing: Pos) -> &'static str {
    let pos = ctx.pos;
    let (left, right) = (
        offset(pos, counter_clockwise(facing)),
        offset(pos, clockwise(facing)),
    );
    let full = |p: Pos| i32::from(flagged(data, view, p, flag::FULL_COLLISION));
    let balance = full(right) + full(offset(right, UP)) - full(left) - full(offset(left, UP));
    let door = |p: Pos| {
        let s = at(view, p);
        matches!(kind(data, s), "door" | "weathering_copper_door")
            && get(data, s, "half") == Some("lower")
    };
    let (door_left, door_right) = (door(left), door(right));
    if (door_left && !door_right) || balance > 0 {
        return "right";
    }
    if (door_right && !door_left) || balance < 0 {
        return "left";
    }
    let (x, z) = (ctx.hit[0], ctx.hit[2]);
    let (step_x, step_z) = (facing.0, facing.2);
    if (step_x >= 0 || z >= 0.5)
        && (step_x <= 0 || z <= 0.5)
        && (step_z >= 0 || x <= 0.5)
        && (step_z <= 0 || x >= 0.5)
    {
        "left"
    } else {
        "right"
    }
}

/// `ChestBlock.getStateForPlacement`: сундук срастается с соседним такой же ориентации.
fn chest(
    data: &BlockData,
    view: &impl BlockView,
    block: StateId,
    ctx: &Context,
) -> (Pos, &'static str) {
    let mut facing_now = opposite(ctx.horizontal());
    let partner = |side: Pos| {
        let n = at(view, offset(ctx.pos, side));
        (same_block(data, n, block) && get(data, n, "type") == Some("single"))
            .then(|| facing(data, n))
    };
    if ctx.face.1 == 0 && ctx.sneaking {
        let side = opposite(ctx.face);
        if let Some(theirs) = partner(side)
            && (theirs.0 != 0) != (ctx.face.0 != 0)
        {
            facing_now = theirs;
            let kind = if counter_clockwise(theirs) == opposite(ctx.face) {
                "right"
            } else {
                "left"
            };
            return (facing_now, kind);
        }
    }
    if !ctx.sneaking {
        if partner(clockwise(facing_now)) == Some(facing_now) {
            return (facing_now, "left");
        }
        if partner(counter_clockwise(facing_now)) == Some(facing_now) {
            return (facing_now, "right");
        }
    }
    (facing_now, "single")
}

/// `BellBlock.getStateForPlacement`.
fn bell(data: &BlockData, view: &impl BlockView, block: StateId, ctx: &Context) -> Option<StateId> {
    let pos = ctx.pos;
    if ctx.face.1 != 0 {
        let attachment = if ctx.face == DOWN { "ceiling" } else { "floor" };
        let state = set(data, block, "attachment", attachment);
        let state = set(data, state, "facing", face_name(ctx.horizontal()));
        return survives(data, view, state, pos).then_some(state);
    }
    let axis = (ctx.face.0.abs(), 0, ctx.face.2.abs());
    let both = sturdy(data, view, offset(pos, opposite(axis)), axis)
        && sturdy(data, view, offset(pos, axis), opposite(axis));
    let state = set(data, block, "facing", face_name(opposite(ctx.face)));
    let attachment = if both { "double_wall" } else { "single_wall" };
    let state = set(data, state, "attachment", attachment);
    if survives(data, view, state, pos) {
        return Some(state);
    }
    let floor_ok = sturdy(data, view, offset(pos, DOWN), UP);
    let attachment = if floor_ok { "floor" } else { "ceiling" };
    let state = set(data, state, "attachment", attachment);
    survives(data, view, state, pos).then_some(state)
}

/// `CeilingHangingSignBlock.getStateForPlacement`.
fn hanging_sign(data: &BlockData, view: &impl BlockView, block: StateId, ctx: &Context) -> StateId {
    let above = at(view, offset(ctx.pos, UP));
    let look = ctx.horizontal();
    // Под подвесной табличкой новая вешается на две цепочки вдоль нее, если смотреть по той же оси.
    let chain_above = match get(data, above, "facing") {
        Some(_) => Some(facing(data, above)),
        None => match get(data, above, "rotation") {
            Some("0" | "8") => Some(NORTH),
            Some("4" | "12") => Some(EAST),
            _ => None,
        },
    };
    let in_line = tagged(data, "minecraft:all_hanging_signs", above)
        && chain_above.is_some_and(|d| same_axis(d, look));
    let attached = ctx.sneaking || !data.has(above, flag::FACE_FULL[0]) && !in_line;
    let degrees = if attached {
        ctx.yaw + 180.0
    } else {
        // `toYRot` противоположного взгляду направления.
        let back = opposite(look);
        HORIZONTAL.iter().position(|&d| d == back).unwrap_or(0) as f32 * 90.0
    };
    let state = set(data, block, "attached", bool_text(attached));
    set(
        data,
        state,
        "rotation",
        &Context::segment(degrees).to_string(),
    )
}

/// `WallHangingSignBlock.canPlace`: сбоку есть опора или такая же настенная табличка в той же
/// плоскости.
fn wall_hanging_holds(data: &BlockData, view: &impl BlockView, pos: Pos, front: Pos) -> bool {
    [clockwise(front), counter_clockwise(front)]
        .into_iter()
        .any(|d| {
            let next = offset(pos, d);
            let there = at(view, next);
            if tagged(data, "minecraft:wall_hanging_signs", there) {
                same_axis(facing(data, there), front)
            } else {
                sturdy(data, view, next, opposite(d))
            }
        })
}

/// Горизонтальные направления вдоль одной оси.
fn same_axis(a: Pos, b: Pos) -> bool {
    (a.0 != 0) == (b.0 != 0)
}

/// `LeavesBlock.getOptionalDistanceAt`: расстояние до ствола, известное соседу.
pub(super) fn leaf_distance(data: &BlockData, state: StateId) -> u8 {
    data.leaf_distance(state).unwrap_or(7)
}

/// `SpeleothemBlock.getStateForPlacement`: острие смотрит от опоры, против взгляда по вертикали.
fn speleothem(
    data: &BlockData,
    view: &impl BlockView,
    block: StateId,
    ctx: &Context,
) -> Option<StateId> {
    let pos = ctx.pos;
    let tip = |d: Pos| set(data, block, "vertical_direction", face_name(d));
    let preferred = if ctx.pitch < 0.0 { DOWN } else { UP };
    let direction = [preferred, opposite(preferred)]
        .into_iter()
        .find(|&d| tree_shape::speleothem_survives(view, tip(d), pos))?;
    let pointing = |s: StateId, d: Pos| {
        tagged(data, "minecraft:speleothems", s)
            && get(data, s, "vertical_direction") == Some(face_name(d))
    };
    let front = at(view, offset(pos, direction));
    let thickness = if pointing(front, opposite(direction)) && same_block(data, front, block) {
        if ctx.sneaking && get(data, front, "thickness") != Some("tip_merge") {
            "tip"
        } else {
            "tip_merge"
        }
    } else if !pointing(front, direction) {
        "tip"
    } else if matches!(get(data, front, "thickness"), Some("tip" | "tip_merge")) {
        "frustum"
    } else if pointing(at(view, offset(pos, opposite(direction))), direction) {
        "middle"
    } else {
        "base"
    };
    Some(set(data, tip(direction), "thickness", thickness))
}

/// `CopperChestBlock.getLeastOxidizedChestOfConnectedBlocks`: половины берут блок той, что меньше
/// окислена; вощеная и невощеная половины снимают воск.
fn least_oxidized(data: &BlockData, view: &impl BlockView, state: StateId, pos: Pos) -> StateId {
    let partner = at(view, offset(pos, update::chest_partner(data, state)));
    if get(data, state, "type") == Some("single") || !update::copper_chest(data, partner) {
        return state;
    }
    let name = |s: StateId| data.reg.name(s).trim_start_matches("minecraft:");
    let waxed = |s: StateId| name(s).starts_with("waxed_");
    let age = |s: StateId| {
        let name = name(s).trim_start_matches("waxed_");
        ["copper", "exposed", "weathered", "oxidized"]
            .iter()
            .position(|prefix| name.starts_with(prefix))
            .unwrap_or(0)
    };
    let mixed = waxed(state) != waxed(partner);
    let plain = |s: StateId| {
        let name = name(s);
        let name = if mixed {
            name.trim_start_matches("waxed_")
        } else {
            name
        };
        format!("minecraft:{name}")
    };
    let chosen = if age(state) <= age(partner) {
        plain(state)
    } else {
        plain(partner)
    };
    match data.reg.default_state(&chosen) {
        Some(block) => carry(data, state, block),
        None => state,
    }
}

/// `ChorusPlantBlock.getStateWithConnections`.
pub(super) fn chorus_connections(
    data: &BlockData,
    view: &impl BlockView,
    pos: Pos,
    mut state: StateId,
) -> StateId {
    let block = data.reg.block_index_of(state);
    for d in DIRECTIONS {
        let n = at(view, offset(pos, d));
        let joined = data.reg.block_index_of(n) == block
            || data.reg.name(n) == "minecraft:chorus_flower"
            || d == DOWN && tagged(data, "minecraft:supports_chorus_plant", n);
        state = set(data, state, face_name(d), bool_text(joined));
    }
    state
}

/// `CreakingHeartBlock.updateState`: сердце между бревнами бледного дуба вдоль своей оси ночью
/// просыпается, днем дремлет.
pub(super) fn creaking_state(
    data: &BlockData,
    view: &impl BlockView,
    pos: Pos,
    state: StateId,
) -> StateId {
    let axis = get(data, state, "axis");
    let ends = match axis {
        Some("x") => [WEST, EAST],
        Some("y") => [DOWN, UP],
        _ => [NORTH, SOUTH],
    };
    let logs = ends.iter().all(|&d| {
        let end = at(view, offset(pos, d));
        tagged(data, "minecraft:pale_oak_logs", end) && get(data, end, "axis") == axis
    });
    if !logs || get(data, state, "creaking_heart_state") != Some("uprooted") {
        return state;
    }
    let night = data.daytime(view.day_time()).creaking_active;
    let value = if night { "awake" } else { "dormant" };
    set(data, state, "creaking_heart_state", value)
}

/// `getStateForPlacement` блока `block`; `None`, если здесь его не поставить.
pub(super) fn state_for(
    data: &BlockData,
    view: &mut impl BlockView,
    block: StateId,
    ctx: &Context,
    random: &mut impl Random,
) -> Option<StateId> {
    let pos = ctx.pos;
    let replaced = at(view, pos);
    let water = water_source(data, replaced);
    let horizontal = ctx.horizontal();
    let looking = ctx.looking();
    let nearest = ctx.ordered_by_nearest()[0];
    let face = ctx.face;
    let mut state = block;
    if data.reg.has_property(block, "waterlogged") {
        state = set(data, state, "waterlogged", bool_text(water));
    }
    // Блок того же рода на месте: растет стопка.
    if same_block(data, replaced, block) {
        for property in [
            "layers",
            "candles",
            "pickles",
            "eggs",
            "flower_amount",
            "segment_amount",
        ] {
            if let Some(n) = get(data, replaced, property).and_then(|v| v.parse::<u8>().ok()) {
                return Some(set(data, replaced, property, &(n + 1).to_string()));
            }
        }
    }
    let toward = |s: StateId, d: Pos| set(data, s, "facing", face_name(d));
    let horizontals = || looking.into_iter().filter(|d| d.1 == 0);
    let below = offset(pos, DOWN);
    let kind = kind(data, block);
    match kind {
        "rotated_pillar"
        | "hay"
        | "chain"
        | "weathering_copper_chain"
        | "infested_rotated_pillar"
        | "creaking_heart" => {
            let axis = if face.0 != 0 {
                "x"
            } else if face.1 != 0 {
                "y"
            } else {
                "z"
            };
            state = set(data, state, "axis", axis);
            if kind == "creaking_heart" {
                state = creaking_state(data, view, pos, state);
            }
        }
        "furnace"
        | "blast_furnace"
        | "smoker"
        | "beehive"
        | "jack_o_lantern"
        | "chiseled_book_shelf"
        | "copper_golem_statue"
        | "weathering_copper_golem_statue"
        | "comparator"
        | "repeater"
        | "end_portal_frame"
        | "ender_chest"
        | "glazed_terracotta"
        | "lectern"
        | "loom"
        | "shelf"
        | "stonecutter"
        | "vault"
        | "dried_ghast"
        | "flower_bed"
        | "leaf_litter" => state = toward(state, opposite(horizontal)),
        "calibrated_sculk_sensor" | "decorated_pot" => state = toward(state, horizontal),
        "campfire" => {
            state = toward(state, horizontal);
            state = set(data, state, "lit", bool_text(!water));
            let hay = data.reg.name(at(view, below)) == "minecraft:hay_block";
            state = set(data, state, "signal_fire", bool_text(hay));
        }
        "big_dripleaf" => {
            let under = at(view, below);
            let grown = matches!(
                self::kind(data, under),
                "big_dripleaf" | "big_dripleaf_stem"
            );
            let dir = if grown {
                facing(data, under)
            } else {
                opposite(horizontal)
            };
            state = toward(state, dir);
        }
        "anvil" => state = toward(state, clockwise(horizontal)),
        "barrel" | "command" | "dispenser" | "dropper" | "piston_base" => {
            state = toward(state, opposite(nearest));
        }
        "observer" => state = toward(state, nearest),
        "amethyst_cluster" | "shulker_box" | "lightning_rod" | "weathering_lightning_rod" => {
            state = toward(state, face);
        }
        "end_rod" => {
            let behind = at(view, offset(pos, opposite(face)));
            let rod = same_block(data, behind, block) && facing(data, behind) == face;
            state = toward(state, if rod { opposite(face) } else { face });
        }
        "hopper" => {
            let dir = opposite(face);
            state = toward(state, if dir.1 != 0 { DOWN } else { dir });
        }
        "banner" | "standing_sign" => {
            let segment = Context::segment(ctx.yaw + 180.0).to_string();
            state = set(data, state, "rotation", &segment);
        }
        "skull" | "player_head" | "wither_skull" => {
            let segment = Context::segment(ctx.yaw).to_string();
            state = set(data, state, "rotation", &segment);
        }
        "ceiling_hanging_sign" => state = hanging_sign(data, view, state, ctx),
        "wall_hanging_sign" => {
            // Вдоль оси грани, по которой щелкнули, табличка не встает.
            let side = horizontals().find(|&d| {
                (face.1 != 0 || !same_axis(d, face))
                    && wall_hanging_holds(data, view, pos, opposite(d))
            })?;
            state = toward(state, opposite(side));
        }
        "wall_skull" | "player_wall_head" | "wither_wall_skull" | "piglinwallskull" => {
            let side = horizontals()
                .find(|&d| !replaceable(data, at(view, offset(pos, d)), block, ctx, false))?;
            state = toward(state, opposite(side));
        }
        "wall_torch"
        | "redstone_wall_torch"
        | "wall_sign"
        | "wall_banner"
        | "ladder"
        | "trip_wire_hook"
        | "base_coral_wall_fan"
        | "coral_wall_fan" => {
            if kind == "ladder" && !ctx.replacing {
                let behind = at(view, offset(pos, opposite(face)));
                if same_block(data, behind, block) && facing(data, behind) == face {
                    return None;
                }
            }
            let coral = matches!(kind, "base_coral_wall_fan" | "coral_wall_fan");
            let side = horizontals().find(|&d| {
                let candidate = toward(state, opposite(d));
                if coral {
                    sturdy(data, view, offset(pos, d), opposite(d))
                } else {
                    survives(data, view, candidate, pos)
                }
            })?;
            state = toward(state, opposite(side));
        }
        "cocoa" => {
            let side = horizontals().find(|&d| survives(data, view, toward(state, d), pos))?;
            state = toward(state, side);
        }
        "lantern" | "weathering_lantern" => {
            state = looking
                .into_iter()
                .filter(|d| d.1 != 0)
                .map(|d| set(data, state, "hanging", bool_text(d == UP)))
                .find(|&s| survives(data, view, s, pos))?;
        }
        "lever" | "button" | "grindstone" => {
            state = looking
                .into_iter()
                .map(|d| {
                    if d.1 != 0 {
                        let side = if d == UP { "ceiling" } else { "floor" };
                        toward(set(data, state, "face", side), horizontal)
                    } else {
                        toward(set(data, state, "face", "wall"), opposite(d))
                    }
                })
                .find(|&s| survives(data, view, s, pos))?;
        }
        "bell" => state = bell(data, view, state, ctx)?,
        "stair" | "weathering_copper_stair" => {
            state = toward(state, horizontal);
            state = set(data, state, "half", half(ctx.bottom_half()));
            state = new_shape(view, state, pos, NORTH, offset(pos, NORTH), data.air);
        }
        "slab" | "weathering_copper_slab" => {
            if same_block(data, replaced, block) {
                let double = set(data, replaced, "type", "double");
                return Some(set(data, double, "waterlogged", "false"));
            }
            state = set(data, state, "type", half(ctx.bottom_half()));
        }
        "trapdoor" | "weathering_copper_trapdoor" => {
            if !ctx.replacing && face.1 == 0 {
                state = toward(state, face);
                state = set(data, state, "half", half(ctx.hit[1] <= 0.5));
            } else {
                state = toward(state, opposite(horizontal));
                state = set(data, state, "half", half(face == UP));
            }
        }
        "door" | "weathering_copper_door" => {
            if !replaceable(data, at(view, offset(pos, UP)), block, ctx, false) {
                return None;
            }
            state = toward(state, horizontal);
            state = set(data, state, "hinge", hinge(data, view, ctx, horizontal));
            state = set(data, state, "half", "lower");
        }
        "double_plant" | "tall_flower" | "tall_seagrass" | "small_dripleaf" => {
            if !replaceable(data, at(view, offset(pos, UP)), block, ctx, false) {
                return None;
            }
            if kind == "small_dripleaf" {
                state = toward(state, opposite(horizontal));
            }
            if kind == "tall_seagrass" && !water {
                return None;
            }
        }
        "bed" => {
            let head = at(view, offset(pos, horizontal));
            if !replaceable(data, head, block, ctx, false) {
                return None;
            }
            state = toward(state, horizontal);
        }
        "fence" | "wall" | "iron_bars" | "stained_glass_pane" | "weathering_copper_bar" => {
            for d in [NORTH, EAST, SOUTH, WEST] {
                let next = offset(pos, d);
                let neighbour = at(view, next);
                state = new_shape(view, state, pos, d, next, neighbour);
            }
        }
        "fence_gate" => {
            state = toward(state, horizontal);
            let wall = |d: Pos| self::kind(data, at(view, offset(pos, d))) == "wall";
            let inside = wall(clockwise(horizontal)) || wall(counter_clockwise(horizontal));
            state = set(data, state, "in_wall", bool_text(inside));
        }
        "chest" | "trapped_chest" => {
            let (dir, kind) = chest(data, view, block, ctx);
            state = set(data, toward(state, dir), "type", kind);
        }
        "copper_chest" | "weathering_copper_chest" => {
            let (dir, kind) = chest(data, view, block, ctx);
            state = set(data, toward(state, dir), "type", kind);
            state = least_oxidized(data, view, state, pos);
        }
        "tinted_particle_leaves" | "untinted_particle_leaves" | "mangrove_leaves" => {
            state = set(data, state, "persistent", "true");
            let distance = DIRECTIONS
                .into_iter()
                .map(|d| leaf_distance(data, at(view, offset(pos, d))) + 1)
                .fold(7, u8::min);
            state = set(data, state, "distance", &distance.to_string());
        }
        "grass" | "snowy_dirt" | "mycelium" => {
            let snow = tagged(data, "minecraft:snow", at(view, offset(pos, UP)));
            state = set(data, state, "snowy", bool_text(snow));
        }
        "huge_mushroom" => {
            for d in DIRECTIONS {
                let same = same_block(data, at(view, offset(pos, d)), block);
                state = set(data, state, face_name(d), bool_text(!same));
            }
        }
        "rail" | "powered_rail" | "detector_rail" => {
            let shape = if horizontal.0 != 0 {
                "east_west"
            } else {
                "north_south"
            };
            state = set(data, state, "shape", shape);
        }
        "redstone_wire" => state = wire::placement_state(data, view, state, pos),
        "redstone_lamp" => {
            let lit = signal::has_neighbor_signal(data, view, pos);
            state = set(data, state, "lit", bool_text(lit));
        }
        "tripwire" => {
            for d in [NORTH, EAST, SOUTH, WEST] {
                let joined = wire_connects(data, at(view, offset(pos, d)), d);
                state = set(data, state, face_name(d), bool_text(joined));
            }
        }
        "vine" => {
            let vine = same_block(data, replaced, block);
            let base = if vine { replaced } else { block };
            let free =
                |d: Pos| d != DOWN && !(vine && get(data, base, face_name(d)) == Some("true"));
            let found = looking
                .into_iter()
                .find(|&d| free(d) && vine_holds(data, view, pos, d));
            return match found {
                Some(d) => Some(set(data, base, face_name(d), "true")),
                None => vine.then_some(base),
            };
        }
        "glow_lichen" | "multiface" | "sculk_vein" => {
            let grown = same_block(data, replaced, block);
            let base = if grown { replaced } else { state };
            let found = looking.into_iter().find(|&d| {
                !(grown && get(data, base, face_name(d)) == Some("true"))
                    && multiface_holds(data, view, pos, d)
            })?;
            return Some(set(data, base, face_name(found), "true"));
        }
        "seagrass" => {
            let full = data.has(replaced, flag::WATER) && data.has(replaced, flag::FLUID_FULL);
            if !full {
                return None;
            }
        }
        "bamboo_stalk" => {
            let under = at(view, below);
            if data.has(replaced, flag::FLUID) || !tagged(data, "minecraft:supports_bamboo", under)
            {
                return None;
            }
            let age = |s: StateId| get(data, s, "age").unwrap_or("0");
            match self::kind(data, under) {
                "bamboo_sapling" => {}
                "bamboo_stalk" => {
                    let grown = if age(under) == "0" { "0" } else { "1" };
                    state = set(data, state, "age", grown);
                }
                _ => {
                    let over = at(view, offset(pos, UP));
                    if self::kind(data, over) == "bamboo_stalk" {
                        state = set(data, state, "age", age(over));
                    } else {
                        state = data.reg.default_state("minecraft:bamboo_sapling")?;
                    }
                }
            }
        }
        "concrete_powder" => {
            if data.has(replaced, flag::WATER) || touches_water(data, view, pos) {
                let hard = data.reg.name(block).trim_end_matches("_powder");
                state = data.reg.default_state(hard)?;
            }
        }
        // Ниже по растущей стороне свое растение: ставится тело, иначе верхушка случайного
        // возраста.
        "kelp" | "weeping_vines" | "twisting_vines" | "cave_vines" => {
            let full = data.has(replaced, flag::WATER) && data.has(replaced, flag::FLUID_FULL);
            if kind == "kelp" && !full {
                return None;
            }
            let ahead = at(view, offset(pos, growth(data, block)));
            if family(data, block, ahead) {
                let name = data.reg.name(block);
                state = data.reg.default_state(&format!("{name}_plant"))?;
            } else {
                let age = random.next_int_bounded(25).to_string();
                state = set(data, state, "age", &age);
            }
        }
        "dirt_path" | "farmland" => {
            if !survives(data, view, block, pos) {
                state = data.reg.default_state("minecraft:dirt")?;
            }
        }
        "mangrove_propagule" => state = set(data, state, "age", "4"),
        "mossy_carpet" => state = mossy_updated_state(view, state, pos, true),
        "chorus_plant" => state = chorus_connections(data, view, pos, state),
        "note" => state = tuned(data, view, state, pos),
        "potent_sulfur" => {
            state = tree_shape::new_shape(view, state, pos, DOWN, below, at(view, below));
        }
        "pointed_dripstone" | "sulfur_spike" => state = speleothem(data, view, state, ctx)?,
        "crafter" => {
            let front = opposite(nearest);
            let top = match front {
                DOWN => opposite(horizontal),
                UP => horizontal,
                _ => UP,
            };
            let orientation = format!("{}_{}", face_name(front), face_name(top));
            state = set(data, state, "orientation", &orientation);
            let powered = signal::has_neighbor_signal(data, view, pos);
            state = set(data, state, "triggered", bool_text(powered));
        }
        _ => {}
    }
    if matches!(
        kind,
        "skull"
            | "wall_skull"
            | "player_head"
            | "player_wall_head"
            | "wither_skull"
            | "wither_wall_skull"
            | "piglinwallskull"
            | "shelf"
    ) {
        let powered = signal::has_neighbor_signal(data, view, pos);
        state = set(data, state, "powered", bool_text(powered));
    }
    if kind == "repeater" {
        let locked = redstone::repeater_locked(data, view, pos, state);
        state = set(data, state, "locked", bool_text(locked));
    }
    if matches!(
        kind,
        "trapdoor"
            | "weathering_copper_trapdoor"
            | "door"
            | "weathering_copper_door"
            | "fence_gate"
    ) {
        // запитанные дверь, люк и калитка ставятся открытыми
        let other = matches!(kind, "door" | "weathering_copper_door").then(|| offset(pos, UP));
        if signal::has_neighbor_signal(data, view, pos)
            || other.is_some_and(|p| signal::has_neighbor_signal(data, view, p))
        {
            state = set(data, state, "open", "true");
            state = set(data, state, "powered", "true");
        }
    }
    Some(state)
}
