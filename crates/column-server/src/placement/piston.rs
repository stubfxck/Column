//! Поршни: взвод по сигналу, что и как поршень сдвигает, едущие блоки и головка
//! (`PistonBaseBlock`, `PistonStructureResolver`, `PistonMovingBlockEntity`, `PistonHeadBlock`).

use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{BlockData, BlockView, Moving, Sound, flag};

use super::redstone::BLOCKS;
use super::signal::{self, Wires};
use super::update::{
    CLIENTS, KNOWN_SHAPE, MOVING, NEIGHBORS, UPDATE_ORDER, after_removal, crumble, indirect_shapes,
    notify, notify_one, set_flags, shape_around, updated,
};
use super::{
    DIRECTIONS, DOWN, Pos, Random, UP, at, emptied, facing, get, kind, offset, opposite,
    same_block, set,
};

/// `UPDATE_INVISIBLE`: клиенту изменение не шлется, он сдвигает блоки сам по событию.
const INVISIBLE: u16 = 4;
/// `UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS`.
const SKIP_ENTITY: u16 = 256;

/// Звук поршня: высота тона берется из случайных чисел мира.
fn voice(view: &mut impl BlockView, pos: Pos, action: &str, spread: f32, random: &mut impl Random) {
    let pitch = random.next_float() * spread + 0.6;
    view.sound(Sound {
        pos,
        source: BLOCKS,
        name: format!("minecraft:block.piston.{action}"),
        volume: 0.5,
        pitch,
        own: false,
    });
}

/// Больше стольких блоков поршень не двигает.
const MAX_PUSHED: usize = 12;

const EXTEND: u8 = 0;
const CONTRACT: u8 = 1;
const DROP: u8 = 2;

fn index(dir: Pos) -> u8 {
    DIRECTIONS.iter().position(|&d| d == dir).unwrap_or(0) as u8
}

fn along(pos: Pos, dir: Pos, steps: i32) -> Pos {
    offset(pos, (dir.0 * steps, dir.1 * steps, dir.2 * steps))
}

fn extended(data: &BlockData, state: StateId) -> bool {
    get(data, state, "extended") == Some("true")
}

fn is_base(data: &BlockData, state: StateId) -> bool {
    kind(data, state) == "piston_base"
}

/// Значения `PushReaction` из таблицы флагов.
#[derive(Clone, Copy, PartialEq)]
enum Reaction {
    Normal,
    Destroy,
    Block,
    PushOnly,
}

fn reaction(data: &BlockData, state: StateId) -> Reaction {
    match (data.flags(state) >> flag::PUSH_SHIFT) & 3 {
        1 => Reaction::Destroy,
        2 => Reaction::Block,
        3 => Reaction::PushOnly,
        _ => Reaction::Normal,
    }
}

/// `isPushable`: можно ли сдвинуть блок в сторону `dir`, толкая его по направлению `connection`.
fn pushable(
    data: &BlockData,
    view: &impl BlockView,
    state: StateId,
    pos: Pos,
    dir: Pos,
    destroys: bool,
    connection: Pos,
) -> bool {
    let (bottom, top) = view.height_range();
    if pos.1 < bottom || pos.1 > top {
        return false;
    }
    if data.is_air_state(state) {
        return true;
    }
    let fixed = [
        "minecraft:obsidian",
        "minecraft:crying_obsidian",
        "minecraft:respawn_anchor",
        "minecraft:reinforced_deepslate",
    ];
    if fixed.contains(&data.reg.name(state)) {
        return false;
    }
    if dir == DOWN && pos.1 == bottom || dir == UP && pos.1 == top {
        return false;
    }
    if !is_base(data, state) {
        if data.has(state, flag::UNBREAKABLE) {
            return false;
        }
        match reaction(data, state) {
            Reaction::Block => return false,
            Reaction::Destroy => return destroys,
            Reaction::PushOnly => return dir == connection,
            Reaction::Normal => {}
        }
    } else if extended(data, state) {
        return false;
    }
    !data.has(state, flag::BLOCK_ENTITY)
}

fn sticky_block(data: &BlockData, state: StateId) -> bool {
    matches!(
        data.reg.name(state),
        "minecraft:slime_block" | "minecraft:honey_block"
    )
}

/// Слизь и мед друг к другу не липнут.
fn sticks(data: &BlockData, a: StateId, b: StateId) -> bool {
    let (first, second) = (sticky_block(data, a), sticky_block(data, b));
    if first && second && !same_block(data, a, b) {
        return false;
    }
    first || second
}

