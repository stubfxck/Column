//! Команды, что меняют не мир, а показанное и настройки: `tellraw`, `title`, `playsound`,
//! `stopsound`, `tag`, `spawnpoint`, `defaultgamemode`, `save-off` и `save-on`.

use std::collections::BTreeSet;
use std::sync::atomic::Ordering;

use column_protocol::clientbound::play;
use column_protocol::text::Text;
use column_worldgen::dimension::Dimension;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;

use super::super::dimensions::Dimensions;
use super::super::sleeping::Respawn;
use super::super::survival::MODES;
use super::{
    Found, Other, Outcome, Source, board_key, error, list, number, translate, wrap_degrees,
};
use crate::command::component::unwrap;
use crate::command::particle::{self, Particle};
use crate::command::{Coord, Coords, SOUND_SOURCES, Selector, TagAction, TitleAction};

/// Больше меток у одной сущности не бывает.
const MOST_TAGS: usize = 1024;

/// Сколько блоков слышен звук этой громкости (`SoundEvent.getRange`).
fn audible(volume: f32) -> f64 {
    f64::from(if volume > 1.0 { 16.0 * volume } else { 16.0 })
}

/// `@s` в показанном тексте это тот, кому он показан (`withEntityOverride`).
fn seen_by(source: &Source, target: &Found) -> Source {
    Source {
        entity: Some(target.id),
        player: Some(target.id),
        ..source.clone()
    }
}

/// Звук, как его задала команда.
pub(super) struct Noise {
    pub sound: String,
    pub source: u8,
    pub targets: Option<Selector>,
    pub pos: Option<Coords>,
    pub volume: f32,
    pub pitch: f32,
    pub min_volume: f32,
}

/// Частицы, как их заказала команда.
pub(super) struct Burst {
    pub particle: Particle,
    pub pos: Option<Coords>,
    pub delta: Option<Coords>,
    pub speed: f32,
    pub count: i32,
    pub force: bool,
    pub viewers: Option<Selector>,
}

impl Dimensions<'_, '_> {
    /// `/particle`: видят только те из названных, кто в том же измерении и достаточно близко.
    pub(super) fn particle(&mut self, source: &Source, burst: Burst) -> Outcome {
        let here = source.game;
        let viewers: Vec<u64> = match &burst.viewers {
            Some(viewers) => {
                let found = self.players(source, viewers)?;
                let same = found.iter().filter(|f| f.game == here);
                same.map(|f| f.id).collect()
            }
            None => self.games[here].players.keys().copied().collect(),
        };
        let at = burst.pos.map_or(source.position, |p| source.point(&p));
        let spread = burst.delta.map_or([0.0; 3], |p| source.point(&p));
        let shared = self.shared;
        let items = |name: &str| shared.registries.id("item", name).ok();
        let ids = particle::Ids {
            blocks: &shared.world.blocks,
            item: &items,
        };
        let name = &burst.particle.name;
        let failed = || error("commands.particle.failed");
        let kind = shared.registries.id("particle_type", name);
        let kind = kind.map_err(|_| failed())?;
        let data = particle::encode(&burst.particle, &ids).ok_or_else(failed)?;
        let packet = play::level_particles_with(
            kind,
            &data,
            burst.force,
            at,
            spread.map(|v| v as f32),
            burst.speed,
            burst.count,
        );
        let reach: f64 = if burst.force { 512.0 } else { 32.0 };
        let mut shown = 0;
        for id in viewers {
            let Some(player) = self.games[here].players.get(&id) else {
                continue;
            };
            let cell = player.position.map(|v| v.floor() + 0.5);
            let far: f64 = (0..3).map(|i| (cell[i] - at[i]).powi(2)).sum();
            if far < reach * reach {
                player.out.packet(packet.clone());
                shown += 1;
            }
        }
        if shown == 0 {
            return Err(failed());
        }
        let name = Text::literal(burst.particle.name);
        let text = translate("commands.particle.success", vec![name]);
        self.report(source, text);
        Ok(shown)
    }

    /// Вызвавший, если целей не назвали.
    fn or_self(&mut self, source: &Source, targets: Option<&Selector>) -> Result<Vec<Found>, Text> {
        match targets {
            Some(targets) => self.players(source, targets),
            None if source.player.is_some() => self.players(source, &Selector::Source),
            None => Err(error("permissions.requires.player")),
        }
    }

