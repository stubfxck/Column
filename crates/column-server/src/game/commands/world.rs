//! Команды над миром: `worldborder`, `tick`, `forceload`; остальные в [`super::area`].

use column_protocol::clientbound::play;
use column_protocol::text::Text;
use column_worldgen::service::ChunkPos;

use super::super::dimensions::Dimensions;
use super::super::tickrate::Report;
use super::{Outcome, Source, error, number, translate};
use crate::border::{MAX_CENTER, MAX_SIZE};
use crate::command::Coords;
use crate::command::args::java_float;
use crate::command::world::{Border, Force, Tick, WorldCommand};

/// `ForceLoadCommand`: сколько чанков за раз и где кончается мир.
const MOST_CHUNKS: i64 = 256;
const WORLD_EDGE: i32 = 30_000_000;

/// `String.format("%.Nf")`: половина округляется от нуля, а не к четному.
fn fixed(value: f64, digits: usize) -> Text {
    let scale = 10f64.powi(digits as i32);
    let rounded = (value * scale).round() / scale;
    Text::literal(format!("{rounded:.digits$}"))
}

fn seconds(ticks: i64) -> Text {
    fixed(ticks as f64 / 20.0, 2)
}

fn chunk_name((x, z): ChunkPos) -> Text {
    Text::literal(format!("[{x}, {z}]"))
}

impl Dimensions<'_, '_> {
    pub(super) fn world_command(&mut self, source: &Source, command: WorldCommand) -> Outcome {
        match command {
            WorldCommand::Border(action) => self.world_border(source, action),
            WorldCommand::Tick(action) => self.tick_command(source, action),
            WorldCommand::Force(action) => self.force_load(source, action),
            WorldCommand::Clone(area) => self.clone_area(source, &area),
            WorldCommand::FillBiome {
                from,
                to,
                biome,
                filter,
            } => self.fill_biome(source, [&from, &to], &biome, filter.as_deref()),
            WorldCommand::Spread(spread) => self.spread_players(source, spread),
            WorldCommand::Locate(what) => self.locate(source, what),
        }
    }

    fn world_border(&mut self, source: &Source, action: Border) -> Outcome {
        let game = &mut self.games[source.game];
        let border = &mut game.border;
        let (text, packet, result) = match action {
            Border::Add(distance, time) => {
                let size = border.size() + distance;
                let ticks = time.map_or(0, |time| border.lerp_time() + time);
                return self.resize(source, size, ticks);
            }
            Border::Set(size, ticks) => return self.resize(source, size, ticks),
            Border::Center(at) => {
                let at = source.point(&at);
                // ваниль берет точку в одинарной точности
                let [x, z] = [at[0], at[2]].map(|v| f64::from(v as f32));
                if border.center() == [x, z] {
                    return Err(error("commands.worldborder.center.failed"));
                }
                if x.abs() > MAX_CENTER || z.abs() > MAX_CENTER {
                    let args = vec![Text::literal("2.9999984E7")];
                    return Err(translate("commands.worldborder.set.failed.far", args));
                }
                border.set_center(x, z);
                let args = vec![fixed(x, 2), fixed(z, 2)];
                (
                    translate("commands.worldborder.center.success", args),
                    Some(play::set_border_center(x, z)),
                    0,
                )
            }
            Border::DamageAmount(amount) => {
                if border.damage_per_block == f64::from(amount) {
                    return Err(error("commands.worldborder.damage.amount.failed"));
                }
                border.damage_per_block = f64::from(amount);
                border.changed = true;
                let args = vec![fixed(f64::from(amount), 2)];
                (
                    translate("commands.worldborder.damage.amount.success", args),
                    None,
                    amount as i32,
                )
            }
            Border::DamageBuffer(distance) => {
                if border.safe_zone == f64::from(distance) {
                    return Err(error("commands.worldborder.damage.buffer.failed"));
                }
                border.safe_zone = f64::from(distance);
                border.changed = true;
                let args = vec![fixed(f64::from(distance), 2)];
                (
                    translate("commands.worldborder.damage.buffer.success", args),
                    None,
                    distance as i32,
                )
            }
            Border::Get => {
                let size = border.size();
                let args = vec![fixed(size, 0)];
                let text = translate("commands.worldborder.get", args);
                self.tell(source, text);
                return Ok((size + 0.5).floor() as i32);
            }
            Border::WarningDistance(blocks) => {
                if border.warning_blocks == blocks {
                    return Err(error("commands.worldborder.warning.distance.failed"));
                }
                border.warning_blocks = blocks;
                border.changed = true;
                let args = vec![number(blocks)];
                (
                    translate("commands.worldborder.warning.distance.success", args),
                    Some(play::set_border_warning_distance(blocks)),
                    blocks,
                )
            }
            Border::WarningTime(ticks) => {
                if border.warning_time == ticks {
                    return Err(error("commands.worldborder.warning.time.failed"));
                }
                border.warning_time = ticks;
                border.changed = true;
                let args = vec![seconds(i64::from(ticks))];
                (
                    translate("commands.worldborder.warning.time.success", args),
                    Some(play::set_border_warning_delay(ticks)),
                    ticks,
                )
            }
        };
        if let Some(packet) = packet {
            game.broadcast(&packet);
        }
        self.report(source, text);
        Ok(result)
    }

