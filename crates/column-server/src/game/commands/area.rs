//! Команды над областью мира: `clone`, `fillbiome`, `spreadplayers`.

use std::collections::VecDeque;
use std::sync::Arc;

use column_protocol::text::Text;
use column_worldgen::blocks::StateId;
use column_worldgen::features::level::{BlockView, flag};
use column_worldgen::nbt::Tag;
use column_worldgen::random::{LegacyRandom, Random};
use column_worldgen::service::{ChunkPos, EditView};

use super::super::Game;
use super::super::actions::chunk_of_block;
use super::super::dimensions::Dimensions;
use super::{Found, Outcome, Source, containing, error, number, translate};
use crate::command::Coords;
use crate::command::args::java_float;
use crate::command::world::{CloneArea, CloneFilter, CloneMode, Spread};
use crate::placement::{self, Pos};
use crate::rules::Rule;

/// Данные и добыча блока-сущности (таблица и зерно).
type Contents = (Option<Arc<Tag>>, Option<(String, i64)>);

/// Что переносит `clone` из одной клетки.
struct Copied {
    /// Куда встает копия.
    to: Pos,
    state: StateId,
    /// `None` у обычного блока.
    entity: Option<Contents>,
}

/// Клетки ящика, лежащие в чанке, в порядке ванили: z, y, x.
fn cells(chunk: ChunkPos, low: Pos, high: Pos) -> impl Iterator<Item = Pos> {
    let (x0, x1) = (low.0.max(chunk.0 * 16), high.0.min(chunk.0 * 16 + 15));
    let (z0, z1) = (low.2.max(chunk.1 * 16), high.2.min(chunk.1 * 16 + 15));
    (z0..=z1)
        .flat_map(move |z| (low.1..=high.1).flat_map(move |y| (x0..=x1).map(move |x| (x, y, z))))
}

fn chunks(low: Pos, high: Pos) -> impl Iterator<Item = ChunkPos> {
    (low.2 >> 4..=high.2 >> 4).flat_map(move |z| (low.0 >> 4..=high.0 >> 4).map(move |x| (x, z)))
}

/// Раскладывает клетки по чанкам, не меняя их порядка внутри чанка.
fn grouped<T>(cells: impl IntoIterator<Item = (Pos, T)>) -> Vec<(ChunkPos, Vec<(Pos, T)>)> {
    let mut out: Vec<(ChunkPos, Vec<(Pos, T)>)> = Vec::new();
    for (pos, item) in cells {
        let chunk = chunk_of_block(pos);
        match out.iter_mut().rev().find(|(c, _)| *c == chunk) {
            Some((_, list)) => list.push((pos, item)),
            None => out.push((chunk, vec![(pos, item)])),
        }
    }
    out
}

fn volume(low: Pos, high: Pos) -> i64 {
    let span = |from: i32, to: i32| i64::from(to) - i64::from(from) + 1;
    span(low.0, high.0)
        .saturating_mul(span(low.1, high.1))
        .saturating_mul(span(low.2, high.2))
}

fn corners(a: Pos, b: Pos) -> (Pos, Pos) {
    (
        (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2)),
        (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2)),
    )
}

impl Game<'_> {
    /// Правит клетки по чанку за раз. Высыпанное из затертых контейнеров не выпадает.
    fn rewrite<T>(
        &mut self,
        game_cells: Vec<(Pos, T)>,
        service: &column_worldgen::service::ChunkService,
        mut change: impl FnMut(&mut EditView, &mut LegacyRandom, Pos, T),
    ) {
        for (chunk, list) in grouped(game_cells) {
            let mut random = self.random.clone();
            let result = service.edit(chunk, |view| {
                for (pos, item) in list {
                    change(view, &mut random, pos, item);
                }
            });
            self.random = random;
            if let Some(((), mut edited)) = result {
                edited.spilled.clear();
                self.publish(edited);
            }
        }
    }
}