    pub(super) fn default_game_mode(&mut self, source: &Source, mode: u8) -> i32 {
        self.shared.default_mode.store(mode, Ordering::Relaxed);
        let name = MODES[usize::from(mode) % MODES.len()];
        let name = translate(&format!("gameMode.{name}"), Vec::new());
        let text = translate("commands.defaultgamemode.success", vec![name]);
        self.report(source, text);
        // сколько игроков переведено принудительно: `force-gamemode` на ходу не меняется
        0
    }

    pub(super) fn set_autosave(&mut self, source: &Source, on: bool) -> Outcome {
        if self.shared.autosave.swap(on, Ordering::Relaxed) == on {
            let key = if on {
                "commands.save.alreadyOn"
            } else {
                "commands.save.alreadyOff"
            };
            return Err(error(key));
        }
        let key = if on {
            "commands.save.enabled"
        } else {
            "commands.save.disabled"
        };
        self.report(source, error(key));
        Ok(1)
    }

    pub(super) fn spawn_point(
        &mut self,
        source: &Source,
        targets: Option<&Selector>,
        pos: Option<Coords>,
        rotation: Option<(Coord, Coord)>,
    ) -> Outcome {
        let targets = self.or_self(source, targets)?;
        let place = pos.map_or(source.position, |p| source.point(&p));
        let [x, y, z] = place.map(|v| v.floor() as i32);
        let (yaw, pitch) = rotation.map_or((0.0, 0.0), |(yaw, pitch)| {
            let turn = |c: Coord, base: f32| c.resolve(f64::from(base)) as f32;
            (turn(yaw, source.rotation.0), turn(pitch, source.rotation.1))
        });
        let yaw = wrap_degrees(yaw);
        let pitch = pitch.clamp(-90.0, 90.0);
        let respawn = Respawn {
            dimension: source.game,
            pos: (x, y, z),
            yaw,
            pitch,
            forced: true,
        };
        for target in &targets {
            if let Some(player) = self.games[target.game].players.get_mut(&target.id) {
                player.respawn = Some(respawn);
            }
        }
        let mut args = vec![
            number(x),
            number(y),
            number(z),
            Text::literal(format!("{yaw:?}")),
            Text::literal(format!("{pitch:?}")),
            Text::literal(Dimension::ALL[source.game].id),
        ];
        let key = if let [one] = targets.as_slice() {
            args.push(self.display(one));
            "commands.spawnpoint.success.single"
        } else {
            args.push(number(targets.len()));
            "commands.spawnpoint.success.multiple"
        };
        self.report(source, translate(key, args));
        Ok(targets.len() as i32)
    }

    /// Метки найденного.
    fn tags_of(&mut self, found: &Found) -> Option<&mut BTreeSet<String>> {
        let game = &mut self.games[found.game];
        match found.mob {
            None => game.players.get_mut(&found.id).map(|p| &mut p.tags),
            Some((entity, Other::Mob(_))) => game.mobs.get_mut(&entity).map(|m| &mut m.tags),
            Some((entity, Other::Dragon)) => game.dragons.get_mut(&entity).map(|d| &mut d.tags),
            // меток у прочих сущностей нет
            Some((_, Other::Object(_))) => None,
        }
    }

    pub(super) fn tags(
        &mut self,
        source: &Source,
        targets: &Selector,
        action: TagAction,
    ) -> Outcome {
        let targets = self.entities(source, targets)?;
        let one = (targets.len() == 1).then(|| self.display(&targets[0]));
        let count = number(targets.len());
        let (name, add) = match action {
            TagAction::Add(name) => (name, true),
            TagAction::Remove(name) => (name, false),
            TagAction::List => {
                let mut all = BTreeSet::new();
                for target in &targets {
                    all.extend(self.tags_of(target).into_iter().flat_map(|t| t.clone()));
                }
                let found = all.len() as i32;
                let size = number(all.len());
                let names = list(
                    all.iter()
                        .map(|t| Text::literal(t.clone()).colored("green")),
                );
                let (key, args) = match (one, all.is_empty()) {
                    (Some(who), true) => ("commands.tag.list.single.empty", vec![who]),
                    (Some(who), false) => {
                        ("commands.tag.list.single.success", vec![who, size, names])
                    }
                    (None, true) => ("commands.tag.list.multiple.empty", vec![count]),
                    (None, false) => (
                        "commands.tag.list.multiple.success",
                        vec![count, size, names],
                    ),
                };
                self.tell(source, translate(key, args));
                return Ok(found);
            }
        };
        let mut changed = 0;
        for target in &targets {
            if let Some(tags) = self.tags_of(target) {
                let done = if add {
                    tags.len() < MOST_TAGS && tags.insert(name.clone())
                } else {
                    tags.remove(&name)
                };
                changed += usize::from(done);
            }
        }
        let verb = if add { "add" } else { "remove" };
        if changed == 0 {
            return Err(error(&format!("commands.tag.{verb}.failed")));
        }
        let name = Text::literal(name);
        let text = match one {
            Some(who) => translate(
                &format!("commands.tag.{verb}.success.single"),
                vec![name, who],
            ),
            None => translate(
                &format!("commands.tag.{verb}.success.multiple"),
                vec![name, count],
            ),
        };
        self.report(source, text);
        Ok(changed as i32)
    }