    fn resize(&mut self, source: &Source, size: f64, ticks: i64) -> Outcome {
        let game = &mut self.games[source.game];
        let current = game.border.size();
        if current == size {
            return Err(error("commands.worldborder.set.failed.nochange"));
        }
        if size < 1.0 {
            return Err(error("commands.worldborder.set.failed.small"));
        }
        if size > MAX_SIZE {
            let args = vec![Text::literal(java_float(MAX_SIZE as f32))];
            return Err(translate("commands.worldborder.set.failed.big", args));
        }
        let text = if ticks > 0 {
            game.border.lerp(current, size, ticks);
            game.broadcast(&play::set_border_lerp_size(current, size, ticks));
            let key = if size > current {
                "commands.worldborder.set.grow"
            } else {
                "commands.worldborder.set.shrink"
            };
            translate(key, vec![fixed(size, 1), seconds(ticks)])
        } else {
            game.border.set_size(size);
            game.broadcast(&play::set_border_size(size));
            translate("commands.worldborder.set.immediate", vec![fixed(size, 1)])
        };
        self.report(source, text);
        Ok((size - current) as i32)
    }

    /// Новый темп виден всем клиентам сразу.
    fn announce_pace(&mut self) {
        let pace = (self.rate.rate(), self.rate.frozen(), self.rate.steps());
        for game in &mut self.games {
            game.pace = pace;
            game.broadcast(&play::ticking_state(pace.0, pace.1));
            game.broadcast(&play::ticking_step(pace.2));
        }
    }

    /// Рывок кончился: сервер отчитывается о нем консоли и операторам.
    pub(in super::super) fn sprint_over(&mut self, report: Report) {
        self.announce_pace();
        let source = self.console_source();
        let per_tick = fixed(report.per_tick, 2);
        let args = vec![number(report.rate), per_tick];
        self.report(&source, translate("commands.tick.sprint.report", args));
    }

    fn tick_command(&mut self, source: &Source, action: Tick) -> Outcome {
        let mut result = 1;
        match action {
            Tick::Query => {
                self.tick_query(source);
                result = self.rate.rate() as i32;
            }
            Tick::Rate(rate) => {
                result = rate as i32;
                self.rate.set_rate(rate);
                self.announce_pace();
                let args = vec![fixed(f64::from(rate), 1)];
                self.report(source, translate("commands.tick.rate.success", args));
            }
            Tick::Freeze(freeze) => {
                result = i32::from(freeze);
                if freeze {
                    if let Some(report) = self.rate.stop_sprinting() {
                        self.sprint_over(report);
                    }
                    self.rate.stop_stepping();
                }
                self.rate.set_frozen(freeze);
                self.announce_pace();
                let key = if freeze {
                    "commands.tick.status.frozen"
                } else {
                    "commands.tick.status.running"
                };
                self.report(source, error(key));
            }
            Tick::Step(ticks) => {
                if !self.rate.step(ticks) {
                    return Ok(self.fail(source, error("commands.tick.step.fail")));
                }
                self.announce_pace();
                let args = vec![number(ticks)];
                self.report(source, translate("commands.tick.step.success", args));
            }
            Tick::StopStepping => {
                if !self.rate.stop_stepping() {
                    return Ok(self.fail(source, error("commands.tick.step.stop.fail")));
                }
                self.announce_pace();
                self.report(source, error("commands.tick.step.stop.success"));
            }
            Tick::Sprint(ticks) => {
                if self.rate.sprint(ticks) {
                    self.report(source, error("commands.tick.sprint.stop.success"));
                }
                self.announce_pace();
                self.report(source, error("commands.tick.status.sprinting"));
            }
            Tick::StopSprinting => {
                let Some(report) = self.rate.stop_sprinting() else {
                    return Ok(self.fail(source, error("commands.tick.sprint.stop.fail")));
                };
                self.sprint_over(report);
                self.report(source, error("commands.tick.sprint.stop.success"));
            }
        }
        Ok(result)
    }