impl Dimensions<'_, '_> {
    /// Измерение по имени из команды; без имени то, где вызвавший.
    fn named_game(&self, source: &Source, name: Option<&str>) -> Result<usize, Text> {
        let Some(name) = name else {
            return Ok(source.game);
        };
        let found = self.games.iter().position(|g| g.dimension.id == name);
        found.ok_or_else(|| {
            let args = vec![name.to_string().into()];
            translate("argument.dimension.invalid", args)
        })
    }

    /// Блок точки команды, загруженный в измерении `game`.
    fn loaded_block(&self, source: &Source, game: usize, at: &Coords) -> Result<Pos, Text> {
        let pos = containing(at.resolve(source.position, source.rotation));
        self.games[game].check_loaded(self.services[game], pos)?;
        Ok(pos)
    }

    fn loaded_area(&self, game: usize, low: Pos, high: Pos) -> Outcome {
        let service = self.services[game];
        for chunk in chunks(low, high) {
            if service.edit(chunk, |_| ()).is_none() {
                return Err(error("argument.pos.unloaded"));
            }
        }
        Ok(())
    }

    pub(super) fn clone_area(&mut self, source: &Source, area: &CloneArea) -> Outcome {
        let from = self.named_game(source, area.source.as_deref())?;
        let begin = self.loaded_block(source, from, &area.begin)?;
        let end = self.loaded_block(source, from, &area.end)?;
        let to = self.named_game(source, area.target.as_deref())?;
        let destination = self.loaded_block(source, to, &area.destination)?;
        let (low, high) = corners(begin, end);
        let offset = (
            destination.0 - low.0,
            destination.1 - low.1,
            destination.2 - low.2,
        );
        let moved = |p: Pos| (p.0 + offset.0, p.1 + offset.1, p.2 + offset.2);
        let (to_low, to_high) = (destination, moved(high));
        let apart = to_high.0 < low.0
            || to_low.0 > high.0
            || to_high.1 < low.1
            || to_low.1 > high.1
            || to_high.2 < low.2
            || to_low.2 > high.2;
        if area.mode == CloneMode::Normal && from == to && !apart {
            return Err(error("commands.clone.overlap"));
        }
        let size = volume(low, high);
        let limit = i64::from(self.shared.rules.get(Rule::MaxBlockModifications));
        if size > limit {
            let args = vec![number(limit), number(size)];
            return Err(translate("commands.clone.toobig", args));
        }
        self.loaded_area(from, low, high)?;
        self.loaded_area(to, to_low, to_high)?;

        let data = &self.shared.world.blocks;
        let mut found = Vec::new();
        for chunk in chunks(low, high) {
            let game = &self.games[from];
            self.services[from].edit(chunk, |view| {
                for pos in cells(chunk, low, high) {
                    let state = view.get(pos.0, pos.1, pos.2);
                    let taken = match &area.filter {
                        CloneFilter::All => true,
                        CloneFilter::Masked => !data.is_air_state(state),
                        CloneFilter::Blocks(filter) => game.matches(state, filter),
                    };
                    if taken {
                        let entity = data
                            .has(state, flag::BLOCK_ENTITY)
                            .then(|| (view.block_entity(pos), view.loot(pos)));
                        found.push((pos, state, entity));
                    }
                }
            });
        }
        found.sort_by_key(|(p, ..)| (p.2, p.1, p.0));
        // что стояло на новых местах до правки: об этом узнают соседи
        let previous: std::collections::HashMap<Pos, StateId> = {
            let places = grouped(found.iter().map(|(p, ..)| (moved(*p), ())));
            let mut previous = std::collections::HashMap::new();
            for (chunk, list) in places {
                self.services[to].edit(chunk, |view| {
                    for (pos, ()) in list {
                        previous.insert(pos, view.get(pos.0, pos.1, pos.2));
                    }
                });
            }
            previous
        };

        let (mut solid, mut entities, mut others) = (Vec::new(), Vec::new(), Vec::new());
        // порядок уборки при переносе: хрупкие блоки раньше опоры
        let mut clearing: VecDeque<Pos> = VecDeque::new();
        for (pos, state, entity) in found {
            let cell = Copied {
                to: moved(pos),
                state,
                entity,
            };
            if cell.entity.is_some() {
                entities.push(cell);
                clearing.push_back(pos);
            } else if data.has(state, flag::SOLID_RENDER) || data.has(state, flag::FULL_COLLISION) {
                solid.push(cell);
                clearing.push_back(pos);
            } else {
                others.push(cell);
                clearing.push_front(pos);
            }
        }
        let strict = area.strict;
        if area.mode == CloneMode::Move {
            let service = self.services[from];
            let list = || clearing.iter().map(|&p| (p, ())).collect::<Vec<_>>();
            self.games[from].rewrite(list(), service, |view, random, pos, ()| {
                placement::clone_barrier(data, view, pos, false, random);
            });
            self.games[from].rewrite(list(), service, |view, random, pos, ()| {
                placement::clone_clear(data, view, pos, strict, random);
            });
        }
        let order: Vec<Copied> = solid.into_iter().chain(entities).chain(others).collect();
        let service = self.services[to];
        let places: Vec<Pos> = order.iter().map(|c| c.to).collect();
        let shown: Vec<Pos> = order
            .iter()
            .filter(|c| c.entity.is_some())
            .map(|c| c.to)
            .collect();
        let reversed = places.iter().rev().map(|&p| (p, ())).collect();
        self.games[to].rewrite(reversed, service, |view, random, pos, ()| {
            placement::clone_barrier(data, view, pos, strict, random);
        });
        let mut count = 0u32;
        let placed = order.into_iter().map(|c| (c.to, c)).collect();
        self.games[to].rewrite(placed, service, |view, random, pos, cell: Copied| {
            if placement::clone_place(data, view, pos, cell.state, strict, random) {
                count += 1;
            }
            if let Some((nbt, loot)) = cell.entity {
                if let Some(nbt) = nbt {
                    view.set_block_entity(pos, nbt);
                }
                if let Some(loot) = loot {
                    view.set_loot(pos, loot);
                }
            }
        });
        if !strict {
            let reversed = places.iter().rev().map(|&p| (p, previous[&p])).collect();
            self.games[to].rewrite(reversed, service, |view, random, pos, old| {
                placement::command_placed(data, view, pos, old, random);
            });
        }
        // поставленные тики блоков едут вместе с блоками
        let first = chunk_of_block(low);
        let ticks = self.services[from].edit(first, |view| view.block_ticks_within(low, high));
        if let Some((ticks, _)) = ticks {
            let ticks = ticks.into_iter().map(|mut tick| {
                tick.pos = moved(tick.pos);
                (tick.pos, tick)
            });
            self.games[to].rewrite(ticks.collect(), service, |view, _, _, tick| {
                view.copy_block_tick(tick);
            });
        }
        for pos in shown {
            self.games[to].show_block_entity_data(pos);
        }
        if count == 0 {
            return Err(error("commands.clone.failed"));
        }
        let args = vec![number(count)];
        self.report(source, translate("commands.clone.success", args));
        Ok(())
    }

