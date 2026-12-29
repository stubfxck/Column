//! Исполнение `/execute`: подкоманды по очереди меняют того, от чьего имени идет остальное, и
//! решают, сколько веток пойдет дальше.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use column_protocol::text::Text;
use column_worldgen::nbt::Tag;

use super::data::Holder;
use super::queue::{FUNCTION_LEVEL, Pass, Task, wraps};
use super::{Dimensions, Found, Other, Outcome, Source, containing, error, look, number, translate};
use crate::command::execute::{
    Chain, Comparison, Condition, Number, Relation, Stage, Store, Tail,
};
use crate::command::nbt_path::{self, Path};
use crate::command::{Coords, ItemFilter, Selector};
use crate::game::Player;
use crate::game::actions::{HOTBAR, OFFHAND, chunk_of_block};
use crate::items::Stack;
use crate::placement::Pos;
use crate::rules::Rule;

/// Столько блоков сравнивает `if blocks`.
const MAX_BLOCKS: i64 = 32_768;

/// Кто ждет итог команды (`execute store`).
#[derive(Clone)]
pub(super) struct Sink {
    /// Число, которое команда вернула, а не только удалась ли она.
    result: bool,
    to: Destination,
}

#[derive(Clone)]
enum Destination {
    /// Счет удач командного блока (`SuccessCount`).
    Count(Arc<AtomicI32>),
    /// Имя в табло и имя для показа.
    Score {
        owners: Vec<(String, Option<Tag>)>,
        objective: String,
    },
    Bar {
        id: String,
        max: bool,
    },
    Data {
        holder: Holder,
        path: Path,
        kind: Number,
        scale: f64,
    },
}

impl Sink {
    /// Каждая удача прибавляет единицу.
    pub(super) fn counter(count: Arc<AtomicI32>) -> Self {
        Self {
            result: false,
            to: Destination::Count(count),
        }
    }
}

fn tag_of(kind: Number, value: i32, scale: f64) -> Tag {
    let scaled = f64::from(value) * scale;
    // приведения Java: дробное в целое с насыщением, потом отбрасываются старшие биты
    match kind {
        Number::Byte => Tag::Byte(scaled as i32 as i8),
        Number::Short => Tag::Short(scaled as i32 as i16),
        Number::Int => Tag::Int(scaled as i32),
        Number::Long => Tag::Long(scaled as i64),
        Number::Float => Tag::Float(scaled as f32),
        Number::Double => Tag::Double(scaled),
    }
}

/// Предмет в месте инвентаря игрока (`Player.getSlot`).
fn held(player: &Player, slot: u32) -> Option<&Stack> {
    let at = slot as usize;
    let own = |at: usize| player.inventory[at].as_ref();
    match slot {
        0..9 => own(HOTBAR + at),
        9..36 => own(at),
        // ноги, поножи, грудь, голова
        36..40 => own(8 - (at - 36)),
        40 | 99 => own(OFFHAND),
        98 => own(HOTBAR + player.held),
        100..104 => own(8 - (at - 100)),
        200..227 => player.ender[at - 200].as_ref(),
        499 => player.carried.as_ref(),
        500..504 => own(1 + at - 500),
        _ => None,
    }
}

impl Dimensions<'_, '_> {
    fn wanted(&self, filter: &ItemFilter, item: i32) -> bool {
        let registries = &self.shared.registries;
        match filter {
            ItemFilter::Any => true,
            ItemFilter::Item(name) => registries.id("item", name) == Ok(item),
            ItemFilter::Tag(name) => registries
                .tag("item", name)
                .is_some_and(|t| t.contains(&item)),
        }
    }