/// Что поршень сдвинет и что сломает.
struct Plan<'a, V: BlockView> {
    data: &'a BlockData,
    view: &'a V,
    piston: Pos,
    /// Куда едут блоки.
    toward: Pos,
    push: Vec<Pos>,
    destroy: Vec<Pos>,
}

impl<V: BlockView> Plan<'_, V> {
    fn resolve(
        data: &BlockData,
        view: &V,
        piston: Pos,
        dir: Pos,
        extending: bool,
    ) -> Option<(Vec<Pos>, Vec<Pos>)> {
        let (toward, start) = if extending {
            (dir, along(piston, dir, 1))
        } else {
            (opposite(dir), along(piston, dir, 2))
        };
        let mut plan = Plan {
            data,
            view,
            piston,
            toward,
            push: Vec::new(),
            destroy: Vec::new(),
        };
        let first = at(view, start);
        if !pushable(data, view, first, start, toward, false, dir) {
            if !extending || reaction(data, first) != Reaction::Destroy {
                return None;
            }
            plan.destroy.push(start);
        } else {
            if !plan.line(start, toward) {
                return None;
            }
            let mut i = 0;
            while i < plan.push.len() {
                let cell = plan.push[i];
                if sticky_block(data, at(view, cell)) && !plan.branches(cell) {
                    return None;
                }
                i += 1;
            }
        }
        Some((plan.push, plan.destroy))
    }

    /// `addBlockLine`: ряд блоков от `start` по ходу движения вместе с прицепленными сзади.
    fn line(&mut self, start: Pos, connection: Pos) -> bool {
        let (data, view, toward) = (self.data, self.view, self.toward);
        let mut state = at(view, start);
        if data.is_air_state(state)
            || !pushable(data, view, state, start, toward, false, connection)
            || start == self.piston
            || self.push.contains(&start)
        {
            return true;
        }
        let mut count = 1;
        if count + self.push.len() > MAX_PUSHED {
            return false;
        }
        while sticky_block(data, state) {
            let back = along(start, toward, -(count as i32));
            let previous = state;
            state = at(view, back);
            if data.is_air_state(state)
                || !sticks(data, previous, state)
                || !pushable(data, view, state, back, toward, false, opposite(toward))
                || back == self.piston
            {
                break;
            }
            count += 1;
            if count + self.push.len() > MAX_PUSHED {
                return false;
            }
        }
        for i in (0..count).rev() {
            self.push.push(along(start, toward, -(i as i32)));
        }
        // `added`: сколько блоков в конце списка добавил этот ряд
        for (i, added) in (1..).zip(count..) {
            let next = along(start, toward, i);
            if let Some(hit) = self.push.iter().position(|&p| p == next) {
                self.reorder(added, hit);
                for j in 0..=hit + added {
                    let Some(&cell) = self.push.get(j) else {
                        break;
                    };
                    if sticky_block(data, at(view, cell)) && !self.branches(cell) {
                        return false;
                    }
                }
                return true;
            }
            let state = at(view, next);
            if data.is_air_state(state) {
                return true;
            }
            if !pushable(data, view, state, next, toward, true, toward) || next == self.piston {
                return false;
            }
            if reaction(data, state) == Reaction::Destroy {
                self.destroy.push(next);
                return true;
            }
            if self.push.len() >= MAX_PUSHED {
                return false;
            }
            self.push.push(next);
        }
        true
    }

    /// Новый ряд уперся в уже взятый блок: ряд встает перед этим блоком.
    fn reorder(&mut self, added: usize, hit: usize) {
        let last = self.push.split_off(self.push.len() - added);
        let middle = self.push.split_off(hit);
        self.push.extend(last);
        self.push.extend(middle);
    }

    /// Соседи, прилипшие сбоку к слизи или меду.
    fn branches(&mut self, from: Pos) -> bool {
        let state = at(self.view, from);
        for d in DIRECTIONS {
            if d == self.toward || d == opposite(self.toward) {
                continue;
            }
            let side = offset(from, d);
            if sticks(self.data, at(self.view, side), state) && !self.line(side, d) {
                return false;
            }
        }
        true
    }
}