    pub(super) fn fill_biome(
        &mut self,
        source: &Source,
        [from, to]: [&Coords; 2],
        biome: &str,
        filter: Option<&str>,
    ) -> Outcome {
        let a = self.loaded_block(source, source.game, from)?;
        let b = self.loaded_block(source, source.game, to)?;
        // биом задается на клетку 4x4x4
        let quart = |p: Pos| (p.0 >> 2 << 2, p.1 >> 2 << 2, p.2 >> 2 << 2);
        let (low, high) = corners(quart(a), quart(b));
        let size = volume(low, high);
        let limit = i64::from(self.shared.rules.get(Rule::MaxBlockModifications));
        if size > limit {
            let args = vec![number(limit), number(size)];
            return Err(translate("commands.fillbiome.toobig", args));
        }
        self.loaded_area(source.game, low, high)?;
        let shared = self.shared;
        let Some(name) = shared.encoder.biome_name(biome) else {
            let args = vec![biome.to_string().into(), "minecraft:worldgen/biome".into()];
            return Err(translate("argument.resource.not_found", args));
        };
        let tagged = filter.and_then(|f| f.strip_prefix('#')).map(|tag| {
            let ids = shared.registries.tag("worldgen/biome", tag);
            ids.map_or_else(Vec::new, <[i32]>::to_vec)
        });
        // в чанке биомы названы без пространства имен
        let one = filter.and_then(|f| shared.encoder.biome_name(f));
        let wanted = |old: &str| match (&tagged, filter) {
            (Some(ids), _) => shared
                .registries
                .id("worldgen/biome", &format!("minecraft:{old}"))
                .is_ok_and(|id| ids.contains(&id)),
            (None, Some(_)) => one == Some(old),
            (None, None) => true,
        };
        let service = self.services[source.game];
        let mut count = 0u32;
        let mut changed = Vec::new();
        for chunk in chunks(low, high) {
            let result = service.edit(chunk, |view| {
                view.fill_biomes(|(x, y, z), old| {
                    let inside = (low.0..=high.0).contains(&x)
                        && (low.1..=high.1).contains(&y)
                        && (low.2..=high.2).contains(&z);
                    (inside && wanted(old)).then_some(name)
                })
            });
            if let Some((cells, edited)) = result {
                count += cells;
                self.games[source.game].publish(edited);
                changed.push(chunk);
            }
        }
        self.games[source.game].resend_biomes(&changed);
        let args = [count as i32, low.0, low.1, low.2, high.0, high.1, high.2];
        let args = args.into_iter().map(number).collect();
        self.report(source, translate("commands.fillbiome.success.count", args));
        Ok(())
    }
}