    /// Проходит подкоманды начиная с `from`; условие-функция откладывает остаток в очередь.
    pub(super) fn run_stages(
        &mut self,
        chain: &Arc<Chain>,
        from: usize,
        mut sources: Vec<Source>,
        origin: &Source,
        mut forked: bool,
    ) {
        let limit = self.shared.rules.get(Rule::MaxCommandForks).max(0) as usize;
        let returning = self.queue.returning;
        for (at, stage) in chain.stages.iter().enumerate().skip(from) {
            forked |= stage.forks();
            if let Stage::Test {
                expected,
                condition: Condition::Function(name),
            } = stage
            {
                let rest = (at + 1, forked, returning);
                self.test_functions(chain, rest, sources, origin, (name, *expected));
                return;
            }
            self.queue.quota -= 1;
            let mut next = Vec::new();
            for mut current in sources {
                current.forked = forked;
                match self.stage(current.clone(), stage) {
                    Ok(more) => {
                        if next.len() + more.len() >= limit {
                            let args = vec![number(limit)];
                            let message = translate("command.forkLimit", args);
                            let mut origin = origin.clone();
                            origin.forked = forked;
                            self.complain(&origin, message);
                            return;
                        }
                        next.extend(more);
                    }
                    Err(message) => {
                        self.complain(&current, message);
                        if !forked {
                            return;
                        }
                    }
                }
            }
            sources = next;
        }
        if returning {
            // `return run` с обычной командой берет только первую ветку, без веток это неудача
            if !matches!(&chain.tail, Tail::Run(command) if wraps(command)) {
                sources.truncate(1);
            }
            if sources.is_empty() {
                self.queue.next(Task::Fallthrough);
            }
        }
        for mut current in sources {
            current.forked = forked;
            match &chain.tail {
                Tail::Run(command) => self.queue.next(Task::Command {
                    command: Arc::new((**command).clone()),
                    source: Box::new(current),
                    returning,
                }),
                Tail::Check {
                    expected,
                    condition,
                } => {
                    self.queue.quota -= 1;
                    let outcome = self.check(&current, *expected, condition);
                    let (success, result) = match &outcome {
                        Ok(result) => (true, *result),
                        Err(_) => (false, 0),
                    };
                    self.finish(&current, outcome);
                    if returning {
                        let frame = self.queue.frame();
                        self.consume(&frame.returns, success, result);
                    }
                }
            }
        }
    }

    /// `if function`: каждая ветка выполняет функции в своем кадре и идет дальше по их итогу.
    fn test_functions(
        &mut self,
        chain: &Arc<Chain>,
        (from, forked, returning): (usize, bool, bool),
        sources: Vec<Source>,
        origin: &Source,
        (name, expected): (&str, bool),
    ) {
        let functions = match self.library.find(name) {
            Ok(functions) => functions,
            Err(message) => {
                self.complain(origin, message);
                return;
            }
        };
        if functions.is_empty() {
            return;
        }
        let mut commands = Vec::with_capacity(functions.len());
        for function in &functions {
            match self.instantiate(function, None) {
                Ok(ready) => commands.push(ready),
                Err(message) => {
                    self.complain(origin, message);
                    return;
                }
            }
        }
        let passed = Rc::new(RefCell::new(Vec::new()));
        for source in sources {
            let mut inner = source.clone();
            inner.silent = true;
            inner.level = inner.level.max(FUNCTION_LEVEL);
            inner.stores = Vec::new();
            inner.forked = false;
            let pass = Pass {
                source,
                expected,
                passed: Rc::clone(&passed),
            };
            self.queue.next(Task::Isolated {
                functions: commands.clone(),
                source: Box::new(inner),
                pass: Rc::new(pass),
            });
        }
        self.queue.next(Task::Resume {
            chain: Arc::clone(chain),
            from,
            sources: passed,
            origin: Box::new(origin.clone()),
            forked,
            returning,
        });
    }