/// `getNeighborSignal`: сигнал со всех сторон, кроме лицевой, и со сторон клетки выше.
fn powered(data: &BlockData, view: &impl BlockView, pos: Pos, front: Pos) -> bool {
    let gives = |cell: Pos, dir: Pos| signal::signal(data, view, cell, dir, Wires::Live) > 0;
    let above = offset(pos, UP);
    DIRECTIONS
        .iter()
        .any(|&d| d != front && gives(offset(pos, d), d))
        || gives(pos, DOWN)
        || DIRECTIONS
            .iter()
            .any(|&d| d != DOWN && gives(offset(above, d), d))
}

/// `checkIfExtend`: ставит событие выдвижения или втягивания.
pub(super) fn check(data: &BlockData, view: &mut impl BlockView, pos: Pos, state: StateId) {
    let dir = facing(data, state);
    let signal = powered(data, view, pos, dir);
    if signal && !extended(data, state) {
        if Plan::resolve(data, view, pos, dir, true).is_some() {
            view.block_event(pos, EXTEND, index(dir));
        }
    } else if !signal && extended(data, state) {
        let far = along(pos, dir, 2);
        let there = at(view, far);
        // головка еще не доехала: толкаемый блок остается на месте
        let early = kind(data, there) == "moving_piston"
            && facing(data, there) == dir
            && view.moving(far.0, far.1, far.2).is_some_and(|m| {
                m.extending
                    && (m.previous < 0.5 || view.game_time() == m.ticked || view.handling_tick())
            });
        view.block_event(pos, if early { DROP } else { CONTRACT }, index(dir));
    }
}

/// Едущий блок в сторону `dir`.
fn moving_state(data: &BlockData, dir: Pos, sticky: bool) -> StateId {
    let base = data
        .reg
        .default_state("minecraft:moving_piston")
        .unwrap_or(data.air);
    let turned = set(data, base, "facing", super::face_name(dir));
    set(
        data,
        turned,
        "type",
        if sticky { "sticky" } else { "normal" },
    )
}

fn start_moving(
    view: &mut impl BlockView,
    pos: Pos,
    state: StateId,
    dir: Pos,
    extending: bool,
    source: bool,
) {
    let moving = Moving {
        state,
        facing: index(dir),
        progress: 0.0,
        previous: 0.0,
        extending,
        source,
        ticked: 0,
        number: 0,
    };
    view.set_moving(pos.0, pos.1, pos.2, Some(moving));
}

/// `triggerEvent`: выдвигает или втягивает поршень. Ложь, если ничего не произошло.
pub(super) fn trigger(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    action: u8,
    value: u8,
    random: &mut impl Random,
) -> bool {
    let state = at(view, pos);
    let dir = facing(data, state);
    let sticky = data.reg.name(state) == "minecraft:sticky_piston";
    let out = set(data, state, "extended", "true");
    let signal = powered(data, view, pos, dir);
    if signal && (action == CONTRACT || action == DROP) {
        set_flags(data, view, pos, out, CLIENTS, random);
        return false;
    }
    if !signal && action == EXTEND {
        return false;
    }
    if action == EXTEND {
        if !shift(data, view, pos, dir, true, sticky, random) {
            return false;
        }
        set_flags(data, view, pos, out, NEIGHBORS | CLIENTS | MOVING, random);
        voice(view, pos, "extend", 0.25, random);
        return true;
    }
    let head = offset(pos, dir);
    finish(data, view, head, random);
    let gone = moving_state(data, dir, sticky);
    set_flags(
        data,
        view,
        pos,
        gone,
        KNOWN_SHAPE | INVISIBLE | SKIP_ENTITY,
        random,
    );
    let turned = DIRECTIONS[usize::from(value & 7).min(5)];
    let base = data.reg.block_of(state).default_state;
    let base = set(data, base, "facing", super::face_name(turned));
    start_moving(view, pos, base, dir, false, true);
    notify(data, view, pos, gone, random);
    shape_around(data, view, pos, gone, CLIENTS, random);
    if sticky {
        let far = along(pos, dir, 2);
        let there = at(view, far);
        // блок, что сам еще выдвигался, доезжает на месте
        let arriving = kind(data, there) == "moving_piston"
            && facing(data, there) == dir
            && view
                .moving(far.0, far.1, far.2)
                .is_some_and(|m| m.facing == index(dir) && m.extending);
        if arriving {
            finish(data, view, far, random);
        } else if action == CONTRACT
            && !data.is_air_state(there)
            && pushable(data, view, there, far, opposite(dir), false, dir)
            && (reaction(data, there) == Reaction::Normal || is_base(data, there))
        {
            shift(data, view, pos, dir, false, sticky, random);
        } else {
            remove(data, view, head, random);
        }
    } else {
        remove(data, view, head, random);
    }
    voice(view, pos, "contract", 0.15, random);
    true
}