    fn tick_query(&mut self, source: &Source) {
        let millis = |time: std::time::Duration| fixed(time.as_secs_f64() * 1000.0, 1);
        let (average, percentiles, samples) = self.rate.timings();
        let rate = fixed(f64::from(self.rate.rate()), 1);
        if self.rate.sprinting() {
            self.tell(source, error("commands.tick.status.sprinting"));
            let args = vec![rate, millis(average)];
            self.tell(source, translate("commands.tick.query.rate.sprinting", args));
        } else {
            let state = if self.rate.frozen() {
                "commands.tick.status.frozen"
            } else if self.rate.period() < average {
                "commands.tick.status.lagging"
            } else {
                "commands.tick.status.running"
            };
            self.tell(source, error(state));
            let args = vec![rate, millis(average), millis(self.rate.period())];
            self.tell(source, translate("commands.tick.query.rate.running", args));
        }
        let [p50, p95, p99] = percentiles.map(millis);
        let args = vec![p50, p95, p99, number(samples)];
        self.tell(source, translate("commands.tick.query.percentiles", args));
    }

    fn force_load(&mut self, source: &Source, action: Force) -> Outcome {
        let column = |at: &Coords| {
            let [x, _, z] = source.point(at);
            (x.floor() as i32, z.floor() as i32)
        };
        let dimension = Text::literal(self.games[source.game].dimension.id);
        let mut result = 1;
        match action {
            Force::Query(at) => {
                let (x, z) = column(&at);
                let chunk = (x >> 4, z >> 4);
                let args = vec![chunk_name(chunk), dimension];
                if !self.games[source.game].is_forced(chunk) {
                    return Err(translate("commands.forceload.query.failure", args));
                }
                self.tell(source, translate("commands.forceload.query.success", args));
            }
            Force::List => {
                let chunks: Vec<String> = self.games[source.game]
                    .forced_list()
                    .map(|(x, z)| format!("[{x}, {z}]"))
                    .collect();
                let list = Text::literal(chunks.join(", "));
                result = chunks.len() as i32;
                match chunks.len() {
                    0 => {
                        let args = vec![dimension];
                        let text = translate("commands.forceload.added.none", args);
                        return Ok(self.fail(source, text));
                    }
                    1 => {
                        let args = vec![dimension, list];
                        self.tell(source, translate("commands.forceload.list.single", args));
                    }
                    count => {
                        let args = vec![number(count), dimension, list];
                        self.tell(source, translate("commands.forceload.list.multiple", args));
                    }
                }
            }
            Force::RemoveAll => {
                let game = &mut self.games[source.game];
                let all: Vec<ChunkPos> = game.forced_list().collect();
                for chunk in all {
                    game.force(chunk, false);
                }
                let args = vec![dimension];
                self.report(source, translate("commands.forceload.removed.all", args));
                result = 0;
            }
            Force::Change(from, to, keep) => {
                let (from, to) = (column(&from), column(&to));
                let low = (from.0.min(to.0), from.1.min(to.1));
                let high = (from.0.max(to.0), from.1.max(to.1));
                if low.0 < -WORLD_EDGE
                    || low.1 < -WORLD_EDGE
                    || high.0 >= WORLD_EDGE
                    || high.1 >= WORLD_EDGE
                {
                    return Err(error("argument.pos.outofworld"));
                }
                let low = (low.0 >> 4, low.1 >> 4);
                let high = (high.0 >> 4, high.1 >> 4);
                let count = i64::from(high.0 - low.0 + 1) * i64::from(high.1 - low.1 + 1);
                if count > MOST_CHUNKS {
                    let args = vec![number(MOST_CHUNKS), number(count)];
                    return Err(translate("commands.forceload.toobig", args));
                }
                let game = &mut self.games[source.game];
                let mut changed = Vec::new();
                for x in low.0..=high.0 {
                    for z in low.1..=high.1 {
                        if game.force((x, z), keep) {
                            changed.push((x, z));
                        }
                    }
                }
                let verb = if keep { "added" } else { "removed" };
                result = changed.len() as i32;
                let text = match changed.as_slice() {
                    [] => return Err(error(&format!("commands.forceload.{verb}.failure"))),
                    [one] => {
                        let args = vec![chunk_name(*one), dimension];
                        translate(&format!("commands.forceload.{verb}.single"), args)
                    }
                    many => {
                        let args = vec![
                            number(many.len()),
                            dimension,
                            chunk_name(low),
                            chunk_name(high),
                        ];
                        translate(&format!("commands.forceload.{verb}.multiple"), args)
                    }
                };
                self.report(source, text);
            }
        }
        self.settle();
        Ok(result)
    }
}