    /// Во что превращается вызвавший после подкоманды.
    fn stage(&mut self, mut source: Source, stage: &Stage) -> Result<Vec<Source>, Text> {
        Ok(match stage {
            Stage::Test {
                expected,
                condition,
            } => {
                if self.holds(&source, condition)? == *expected {
                    vec![source]
                } else {
                    Vec::new()
                }
            }
            Stage::As(selector) => {
                let found = self.select(&source, selector);
                let as_one = |found: &Found| self.taken_by(&source, found);
                found.iter().map(as_one).collect()
            }
            Stage::At(selector) => self
                .select(&source, selector)
                .into_iter()
                .map(|found| Source {
                    game: found.game,
                    position: found.position,
                    rotation: found.rotation,
                    ..source.clone()
                })
                .collect(),
            Stage::Store { result, sink } => {
                let to = self.destination(&source, sink)?;
                source.stores.push(Sink {
                    result: *result,
                    to,
                });
                vec![source]
            }
            Stage::Positioned(coords) => {
                source.position = source.point(coords);
                source.anchored = false;
                vec![source]
            }
            Stage::PositionedAs(selector) => self
                .select(&source, selector)
                .into_iter()
                .map(|found| Source {
                    position: found.position,
                    ..source.clone()
                })
                .collect(),
            Stage::PositionedOver(map) => {
                let [x, _, z] = source.position;
                let (bx, _, bz) = containing(source.position);
                let top = self.games[source.game].column_top(*map, bx, bz);
                let top = top.ok_or_else(|| error("argument.pos.unloaded"))?;
                source.position = [x, f64::from(top), z];
                vec![source]
            }
            Stage::Rotated(yaw, pitch) => {
                let (old_yaw, old_pitch) = source.rotation;
                source.rotation = (
                    yaw.resolve(f64::from(old_yaw)) as f32,
                    pitch.resolve(f64::from(old_pitch)) as f32,
                );
                vec![source]
            }
            Stage::RotatedAs(selector) => self
                .select(&source, selector)
                .into_iter()
                .map(|found| Source {
                    rotation: found.rotation,
                    ..source.clone()
                })
                .collect(),
            Stage::FacingEntity(selector, eyes) => self
                .select(&source, selector)
                .into_iter()
                .map(|found| {
                    let mut to = found.position;
                    if *eyes {
                        to[1] += self.eye_of(&found);
                    }
                    self.facing(source.clone(), to)
                })
                .collect(),
            Stage::Facing(coords) => {
                let to = source.point(coords);
                vec![self.facing(source, to)]
            }
            Stage::Align(axes) => {
                for (value, &aligned) in source.position.iter_mut().zip(axes) {
                    if aligned {
                        *value = value.floor();
                    }
                }
                vec![source]
            }
            Stage::Anchored(eyes) => {
                source.anchored = *eyes;
                vec![source]
            }
            Stage::In(name) => {
                let to = self.named_game(&source, Some(name))?;
                // по горизонтали шаг измерений разный
                let from = self.games[source.game].dimension.coordinate_scale;
                let scale = from / self.games[to].dimension.coordinate_scale;
                source.position[0] *= scale;
                source.position[2] *= scale;
                source.game = to;
                vec![source]
            }
            Stage::Summon(kind) => {
                let created = self.summon_at(source.game, kind, source.position, None)?;
                match created {
                    Some(entity) => {
                        let found = self.select_mob(entity);
                        let taken = found.map(|found| self.taken_by(&source, &found));
                        vec![taken.unwrap_or(source)]
                    }
                    // предметы и прочие не попадают в селекторы
                    None => {
                        source.entity = None;
                        source.player = None;
                        vec![source]
                    }
                }
            }
            Stage::On(relation) => self
                .related(&source, *relation)
                .iter()
                .map(|found| self.taken_by(&source, found))
                .collect(),
        })
    }

    /// Тот же вызывающий от имени найденной сущности (`withEntity`).
    fn taken_by(&self, source: &Source, found: &Found) -> Source {
        Source {
            entity: Some(found.id),
            player: found.mob.is_none().then_some(found.id),
            name: self.shared.language.render(&self.own_name(found)),
            shown: Some(self.display(found)),
            eye: self.eye_of(found),
            ..source.clone()
        }
    }

    fn eye_of(&self, found: &Found) -> f64 {
        let game = &self.games[found.game];
        match found.mob {
            None => game.players.get(&found.id).map_or(0.0, Player::eye_height),
            Some((entity, Other::Mob(kind))) => game
                .mobs
                .get(&entity)
                .map_or(0.0, |mob| mob.eyes(self.shared.kinds.get(kind))[1] - found.position[1]),
            Some((_, Other::Dragon | Other::Object(_))) => 0.0,
        }
    }

    /// `facing`: взгляд из своей точки на чужую.
    fn facing(&self, mut source: Source, to: [f64; 3]) -> Source {
        let mut from = source.position;
        if source.anchored {
            from[1] += source.eye;
        }
        source.rotation = look(from, to);
        source
    }

    fn select_mob(&mut self, entity: i32) -> Option<Found> {
        let mut found = self.mobs_found().into_iter();
        found.find(|f| f.mob.is_some_and(|(id, _)| id == entity))
    }

