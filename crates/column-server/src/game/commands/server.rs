//! Служебные команды: `version`, `setidletimeout`, `transfer`, `random`, `stopwatch`.

use std::sync::PoisonError;
use std::sync::atomic::Ordering;
use std::time::Instant;

use column_protocol::clientbound::play;
use column_protocol::text::Text;
use column_worldgen::random::Random;

use super::super::dimensions::Dimensions;
use super::{Outcome, Source, error, number, translate};
use crate::command::Selector;
use crate::command::server::{RandomAction, ServerCommand, Watch};
use crate::sequences::Salting;

/// `version.json` сервера 26.2.
const VERSION: [(&str, &str); 4] = [
    ("commands.version.id", "26.2"),
    ("commands.version.name", "26.2"),
    ("commands.version.data", "4903"),
    ("commands.version.series", "main"),
];
const BUILD_TIME: &str = "Tue Jun 16 12:01:27 UTC 2026";
const PACKS: [(&str, &str); 2] = [
    ("commands.version.pack.resource", "88.0"),
    ("commands.version.pack.data", "107.1"),
];

impl Dimensions<'_, '_> {
    pub(super) fn server_command(&mut self, source: &Source, command: ServerCommand) -> Outcome {
        match command {
            ServerCommand::Version => self.version(source),
            ServerCommand::IdleTimeout(minutes) => {
                self.shared.idle_minutes.store(minutes, Ordering::Relaxed);
                self.keep_property("player-idle-timeout", &minutes.to_string());
                let text = if minutes > 0 {
                    translate("commands.setidletimeout.success", vec![number(minutes)])
                } else {
                    error("commands.setidletimeout.success.disabled")
                };
                self.report(source, text);
                Ok(minutes)
            }
            ServerCommand::Transfer(host, port, targets) => {
                self.transfer(source, &host, port, targets)
            }
            ServerCommand::Random(action) => self.random(source, action),
            ServerCommand::Stopwatch(id, watch) => self.stopwatch(source, &id, watch),
        }
    }

    fn version(&self, source: &Source) -> Outcome {
        self.send(source, error("commands.version.header"));
        let line = |key: &str, value: &str| translate(key, vec![Text::literal(value)]);
        for (key, value) in VERSION {
            self.send(source, line(key, value));
        }
        let protocol = column_protocol::PROTOCOL_VERSION;
        let args = vec![number(protocol), Text::literal(format!("0x{protocol:x}"))];
        self.send(source, translate("commands.version.protocol", args));
        self.send(source, line("commands.version.build_time", BUILD_TIME));
        for (key, value) in PACKS {
            self.send(source, line(key, value));
        }
        self.send(source, error("commands.version.stable.yes"));
        Ok(1)
    }

    fn transfer(
        &mut self,
        source: &Source,
        host: &str,
        port: u16,
        targets: Option<Selector>,
    ) -> Outcome {
        let targets = match targets {
            Some(selector) => self.players(source, &selector)?,
            None if source.player.is_some() => self.players(source, &Selector::Source)?,
            None => return Err(error("permissions.requires.player")),
        };
        if targets.is_empty() {
            return Err(error("commands.transfer.error.no_players"));
        }
        let packet = play::transfer(host, port);
        for target in &targets {
            if let Some(player) = self.games[target.game].players.get(&target.id) {
                player.out.packet(packet.clone());
            }
        }
        let host = Text::literal(host);
        let text = match targets.as_slice() {
            [one] => {
                let args = vec![self.display(one), host, number(port)];
                translate("commands.transfer.success.single", args)
            }
            many => {
                let args = vec![number(many.len()), host, number(port)];
                translate("commands.transfer.success.multiple", args)
            }
        };
        self.report(source, text);
        Ok(targets.len() as i32)
    }

    fn random(&mut self, source: &Source, action: RandomAction) -> Outcome {
        let shared = self.shared;
        let sequences = shared.loot.sequences();
        let world_seed = shared.world.seed;
        match action {
            RandomAction::Draw {
                range: (min, max),
                sequence,
                announce,
            } => {
                let min = min.unwrap_or(i32::MIN);
                let max = max.unwrap_or(i32::MAX);
                let span = i64::from(max) - i64::from(min);
                if span == 0 {
                    return Err(error("commands.random.error.range_too_small"));
                }
                if span >= i64::from(i32::MAX) {
                    return Err(error("commands.random.error.range_too_large"));
                }
                let bound = span as i32 + 1;
                let drawn = match &sequence {
                    Some(name) => sequences.draw(name, world_seed, |r| r.next_int_bounded(bound)),
                    None => self.games[source.game].random.next_int_bounded(bound),
                };
                let value = drawn + min;
                if announce {
                    let args = vec![
                        self.source_name(source),
                        number(value),
                        number(min),
                        number(max),
                    ];
                    self.say(&translate("commands.random.roll", args));
                } else {
                    let args = vec![number(value)];
                    self.tell(source, translate("commands.random.sample.success", args));
                }
                Ok(value)
            }
            RandomAction::Reset { sequence, seed } => {
                let salting = seed.map(|(salt, world_seed, name)| Salting {
                    salt,
                    world_seed,
                    name,
                });
                let (text, result) = match sequence {
                    Some(name) => {
                        sequences.reset(&name, world_seed, salting);
                        let args = vec![Text::literal(name)];
                        (translate("commands.random.reset.success", args), 1)
                    }
                    None => {
                        let count = sequences.clear(salting);
                        let args = vec![number(count)];
                        let text = translate("commands.random.reset.all.success", args);
                        (text, count as i32)
                    }
                };
                self.tell(source, text);
                Ok(result)
            }
        }
    }

    fn stopwatch(&mut self, source: &Source, id: &str, watch: Watch) -> Outcome {
        let name = Text::literal(id);
        let missing = || translate("commands.stopwatch.does_not_exist", vec![name.clone()]);
        let mut watches = self
            .shared
            .stopwatches
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut result = 1;
        let text = match watch {
            Watch::Create => {
                if watches.contains_key(id) {
                    let args = vec![name.clone()];
                    return Err(translate("commands.stopwatch.already_exists", args));
                }
                watches.insert(id.to_string(), Instant::now());
                translate("commands.stopwatch.create.success", vec![name.clone()])
            }
            Watch::Query(scale) => {
                let started = watches.get(id).ok_or_else(missing)?;
                let seconds = started.elapsed().as_millis() as f64 / 1000.0;
                result = (seconds * scale) as i32;
                let args = vec![name.clone(), Text::literal(format!("{seconds:?}"))];
                translate("commands.stopwatch.query", args)
            }
            Watch::Restart => {
                let started = watches.get_mut(id).ok_or_else(missing)?;
                *started = Instant::now();
                translate("commands.stopwatch.restart.success", vec![name.clone()])
            }
            Watch::Remove => {
                watches.remove(id).ok_or_else(missing)?;
                translate("commands.stopwatch.remove.success", vec![name.clone()])
            }
        };
        drop(watches);
        self.report(source, text);
        Ok(result)
    }
}