/// `Level.removeBlock`.
fn remove(data: &BlockData, view: &mut impl BlockView, pos: Pos, random: &mut impl Random) {
    let left = emptied(data, at(view, pos));
    set_flags(data, view, pos, left, NEIGHBORS | CLIENTS, random);
}

/// Порядок обхода `HashMap<BlockPos, _>` ванили: по корзинам таблицы из 16 мест.
fn bucket(pos: Pos) -> u32 {
    let hash = (pos.1.wrapping_add(pos.2.wrapping_mul(31)))
        .wrapping_mul(31)
        .wrapping_add(pos.0) as u32;
    (hash ^ (hash >> 16)) & 15
}

/// `moveBlocks`: заменяет сдвигаемые блоки едущими.
fn shift(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    dir: Pos,
    extending: bool,
    sticky: bool,
    random: &mut impl Random,
) -> bool {
    let arm = offset(pos, dir);
    if !extending && kind(data, at(view, arm)) == "piston_head" {
        let flags = KNOWN_SHAPE | INVISIBLE | SKIP_ENTITY;
        set_flags(data, view, arm, data.air, flags, random);
    }
    let Some((push, destroy)) = Plan::resolve(data, view, pos, dir, extending) else {
        return false;
    };
    let carried: Vec<StateId> = push.iter().map(|&p| at(view, p)).collect();
    // клетки, откуда блоки уедут и куда никто не приедет
    let mut left: Vec<(Pos, StateId)> = push.iter().copied().zip(carried.clone()).collect();
    let toward = if extending { dir } else { opposite(dir) };
    let mut broken = Vec::with_capacity(destroy.len());
    for &cell in destroy.iter().rev() {
        let state = at(view, cell);
        view.drop_resources(cell, state);
        set_flags(data, view, cell, data.air, KNOWN_SHAPE | CLIENTS, random);
        broken.push(state);
    }
    let mut moved = Vec::with_capacity(push.len());
    for i in (0..push.len()).rev() {
        let from = at(view, push[i]);
        let to = offset(push[i], toward);
        left.retain(|&(p, _)| p != to);
        let ghost = moving_state(data, dir, false);
        let flags = SKIP_ENTITY | MOVING | INVISIBLE;
        set_flags(data, view, to, ghost, flags, random);
        start_moving(view, to, carried[i], dir, extending, false);
        moved.push(from);
    }
    let head = data
        .reg
        .default_state("minecraft:piston_head")
        .unwrap_or(data.air);
    let head = set(data, head, "facing", super::face_name(dir));
    if extending {
        let head = set(data, head, "type", if sticky { "sticky" } else { "normal" });
        let ghost = moving_state(data, dir, sticky);
        left.retain(|&(p, _)| p != arm);
        let flags = SKIP_ENTITY | MOVING | INVISIBLE;
        set_flags(data, view, arm, ghost, flags, random);
        start_moving(view, arm, head, dir, true, true);
    }
    left.sort_by_key(|&(p, _)| bucket(p));
    for &(cell, _) in &left {
        let flags = MOVING | KNOWN_SHAPE | CLIENTS;
        set_flags(data, view, cell, data.air, flags, random);
    }
    for &(cell, old) in &left {
        indirect_shapes(data, view, cell, old, CLIENTS, random);
        shape_around(data, view, cell, data.air, CLIENTS, random);
    }
    for (&cell, &state) in destroy.iter().rev().zip(&broken) {
        after_removal(data, view, cell, state, data.air, random);
        indirect_shapes(data, view, cell, state, CLIENTS, random);
        notify(data, view, cell, state, random);
    }
    for (&cell, &state) in push.iter().rev().zip(&moved) {
        notify(data, view, cell, state, random);
    }
    if extending {
        notify(data, view, arm, head, random);
    }
    true
}

/// `Block.updateFromNeighbourShapes`.
fn reshaped(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    mut state: StateId,
    random: &mut impl Random,
) -> StateId {
    for d in UPDATE_ORDER {
        let there = at(view, offset(pos, d));
        state = updated(data, view, state, pos, d, there, random);
    }
    state
}