/// Отложенный `spreadplayers`: ваниль догружает чанки на месте, здесь команда ждет их.
pub(in crate::game) struct Spreading {
    source: Source,
    spread: Spread,
    targets: Vec<Found>,
    max_height: i32,
    /// Зерно повторяется при каждой попытке, чтобы точки были те же.
    seed: i64,
    held: Vec<ChunkPos>,
    /// Сколько тиков уже ждем.
    waited: u32,
}

/// Сколько тиков ждать чанки, прежде чем бросить команду.
const SPREAD_PATIENCE: u32 = 1200;

#[derive(Clone, Copy, Default)]
struct Point {
    x: f64,
    z: f64,
}

impl Point {
    fn dist(self, other: Point) -> f64 {
        let (dx, dz) = (self.x - other.x, self.z - other.z);
        (dx * dx + dz * dz).sqrt()
    }

    fn randomize(&mut self, random: &mut LegacyRandom, [low, high]: [[f64; 2]; 2]) {
        let mut between = |min: f64, max: f64| {
            if min >= max {
                min
            } else {
                random.next_double() * (max - min) + min
            }
        };
        self.x = between(low[0], high[0]);
        self.z = between(low[1], high[1]);
    }

    fn clamp(&mut self, [low, high]: [[f64; 2]; 2]) -> bool {
        let before = (self.x, self.z);
        if self.x < low[0] {
            self.x = low[0];
        } else if self.x > high[0] {
            self.x = high[0];
        }
        if self.z < low[1] {
            self.z = low[1];
        } else if self.z > high[1] {
            self.z = high[1];
        }
        before != (self.x, self.z)
    }

    fn block(self) -> (i32, i32) {
        (self.x.floor() as i32, self.z.floor() as i32)
    }
}

/// Почему расстановка не получилась.
enum Stuck {
    /// Нужны еще чанки.
    Missing(Vec<ChunkPos>),
    /// Десяти тысяч попыток не хватило; ближе всего две точки на этом расстоянии.
    Crowded(f64),
}

/// Высота, на которой встанет поставленный в столбец (`Position.getSpawnY`).
fn spawn_y(air: impl Fn(i32) -> bool, min_y: i32, max_height: i32) -> i32 {
    let mut y = max_height + 1;
    let mut air2 = air(y);
    y -= 1;
    let mut air1 = air(y);
    while y > min_y {
        y -= 1;
        let here = air(y);
        if !here && air1 && air2 {
            return y + 1;
        }
        air2 = air1;
        air1 = here;
    }
    max_height + 1
}