    /// `on <связь>`: сущности, связанные с вызвавшим.
    fn related(&mut self, source: &Source, relation: Relation) -> Vec<Found> {
        let Some(id) = source.entity else {
            return Vec::new();
        };
        let mut all = self.roster_found();
        all.extend(self.mobs_found());
        let Some(own) = all.iter().find(|f| f.id == id) else {
            return Vec::new();
        };
        // у игроков связей нет, а лодки и снаряды селекторы пока не находят
        let Some((entity, Other::Mob(_))) = own.mob else {
            return Vec::new();
        };
        let Some(kin) = self.games[own.game].kin(entity) else {
            return Vec::new();
        };
        let (uuid, player) = match relation {
            Relation::Owner => (kin.owner, None),
            Relation::Leasher => (kin.leasher, None),
            Relation::Target => (None, kin.target),
            Relation::Attacker => (None, kin.attacker),
            Relation::Vehicle
            | Relation::Controller
            | Relation::Origin
            | Relation::Passengers => (None, None),
        };
        all.retain(|f| Some(f.uuid) == uuid || Some(f.id) == player);
        all
    }

    fn destination(&mut self, source: &Source, store: &Store) -> Result<Destination, Text> {
        Ok(match store {
            Store::Score { targets, objective } => {
                let members = self.members(source, targets)?;
                self.objective(objective)?;
                let owners = members.into_iter().map(|m| m.stored()).collect();
                Destination::Score {
                    owners,
                    objective: objective.clone(),
                }
            }
            Store::Bar { id, max } => {
                if self.bars().get(id).is_none() {
                    let args = vec![id.clone().into()];
                    return Err(translate("commands.bossbar.unknown", args));
                }
                Destination::Bar {
                    id: id.clone(),
                    max: *max,
                }
            }
            Store::Data {
                target,
                path,
                kind,
                scale,
            } => Destination::Data {
                holder: self.data_holder(source, target)?,
                path: path.clone(),
                kind: *kind,
                scale: *scale,
            },
        })
    }

    /// Итог команды расходится по всем `store` на ее пути.
    pub(super) fn store_results(&mut self, stores: &[Sink], success: bool, result: i32) {
        for sink in stores {
            let value = if sink.result {
                result
            } else {
                i32::from(success)
            };
            match &sink.to {
                Destination::Count(count) => {
                    count.fetch_add(i32::from(success), Ordering::Relaxed);
                }
                Destination::Score { owners, objective } => {
                    let Ok(found) = self.objective(objective) else {
                        continue;
                    };
                    // счета только для чтения менять нечем
                    if crate::scoreboard::read_only(&found.criteria) {
                        continue;
                    }
                    for (key, display) in owners {
                        let mut board = self.board();
                        board.edit_score(key, objective, display.as_ref(), |s| s.value = value);
                    }
                }
                Destination::Bar { id, max } => self.bars().change(id, |bar| {
                    if *max {
                        bar.max = value;
                    } else {
                        bar.value = value;
                    }
                }),
                Destination::Data {
                    holder,
                    path,
                    kind,
                    scale,
                } => {
                    let mut data = self.read_data(holder);
                    if path.set(&mut data, &tag_of(*kind, value, *scale)).is_ok() {
                        // записать в игрока нельзя, ваниль об этом молчит
                        let _ = self.write_data(holder, data);
                    }
                }
            }
        }
        self.settle();
    }

    /// Условие без `run`: сама команда и отвечает, прошло ли оно.
    fn check(&mut self, source: &Source, expected: bool, condition: &Condition) -> Outcome {
        let counted = self.counted(source, condition)?;
        let failed = || error("commands.execute.conditional.fail");
        let passed = error("commands.execute.conditional.pass");
        match counted {
            Some(count) if expected => {
                // `if blocks` проходит и с нулем блоков, прочие счетные только с находками
                let ran = match condition {
                    Condition::Blocks { .. } => count >= 0,
                    _ => count > 0,
                };
                if !ran {
                    return Err(failed());
                }
                let args = vec![number(count)];
                let text = translate("commands.execute.conditional.pass_count", args);
                self.tell(source, text);
                Ok(count)
            }
            Some(count) => {
                let empty = match condition {
                    Condition::Blocks { .. } => count < 0,
                    _ => count == 0,
                };
                if !empty {
                    let args = vec![number(count)];
                    let key = "commands.execute.conditional.fail_count";
                    return Err(translate(key, args));
                }
                self.tell(source, passed);
                Ok(1)
            }
            None => {
                if self.holds(source, condition)? != expected {
                    return Err(failed());
                }
                self.tell(source, passed);
                Ok(1)
            }
        }
    }