    /// Компонент, где селекторы заменены именами найденных.
    pub(super) fn resolved(&mut self, source: &Source, tag: &Tag) -> Tag {
        match tag {
            Tag::List(items) => {
                let items = items.iter().map(|i| self.resolved(source, unwrap(i)));
                Tag::List(wrapped(items.collect()))
            }
            Tag::Compound(fields) => {
                let selector = tag.get("selector").and_then(Tag::as_str);
                let found = selector.and_then(|s| {
                    let selector = self.parse_selector(s)?;
                    Some(self.select(source, &selector))
                });
                let points = tag.get("score").map(|score| self.points(source, score));
                let mut out = Vec::new();
                for (name, value) in fields {
                    match name.as_str() {
                        "score" => {}
                        "selector" | "separator" if found.is_some() => {}
                        // селектор бывает и в дополнениях, и в доводах перевода
                        "extra" | "with" => {
                            out.push((name.clone(), self.resolved(source, value)));
                        }
                        _ => out.push((name.clone(), value.clone())),
                    }
                }
                if let Some(found) = found {
                    let separator = match tag.get("separator") {
                        Some(own) => self.resolved(source, own),
                        None => Text::literal(", ").colored("gray").tag(),
                    };
                    let mut names = Vec::new();
                    for (i, one) in found.iter().enumerate() {
                        if i > 0 {
                            names.push(separator.clone());
                        }
                        names.push(self.display(one).tag());
                    }
                    out.push(("text".to_string(), Tag::String(String::new())));
                    if !names.is_empty() {
                        // свои дополнения компонента идут после имен
                        match out.iter_mut().find(|f| f.0 == "extra") {
                            Some((_, Tag::List(extra))) => {
                                names.append(extra);
                                *extra = wrapped(names);
                            }
                            _ => out.push(("extra".to_string(), Tag::List(wrapped(names)))),
                        }
                    }
                }
                if let Some(points) = points {
                    out.push(("text".to_string(), Tag::String(points)));
                }
                Tag::Compound(out)
            }
            other => other.clone(),
        }
    }

    /// Счет для компонента `score`; `*` это тот, кому показывают, без счета пусто.
    fn points(&mut self, source: &Source, score: &Tag) -> String {
        let field = |name| score.get(name).and_then(Tag::as_str).unwrap_or_default();
        let (who, objective) = (field("name"), field("objective"));
        let holder = match who {
            "*" => source.player.and_then(|id| {
                let players = &self.games[source.game].players;
                players.get(&id).map(|p| p.name.clone())
            }),
            _ if who.starts_with('@') => self.parse_selector(who).and_then(|selector| {
                let found = self.select(source, &selector);
                found.first().map(board_key)
            }),
            _ => Some(who.to_string()),
        };
        let board = self.board();
        holder
            .and_then(|h| board.score(&h, objective).map(|s| s.value.to_string()))
            .unwrap_or_default()
    }

    pub(super) fn tell_raw(
        &mut self,
        source: &Source,
        targets: &Selector,
        message: &Tag,
    ) -> Outcome {
        let mut told = 0;
        for target in self.players(source, targets)? {
            let message = self.resolved(&seen_by(source, &target), message);
            if let Some(player) = self.games[target.game].players.get(&target.id) {
                player.out.packet(play::system_chat_tag(&message, false));
            }
            told += 1;
        }
        Ok(told)
    }