impl Dimensions<'_, '_> {
    pub(super) fn spread_players(&mut self, source: &Source, spread: Spread) -> Outcome {
        let targets = self.entities(source, &spread.targets)?;
        let vert = self.games[source.game].dimension.vert;
        let max_height = spread.max_height.unwrap_or(vert.min_y + vert.height);
        if max_height < vert.min_y {
            let args = vec![number(max_height), number(vert.min_y)];
            let key = "commands.spreadplayers.failed.invalid.height";
            return Err(translate(key, args));
        }
        let seed = self.games[source.game].random.next_long();
        let job = Spreading {
            source: source.clone(),
            spread,
            targets,
            max_height,
            seed,
            held: Vec::new(),
            waited: 0,
        };
        self.try_spread(job)
    }

    /// Продолжает расстановки, дождавшиеся чанков.
    pub(in crate::game) fn continue_spreading(&mut self) {
        for mut job in std::mem::take(&mut self.spreading) {
            let game = job.source.game;
            let service = self.services[game];
            let ready = job
                .held
                .iter()
                .all(|&chunk| service.edit(chunk, |_| ()).is_some());
            job.waited += 1;
            if !ready && job.waited < SPREAD_PATIENCE {
                self.spreading.push(job);
                continue;
            }
            let source = job.source.clone();
            if !ready {
                self.games[game].release_chunks(&job.held);
                self.failed(&source, error("argument.pos.unloaded"));
                continue;
            }
            if let Err(message) = self.try_spread(job) {
                self.failed(&source, message);
            }
        }
    }

    /// Ошибка отложенной команды, красным, как при выполнении сразу.
    fn failed(&self, source: &Source, message: Text) {
        let message = Text::literal("").append(message).colored("red");
        self.send(source, message);
    }

    fn try_spread(&mut self, mut job: Spreading) -> Outcome {
        let game = job.source.game;
        let at = job
            .spread
            .center
            .resolve(job.source.position, job.source.rotation);
        // ваниль хранит центр и радиус в одинарной точности
        let center = [at[0] as f32, at[2] as f32];
        let range = job.spread.range;
        let bounds = [
            center.map(|c| f64::from(c - range)),
            center.map(|c| f64::from(c + range)),
        ];
        // команд у игроков пока нет: все попадают в одну безымянную
        let count = if job.spread.teams {
            1
        } else {
            job.targets.len()
        };
        let shown = center.map(|c| Text::literal(java_float(c)));
        let points = match self.spread_points(&job, count, bounds) {
            Ok(points) => points,
            Err(Stuck::Missing(more)) => {
                self.games[game].keep_chunks(&more);
                job.held.extend(more);
                self.spreading.push(job);
                return Ok(());
            }
            Err(Stuck::Crowded(closest)) => {
                self.games[game].release_chunks(&job.held);
                let [x, z] = shown;
                let key = if job.spread.teams {
                    "commands.spreadplayers.failed.teams"
                } else {
                    "commands.spreadplayers.failed.entities"
                };
                let closest = Text::literal(format!("{closest:.2}"));
                let args = vec![number(count), x, z, closest];
                return Err(translate(key, args));
            }
        };
        let targets = std::mem::take(&mut job.targets);
        let min_y = self.games[game].dimension.vert.min_y;
        let mut total = 0.0;
        for (i, target) in targets.iter().enumerate() {
            let point = points[if job.spread.teams { 0 } else { i }];
            let (x, z) = point.block();
            let y = self.games[game].spawn_height(self.services[game], x, z, job.max_height);
            let y = y.unwrap_or(min_y);
            let position = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
            self.move_player(target, game, position, target.rotation);
            let own = if job.spread.teams { 0 } else { i };
            let others = points.iter().enumerate().filter(|&(j, _)| j != own);
            total += others
                .map(|(_, &p)| point.dist(p))
                .fold(f64::MAX, f64::min);
        }
        let average = if targets.len() < 2 {
            0.0
        } else {
            total / targets.len() as f64
        };
        self.games[game].release_chunks(&job.held);
        let key = if job.spread.teams {
            "commands.spreadplayers.success.teams"
        } else {
            "commands.spreadplayers.success.entities"
        };
        let [x, z] = shown;
        let average = Text::literal(format!("{average:.2}"));
        let args = vec![number(points.len()), x, z, average];
        self.report(&job.source, translate(key, args));
        Ok(())
    }