    /// Сколько нашло счетное условие; у прочих `None`. Несовпавшие области дают `-1`.
    fn counted(&mut self, source: &Source, condition: &Condition) -> Result<Option<i32>, Text> {
        Ok(match condition {
            Condition::Entity(selector) => Some(self.select(source, selector).len() as i32),
            Condition::Blocks {
                begin,
                end,
                destination,
                masked,
            } => Some(
                self.same_blocks(source, [begin, end, destination], *masked)?
                    .unwrap_or(-1),
            ),
            Condition::EntityItems {
                entities,
                slots,
                filter,
            } => Some(self.entity_items(source, entities, slots, filter)?),
            Condition::BlockItems { pos, slots, filter } => {
                Some(self.block_items(source, pos, slots, filter)?)
            }
            Condition::Data { target, path } => {
                let holder = self.data_holder(source, target)?;
                let data = self.read_data(&holder);
                Some(path.count(&data) as i32)
            }
            _ => None,
        })
    }

    fn holds(&mut self, source: &Source, condition: &Condition) -> Result<bool, Text> {
        if let Some(count) = self.counted(source, condition)? {
            return Ok(match condition {
                Condition::Blocks { .. } => count >= 0,
                _ => count > 0,
            });
        }
        Ok(match condition {
            Condition::Block { pos, filter } => {
                let pos = self.loaded_block(source, source.game, pos)?;
                let game = &self.games[source.game];
                game.matches(game.block(pos), filter)
            }
            Condition::Biome { pos, biome } => {
                let pos = self.loaded_block(source, source.game, pos)?;
                let found = self.games[source.game].biome_at(pos);
                // в чанке биомы названы без пространства имен
                match biome.strip_prefix('#') {
                    Some(tag) => {
                        let registries = &self.shared.registries;
                        let full = format!("minecraft:{found}");
                        let id = registries.id("worldgen/biome", &full).ok();
                        let list = registries.tag("worldgen/biome", tag);
                        id.is_some_and(|id| list.is_some_and(|l| l.contains(&id)))
                    }
                    None => found == biome.trim_start_matches("minecraft:"),
                }
            }
            Condition::Loaded(pos) => {
                let pos = self.loaded_block(source, source.game, pos)?;
                self.games[source.game].entity_ticking(chunk_of_block(pos))
            }
            Condition::Dimension(name) => {
                let game = self.named_game(source, Some(name))?;
                game == source.game
            }
            Condition::Score {
                target,
                objective,
                test,
            } => self.score_holds(source, target, objective, test)?,
            Condition::Function(name) => {
                let key = match name.strip_prefix('#') {
                    Some(_) => "arguments.function.tag.unknown",
                    None => "arguments.function.unknown",
                };
                let name = name.trim_start_matches('#').to_string();
                return Err(translate(key, vec![name.into()]));
            }
            Condition::Stopwatch { id, min, max } => {
                let watches = self.shared.stopwatches.lock();
                let watches = watches.unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(started) = watches.get(id) else {
                    let args = vec![id.clone().into()];
                    return Err(translate("commands.stopwatch.does_not_exist", args));
                };
                let seconds = started.elapsed().as_millis() as f64 / 1000.0;
                min.is_none_or(|min| seconds >= min) && max.is_none_or(|max| seconds <= max)
            }
            // остальные счетные и разобраны выше
            _ => false,
        })
    }

    fn score_holds(
        &mut self,
        source: &Source,
        target: &crate::command::board::Holder,
        objective: &str,
        test: &Comparison,
    ) -> Result<bool, Text> {
        let owner = self.member(source, target)?.stored().0;
        self.objective(objective)?;
        Ok(match test {
            Comparison::Matches(min, max) => {
                let board = self.board();
                board.score(&owner, objective).is_some_and(|s| {
                    min.is_none_or(|min| s.value >= min) && max.is_none_or(|max| s.value <= max)
                })
            }
            Comparison::Other {
                op,
                source: other,
                objective: compared,
            } => {
                let other = self.member(source, other)?.stored().0;
                self.objective(compared)?;
                let board = self.board();
                let one = board.score(&owner, objective).map(|s| s.value);
                let two = board.score(&other, compared).map(|s| s.value);
                // без любого из счетов условие не выполнено
                one.zip(two).is_some_and(|(a, b)| match *op {
                    "=" => a == b,
                    "<" => a < b,
                    "<=" => a <= b,
                    ">" => a > b,
                    _ => a >= b,
                })
            }
        })
    }