    pub(super) fn title(
        &mut self,
        source: &Source,
        targets: &Selector,
        action: TitleAction,
    ) -> Outcome {
        let targets = self.players(source, targets)?;
        for target in &targets {
            let reader = seen_by(source, target);
            let packet = match &action {
                TitleAction::Clear => play::clear_titles(false),
                TitleAction::Reset => play::clear_titles(true),
                &TitleAction::Times(rise, stay, fall) => play::titles_animation(rise, stay, fall),
                TitleAction::Title(text) => play::title_text(&self.resolved(&reader, text)),
                TitleAction::Subtitle(text) => play::subtitle_text(&self.resolved(&reader, text)),
                TitleAction::Actionbar(text) => {
                    play::action_bar_text(&self.resolved(&reader, text))
                }
            };
            if let Some(player) = self.games[target.game].players.get(&target.id) {
                player.out.packet(packet);
            }
        }
        let kind = match action {
            TitleAction::Clear => "cleared",
            TitleAction::Reset => "reset",
            TitleAction::Times(..) => "times",
            TitleAction::Title(_) => "show.title",
            TitleAction::Subtitle(_) => "show.subtitle",
            TitleAction::Actionbar(_) => "show.actionbar",
        };
        let text = if let [one] = targets.as_slice() {
            let who = self.display(one);
            translate(&format!("commands.title.{kind}.single"), vec![who])
        } else {
            let count = number(targets.len());
            translate(&format!("commands.title.{kind}.multiple"), vec![count])
        };
        self.report(source, text);
        Ok(targets.len() as i32)
    }

    pub(super) fn play_sound(&mut self, source: &Source, noise: Noise) -> Outcome {
        let targets = self.or_self(source, noise.targets.as_ref())?;
        let at = noise.pos.map_or(source.position, |p| source.point(&p));
        let id = self.shared.registries.id("sound_event", &noise.sound).ok();
        let range = audible(noise.volume);
        let seed = self.games[source.game].random.next_long();
        let mut heard = Vec::new();
        for target in targets {
            if target.game != source.game {
                continue;
            }
            let delta: [f64; 3] = std::array::from_fn(|i| at[i] - target.position[i]);
            let far: f64 = delta.iter().map(|d| d * d).sum();
            let (position, volume) = if far <= range * range {
                (at, noise.volume)
            } else if noise.min_volume > 0.0 {
                // издалека слышно рядом с игроком, с той же стороны
                let length = far.sqrt();
                let near = std::array::from_fn(|i| target.position[i] + delta[i] / length * 2.0);
                (near, noise.min_volume)
            } else {
                continue;
            };
            let source = i32::from(noise.source);
            let packet = match id {
                Some(id) => play::sound(id, source, position, volume, noise.pitch, seed),
                None => {
                    play::named_sound(&noise.sound, source, position, volume, noise.pitch, seed)
                }
            };
            if let Some(player) = self.games[target.game].players.get(&target.id) {
                player.out.packet(packet);
                heard.push(target);
            }
        }
        let sound = Text::literal(noise.sound);
        let text = match heard.as_slice() {
            [] => return Err(error("commands.playsound.failed")),
            [one] => {
                let who = self.display(one);
                translate("commands.playsound.success.single", vec![sound, who])
            }
            all => {
                let count = number(all.len());
                translate("commands.playsound.success.multiple", vec![sound, count])
            }
        };
        self.report(source, text);
        Ok(heard.len() as i32)
    }

    pub(super) fn stop_sound(
        &mut self,
        source: &Source,
        targets: &Selector,
        channel: Option<u8>,
        sound: Option<String>,
    ) -> Outcome {
        let targets = self.players(source, targets)?;
        let packet = play::stop_sound(channel.map(i32::from), sound.as_deref());
        for target in &targets {
            if let Some(player) = self.games[target.game].players.get(&target.id) {
                player.out.packet(packet.clone());
            }
        }
        let channel = channel.map(|c| Text::literal(SOUND_SOURCES[usize::from(c)]));
        let sound = sound.map(Text::literal);
        let (key, args) = match (channel, sound) {
            (Some(channel), Some(sound)) => (
                "commands.stopsound.success.source.sound",
                vec![sound, channel],
            ),
            (Some(channel), None) => ("commands.stopsound.success.source.any", vec![channel]),
            (None, Some(sound)) => ("commands.stopsound.success.sourceless.sound", vec![sound]),
            (None, None) => ("commands.stopsound.success.sourceless.any", Vec::new()),
        };
        self.report(source, translate(key, args));
        Ok(targets.len() as i32)
    }
}

/// Список NBT одного типа: разные виды компонентов оборачиваются.
fn wrapped(items: Vec<Tag>) -> Vec<Tag> {
    let kind = items.first().map(std::mem::discriminant);
    if items
        .iter()
        .all(|i| Some(std::mem::discriminant(i)) == kind)
    {
        return items;
    }
    items
        .into_iter()
        .map(|item| match item {
            compound @ Tag::Compound(_) => compound,
            other => Tag::Compound(vec![(String::new(), other)]),
        })
        .collect()
}