    /// Раздвигает точки, пока между ними не станет нужное расстояние и под каждой не будет
    /// твердого места (`SpreadPlayersCommand.spreadPositions`).
    fn spread_points(
        &self,
        job: &Spreading,
        count: usize,
        bounds: [[f64; 2]; 2],
    ) -> Result<Vec<Point>, Stuck> {
        let mut random = LegacyRandom::new(job.seed);
        let apart = f64::from(job.spread.distance);
        let mut points = vec![Point::default(); count];
        for point in &mut points {
            point.randomize(&mut random, bounds);
        }
        let mut crowded = true;
        let mut closest = f64::from(f32::MAX);
        let mut round = 0;
        while round < 10_000 && crowded {
            crowded = false;
            closest = f64::from(f32::MAX);
            for i in 0..points.len() {
                let here = points[i];
                let mut near = 0;
                let mut away = Point::default();
                for (j, &other) in points.iter().enumerate() {
                    if i == j {
                        continue;
                    }
                    let dist = here.dist(other);
                    closest = closest.min(dist);
                    if dist < apart {
                        near += 1;
                        away.x += other.x - here.x;
                        away.z += other.z - here.z;
                    }
                }
                if near > 0 {
                    away.x /= f64::from(near);
                    away.z /= f64::from(near);
                    let length = (away.x * away.x + away.z * away.z).sqrt();
                    if length > 0.0 {
                        points[i].x -= away.x / length;
                        points[i].z -= away.z / length;
                    } else {
                        points[i].randomize(&mut random, bounds);
                    }
                    crowded = true;
                }
                if points[i].clamp(bounds) {
                    crowded = true;
                }
            }
            if !crowded {
                let mut missing = Vec::new();
                for point in &mut points {
                    let (x, z) = point.block();
                    let game = &self.games[job.source.game];
                    let service = self.services[job.source.game];
                    match game.safe_to_stand(service, x, z, job.max_height) {
                        None => missing.push((x >> 4, z >> 4)),
                        Some(false) => {
                            point.randomize(&mut random, bounds);
                            crowded = true;
                        }
                        Some(true) => {}
                    }
                }
                if !missing.is_empty() {
                    missing.sort_unstable();
                    missing.dedup();
                    return Err(Stuck::Missing(missing));
                }
            }
            round += 1;
        }
        if closest == f64::from(f32::MAX) {
            closest = 0.0;
        }
        if round >= 10_000 {
            return Err(Stuck::Crowded(closest));
        }
        Ok(points)
    }
}

impl Game<'_> {
    /// Высота для `spreadplayers` в столбце; `None`, если чанк не загружен.
    fn spawn_height(
        &self,
        service: &column_worldgen::service::ChunkService,
        x: i32,
        z: i32,
        max_height: i32,
    ) -> Option<i32> {
        let data = &self.shared.world.blocks;
        let min_y = self.dimension.vert.min_y;
        let found = service.edit((x >> 4, z >> 4), |view| {
            let air = |y| data.is_air_state(view.get(x, y, z));
            spawn_y(air, min_y, max_height)
        });
        found.map(|(y, _)| y)
    }

    /// Можно ли поставить в столбец: ниже предела и не в жидкость или огонь.
    fn safe_to_stand(
        &self,
        service: &column_worldgen::service::ChunkService,
        x: i32,
        z: i32,
        max_height: i32,
    ) -> Option<bool> {
        let y = self.spawn_height(service, x, z, max_height)? - 1;
        let data = &self.shared.world.blocks;
        let found = service.edit((x >> 4, z >> 4), |view| view.get(x, y, z));
        let (state, _) = found?;
        let block = data.reg.name(state);
        let liquid = matches!(
            block,
            "minecraft:water" | "minecraft:lava" | "minecraft:bubble_column"
        );
        let fire = matches!(block, "minecraft:fire" | "minecraft:soul_fire");
        Some(y < max_height && !liquid && !fire)
    }
}