/// `finalTick`: едущий блок доезжает сразу.
fn finish(data: &BlockData, view: &mut impl BlockView, pos: Pos, random: &mut impl Random) {
    let Some(moving) = view.moving(pos.0, pos.1, pos.2) else {
        return;
    };
    if moving.previous >= 1.0 {
        return;
    }
    view.set_moving(pos.0, pos.1, pos.2, None);
    if kind(data, at(view, pos)) != "moving_piston" {
        return;
    }
    let state = if moving.source {
        data.air
    } else {
        reshaped(data, view, pos, moving.state, random)
    };
    set_flags(data, view, pos, state, NEIGHBORS | CLIENTS, random);
    notify_one(data, view, pos, state, random);
}

/// Шаг едущего блока (`PistonMovingBlockEntity.tick`).
pub(super) fn step(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    random: &mut impl Random,
) {
    let Some(mut moving) = view.moving(pos.0, pos.1, pos.2) else {
        return;
    };
    if kind(data, at(view, pos)) != "moving_piston" {
        view.set_moving(pos.0, pos.1, pos.2, None);
        return;
    }
    moving.ticked = view.game_time();
    moving.previous = moving.progress;
    if moving.previous < 1.0 {
        moving.progress = (moving.progress + 0.5).min(1.0);
        view.set_moving(pos.0, pos.1, pos.2, Some(moving));
        return;
    }
    view.set_moving(pos.0, pos.1, pos.2, None);
    let mut state = reshaped(data, view, pos, moving.state, random);
    if data.is_air_state(state) {
        // на месте блоку не удержаться: он встает и тут же разрушается
        let flags = SKIP_ENTITY | MOVING | INVISIBLE | KNOWN_SHAPE;
        set_flags(data, view, pos, moving.state, flags, random);
        destroy(data, view, pos, random);
    } else {
        if get(data, state, "waterlogged") == Some("true") {
            state = set(data, state, "waterlogged", "false");
        }
        set_flags(data, view, pos, state, NEIGHBORS | CLIENTS | MOVING, random);
        notify_one(data, view, pos, state, random);
    }
}

/// `Level.destroyBlock` с добычей.
fn destroy(data: &BlockData, view: &mut impl BlockView, pos: Pos, random: &mut impl Random) {
    let state = at(view, pos);
    if data.is_air_state(state) {
        return;
    }
    crumble(data, view, pos, state);
    view.drop_resources(pos, state);
    remove(data, view, pos, random);
}

/// Подходит ли основание головке (`isFittingBase`).
fn fits(data: &BlockData, head: StateId, base: StateId) -> bool {
    let name = if get(data, head, "type") == Some("sticky") {
        "minecraft:sticky_piston"
    } else {
        "minecraft:piston"
    };
    data.reg.name(base) == name && extended(data, base) && facing(data, base) == facing(data, head)
}

/// `PistonHeadBlock.canSurvive`.
pub(super) fn head_survives(
    data: &BlockData,
    view: &impl BlockView,
    head: StateId,
    pos: Pos,
) -> bool {
    let base = at(view, offset(pos, opposite(facing(data, head))));
    fits(data, head, base)
        || kind(data, base) == "moving_piston" && facing(data, base) == facing(data, head)
}

/// Основание головки в `pos`, если на месте именно головка и основание ей подходит.
pub(super) fn base_of(
    data: &BlockData,
    view: &impl BlockView,
    pos: Pos,
    head: StateId,
) -> Option<Pos> {
    if kind(data, head) != "piston_head" {
        return None;
    }
    let base = offset(pos, opposite(facing(data, head)));
    fits(data, head, at(view, base)).then_some(base)
}

/// Убранная головка разрушает свое основание.
pub(super) fn head_removed(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    head: StateId,
    random: &mut impl Random,
) {
    if let Some(base) = base_of(data, view, pos, head) {
        destroy(data, view, base, random);
    }
}

/// Убранный игроком едущий блок забирает основание, которое его выпустило (`destroy`).
pub(super) fn ghost_removed(
    data: &BlockData,
    view: &mut impl BlockView,
    pos: Pos,
    ghost: StateId,
    random: &mut impl Random,
) {
    let base = offset(pos, opposite(facing(data, ghost)));
    let state = at(view, base);
    if is_base(data, state) && extended(data, state) {
        remove(data, view, base, random);
    }
}
