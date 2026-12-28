//! Что молния делает с блоками (`LightningBolt`): поджигает, заряжает громоотвод и снимает
//! окисел с меди.

use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{BlockData, BlockView};
use column_worldgen::random::Random;

use super::update::{notify, replace, schedule, survives};
use super::{Pos, at, facing, fire, kind, offset, opposite, set, tool};

/// `spawnFire`: огонь в клетке удара и еще `extra` попыток вокруг нее.
pub fn strike_fire(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    extra: i32,
    random: &mut impl Random,
) -> u32 {
    if !view.fire_spreads(pos) {
        return 0;
    }
    let mut lit = u32::from(kindle(data, view, pos, random));
    for _ in 0..extra {
        let near = scattered(pos, random);
        lit += u32::from(kindle(data, view, near, random));
    }
    lit
}

fn scattered((x, y, z): Pos, random: &mut impl Random) -> Pos {
    let mut step = |v: i32| v + random.next_int_bounded(3) - 1;
    (step(x), step(y), step(z))
}

/// `TargetBlock.updateRedstoneOutput`: сигнал держится `delay` тиков; горящая мишень на новые
/// попадания не отвечает.
pub fn hit_target(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    strength: u8,
    delay: i32,
    random: &mut impl Random,
) {
    let state = at(view, pos);
    if super::get(data, state, "power") != Some("0") {
        return;
    }
    let lit = set(data, state, "power", &strength.to_string());
    replace(data, view, pos, lit, random);
    schedule(data, view, lit, pos, delay);
}

/// `true`, если огонь встал.
fn kindle(data: &BlockData, view: &mut impl BlockView, pos: Pos, random: &mut impl Random) -> bool {
    if !data.is_air_state(at(view, pos)) {
        return false;
    }
    let state = fire::state_for(data, view, pos);
    let lit = survives(data, view, state, pos);
    if lit {
        replace(data, view, pos, state, random);
    }
    lit
}

/// `powerLightningRod` и `clearCopperOnLightningStrike` для блока под молнией.
pub fn strike_block(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) {
    let state = at(view, pos);
    if matches!(
        kind(data, state),
        "lightning_rod" | "weathering_lightning_rod"
    ) {
        let on = set(data, state, "powered", "true");
        replace(data, view, pos, on, random);
        let behind = offset(pos, opposite(facing(data, state)));
        notify(data, view, behind, on, random);
        schedule(data, view, on, pos, 8);
        view.level_event(pos, 3002, -1);
    }
    clear_copper(data, view, pos, random);
}

fn weathers(data: &BlockData, state: StateId) -> bool {
    data.weathering(data.reg.block_index_of(state)).is_some()
}

/// То же состояние на ступень менее окисленного блока.
fn cleaner(data: &BlockData, state: StateId) -> Option<StateId> {
    let name = data.reg.name(state).strip_prefix("minecraft:")?;
    let block = data
        .reg
        .block_index(&format!("minecraft:{}", tool::scraped(name)?))?;
    Some(data.reg.with_properties_of(block, state))
}

fn clear_copper(
    data: &BlockData,
    view: &mut impl BlockView,
    struck: Pos,
    random: &mut impl Random,
) {
    let mut state = at(view, struck);
    let waxed = data
        .reg
        .name(state)
        .strip_prefix("minecraft:waxed_")
        .is_some();
    let open = weathers(data, state);
    if !open && !waxed {
        return;
    }
    if open {
        while let Some(older) = cleaner(data, state) {
            state = older;
        }
        replace(data, view, struck, state, random);
    }
    // несколько случайных прогулок снимают по ступени с меди вокруг
    for _ in 0..random.next_int_bounded(3) + 3 {
        let mut here = struck;
        for _ in 0..random.next_int_bounded(8) + 1 {
            let Some(next) = clean_step(data, view, here, random) else {
                break;
            };
            here = next;
        }
    }
}

fn clean_step(
    data: &BlockData,
    view: &mut impl BlockView,
    from: Pos,
    random: &mut impl Random,
) -> Option<Pos> {
    for _ in 0..10 {
        let candidate = scattered(from, random);
        let state = at(view, candidate);
        if weathers(data, state) {
            if let Some(older) = cleaner(data, state) {
                replace(data, view, candidate, older, random);
            }
            view.level_event(candidate, 3002, -1);
            return Some(candidate);
        }
    }
    None
}