    /// `if blocks`: сколько блоков совпало, `None` при первом расхождении.
    fn same_blocks(
        &mut self,
        source: &Source,
        [begin, end, destination]: [&Coords; 3],
        masked: bool,
    ) -> Result<Option<i32>, Text> {
        let game = source.game;
        let begin = self.loaded_block(source, game, begin)?;
        let end = self.loaded_block(source, game, end)?;
        let to = self.loaded_block(source, game, destination)?;
        let low = (begin.0.min(end.0), begin.1.min(end.1), begin.2.min(end.2));
        let high = (begin.0.max(end.0), begin.1.max(end.1), begin.2.max(end.2));
        let spans = [high.0 - low.0, high.1 - low.1, high.2 - low.2];
        let volume: i64 = spans.iter().map(|&s| i64::from(s) + 1).product();
        if volume > MAX_BLOCKS {
            let args = vec![number(MAX_BLOCKS), number(volume)];
            return Err(translate("commands.execute.blocks.toobig", args));
        }
        let far = (to.0 + spans[0], to.1 + spans[1], to.2 + spans[2]);
        self.loaded_area(game, low, high)?;
        self.loaded_area(game, to, far)?;
        let air = self.shared.world.blocks.air;
        let mut count = 0;
        for z in low.2..=high.2 {
            for y in low.1..=high.1 {
                for x in low.0..=high.0 {
                    let from: Pos = (x, y, z);
                    let other = (x - low.0 + to.0, y - low.1 + to.1, z - low.2 + to.2);
                    let state = self.games[game].block(from);
                    if masked && state == air {
                        continue;
                    }
                    if state != self.games[game].block(other) {
                        return Ok(None);
                    }
                    if !self.same_block_data(game, from, other) {
                        return Ok(None);
                    }
                    count += 1;
                }
            }
        }
        Ok(Some(count))
    }

    fn same_block_data(&mut self, game: usize, one: Pos, two: Pos) -> bool {
        let found = &self.games[game];
        let blocks = &self.shared.world.blocks;
        let state = found.block(one);
        if self.shared.encoder.block_entity_kind(blocks, state).is_none() {
            return true;
        }
        let own = |mut data: Tag| {
            if let Tag::Compound(fields) = &mut data {
                fields.retain(|(name, _)| !matches!(name.as_str(), "x" | "y" | "z"));
            }
            data
        };
        let first = own(self.block_data(game, one));
        nbt_path::same(&first, &own(self.block_data(game, two)))
    }

    fn entity_items(
        &mut self,
        source: &Source,
        entities: &Selector,
        slots: &[u32],
        filter: &ItemFilter,
    ) -> Result<i32, Text> {
        let mut count = 0;
        for found in self.entities(source, entities)? {
            // у существ пока нет своих предметов
            let Some(player) = self.games[found.game].players.get(&found.id) else {
                continue;
            };
            let stacks = slots.iter().filter_map(|&slot| held(player, slot));
            let matching = stacks.filter(|s| self.wanted(filter, s.item));
            count += matching.map(|s| s.count).sum::<i32>();
        }
        Ok(count)
    }

    fn block_items(
        &mut self,
        source: &Source,
        pos: &Coords,
        slots: &[u32],
        filter: &ItemFilter,
    ) -> Result<i32, Text> {
        let pos = self.loaded_block(source, source.game, pos)?;
        let not_a_container = || {
            let args = [pos.0, pos.1, pos.2].map(number).to_vec();
            translate("commands.item.source.not_a_container", args)
        };
        let items = self.games[source.game].container_items(pos);
        let items = items.ok_or_else(not_a_container)?;
        let stacks = slots
            .iter()
            .filter_map(|&slot| items.get(slot as usize)?.as_ref());
        let matching = stacks.filter(|s| self.wanted(filter, s.item));
        Ok(matching.map(|s| s.count).sum())
    }
}
