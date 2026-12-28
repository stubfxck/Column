//! Спавнер испытаний (`TrialSpawner`): заметив игрока, выпускает заданное число существ, а когда
//! все они убиты, выдает награду каждому участнику и отдыхает. Зловещее предзнаменование делает
//! его зловещим. Состояние лежит в данных блока в формате ванили.

use std::collections::BTreeMap;
use std::sync::Arc;

use column_protocol::clientbound::play;
use column_worldgen::blocks::StateId;
use column_worldgen::fxhash::FxHashSet;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::{ChunkPos, ChunkService};
use serde_json::Value;

use super::Game;
use super::actions::{chunk_of_block, eye_position};
use super::fight::{uuid_of, uuid_tag};
use super::survival::SPECTATOR;
use crate::effects::Instance;
use crate::placement::{self, Pos, ray};
use crate::rules::Rule;
use crate::trials::{TrialConfig, TrialConfigs};

const COOLDOWN_TICKS: i64 = 36_000;
const PLAYER_RANGE: f64 = 14.0;
/// Дальше этого существо спавнер забывает.
const TRACKED: f64 = 47.0;
const SHUTTER_DELAY: i64 = 40;
const BETWEEN_EJECTIONS: i64 = 30;
/// Сколько длится знамение испытания за каждый уровень дурного предзнаменования.
const OMEN_PER_LEVEL: i32 = 18_000;
/// События мира спавнера: вылет из клетки, появление, выдача, игрок замечен (обычный и зловещий),
/// стал зловещим.
const SPAWNED: i32 = 3011;
const APPEARED: i32 = 3012;
const DETECTED: i32 = 3013;
const EJECTED: i32 = 3014;
const DETECTED_OMINOUS: i32 = 3019;
const OMINOUS: i32 = 3020;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Inactive,
    Waiting,
    Active,
    Rewarding,
    Ejecting,
    Cooldown,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            Self::Inactive => "inactive",
            Self::Waiting => "waiting_for_players",
            Self::Active => "active",
            Self::Rewarding => "waiting_for_reward_ejection",
            Self::Ejecting => "ejecting_reward",
            Self::Cooldown => "cooldown",
        }
    }

    fn of(name: &str) -> Self {
        match name {
            "waiting_for_players" => Self::Waiting,
            "active" => Self::Active,
            "waiting_for_reward_ejection" => Self::Rewarding,
            "ejecting_reward" => Self::Ejecting,
            "cooldown" => Self::Cooldown,
            _ => Self::Inactive,
        }
    }
}

pub(super) struct Trial {
    nbt: Option<Arc<Tag>>,
    normal: Arc<TrialConfig>,
    ominous: Arc<TrialConfig>,
    cooldown_length: i64,
    range: f64,
    players: Vec<u128>,
    mobs: Vec<u128>,
    cooldown_ends: i64,
    next_spawn: i64,
    spawned: i32,
    /// Кто появится следующим: `SpawnData`.
    next: Option<Tag>,
    ejecting: Option<String>,
    unsaved: bool,
    /// Изменилось то, что видит клиент.
    changed: bool,
}

/// Настройки, записанные прямо в блоке.
fn json(tag: &Tag) -> Value {
    match tag {
        Tag::Byte(v) => (*v).into(),
        Tag::Short(v) => (*v).into(),
        Tag::Int(v) => (*v).into(),
        Tag::Long(v) => (*v).into(),
        Tag::Float(v) => f64::from(*v).into(),
        Tag::Double(v) => (*v).into(),
        Tag::String(v) => v.clone().into(),
        Tag::List(list) => list.iter().map(json).collect(),
        Tag::Compound(fields) => {
            let fields = fields.iter().map(|(k, v)| (k.clone(), json(v)));
            Value::Object(fields.collect())
        }
        _ => Value::Null,
    }
}

fn long(tag: Option<&Tag>) -> i64 {
    match tag {
        Some(Tag::Long(v)) => *v,
        Some(other) => other.as_int().map_or(0, i64::from),
        None => 0,
    }
}

/// Выбор по весу.
fn weighted<'a, T>(list: &'a [(i32, T)], random: &mut impl Random) -> Option<&'a T> {
    let total: i32 = list.iter().map(|e| e.0.max(0)).sum();
    if total <= 0 {
        return None;
    }
    let mut roll = random.next_int_bounded(total);
    list.iter()
        .find(|e| {
            roll -= e.0.max(0);
            roll < 0
        })
        .map(|e| &e.1)
}

fn entity_name(data: Option<&Tag>) -> Option<&str> {
    data?.get("entity")?.get("id")?.as_str()
}

impl Trial {
    fn load(configs: &TrialConfigs, nbt: Option<Arc<Tag>>) -> Self {
        let get = |name: &str| nbt.as_ref().and_then(|n| n.get(name));
        let config = |name: &str| match get(name) {
            Some(Tag::String(id)) => configs.get(id).unwrap_or_default(),
            Some(inline @ Tag::Compound(_)) => Arc::new(TrialConfig::parse(&json(inline))),
            _ => Arc::default(),
        };
        let ids = |name: &str| {
            let list = get(name).and_then(Tag::as_list);
            list.into_iter().flatten().filter_map(uuid_of).collect()
        };
        let number = |name: &str| get(name).and_then(Tag::as_int);
        Self {
            normal: config("normal_config"),
            ominous: config("ominous_config"),
            cooldown_length: number("target_cooldown_length").map_or(COOLDOWN_TICKS, i64::from),
            range: number("required_player_range").map_or(PLAYER_RANGE, f64::from),
            players: ids("registered_players"),
            mobs: ids("current_mobs"),
            cooldown_ends: long(get("cooldown_ends_at")),
            next_spawn: long(get("next_mob_spawns_at")),
            spawned: number("total_mobs_spawned").unwrap_or(0),
            next: get("spawn_data").cloned(),
            ejecting: get("ejecting_loot_table")
                .and_then(Tag::as_str)
                .map(str::to_string),
            unsaved: false,
            changed: false,
            nbt,
        }
    }

    fn config(&self, ominous: bool) -> Arc<TrialConfig> {
        if ominous {
            self.ominous.clone()
        } else {
            self.normal.clone()
        }
    }

    fn store(&self) -> Tag {
        const STATE: [&str; 7] = [
            "registered_players",
            "current_mobs",
            "cooldown_ends_at",
            "next_mob_spawns_at",
            "total_mobs_spawned",
            "spawn_data",
            "ejecting_loot_table",
        ];
        let mut fields = match self.nbt.as_deref() {
            Some(Tag::Compound(fields)) => fields.clone(),
            _ => Vec::new(),
        };
        fields.retain(|f| !STATE.contains(&f.0.as_str()));
        let ids = |list: &[u128]| Tag::List(list.iter().map(|&id| uuid_tag(id)).collect());
        let mut put = |name: &str, value: Tag| fields.push((name.to_string(), value));
        put("registered_players", ids(&self.players));
        put("current_mobs", ids(&self.mobs));
        put("cooldown_ends_at", Tag::Long(self.cooldown_ends));
        put("next_mob_spawns_at", Tag::Long(self.next_spawn));
        put("total_mobs_spawned", Tag::Int(self.spawned));
        if let Some(next) = &self.next {
            put("spawn_data", next.clone());
        }
        if let Some(table) = &self.ejecting {
            put("ejecting_loot_table", Tag::String(table.clone()));
        }
        Tag::Compound(fields)
    }

    /// Все, что есть о прошедшем испытании, кроме следующего существа.
    fn reset_statistics(&mut self) {
        self.players.clear();
        self.spawned = 0;
        self.next_spawn = 0;
        self.cooldown_ends = 0;
    }
}

/// Что из данных спавнера видит клиент: кто внутри крутится и когда вылетит следующий.
pub(crate) fn shown(nbt: Option<&Tag>) -> Tag {
    let mut fields = Vec::new();
    for name in ["spawn_data", "next_mob_spawns_at"] {
        if let Some(value) = nbt.and_then(|n| n.get(name)) {
            fields.push((name.to_string(), value.clone()));
        }
    }
    Tag::Compound(fields)
}

pub(super) type Trials = BTreeMap<Pos, Trial>;

impl Game<'_> {
    fn trial_state(&self, pos: Pos) -> Option<(StateId, State, bool)> {
        let state = self.block(pos);
        let reg = &self.shared.world.blocks.reg;
        if reg.name(state) != "minecraft:trial_spawner" {
            return None;
        }
        let phase = State::of(reg.property(state, "trial_spawner_state").unwrap_or(""));
        Some((state, phase, reg.property(state, "ominous") == Some("true")))
    }

    /// Берет спавнер под присмотр: поставили блок или загрузился чанк.
    pub(super) fn watch_trial(&mut self, pos: Pos) {
        if !self.trials.contains_key(&pos) {
            let nbt = self.block_entity_at(pos).flatten();
            let trial = Trial::load(&self.shared.trials, nbt);
            self.trials.insert(pos, trial);
        }
    }

    pub(super) fn wake_trials(&mut self, chunk: ChunkPos) {
        let Some(cached) = self.slots.get(&chunk).and_then(|s| s.chunk.clone()) else {
            return;
        };
        for (&pos, nbt) in &cached.full.chunk.block_entity_nbt {
            if self.trial_state(pos).is_some() {
                let trial = Trial::load(&self.shared.trials, Some(nbt.clone()));
                self.trials.insert(pos, trial);
            }
        }
    }

    pub(super) fn flush_trials(
        &mut self,
        chunks: Option<&FxHashSet<ChunkPos>>,
        service: &ChunkService,
    ) {
        let stale: Vec<Pos> = self
            .trials
            .iter()
            .filter(|(pos, trial)| {
                trial.unsaved && chunks.is_none_or(|c| c.contains(&chunk_of_block(**pos)))
            })
            .map(|(&pos, _)| pos)
            .collect();
        for pos in stale {
            if self.trial_state(pos).is_some() {
                self.save_trial(pos, service);
            }
        }
        if let Some(chunks) = chunks {
            self.trials
                .retain(|&pos, _| !chunks.contains(&chunk_of_block(pos)));
        }
    }

    fn save_trial(&mut self, pos: Pos, service: &ChunkService) {
        let Some(trial) = self.trials.get_mut(&pos) else {
            return;
        };
        let nbt = Arc::new(trial.store());
        let result = service.edit(chunk_of_block(pos), |view| {
            view.set_block_entity(pos, nbt.clone());
        });
        if let Some(((), edited)) = result {
            trial.nbt = Some(nbt);
            trial.unsaved = false;
            self.publish(edited);
        }
    }

    fn settle_trial(&mut self, pos: Pos, service: &ChunkService) {
        if !self.trials.get(&pos).is_some_and(|t| t.changed) {
            return;
        }
        self.save_trial(pos, service);
        let state = self.block(pos);
        let shared = self.shared;
        let kind = shared
            .encoder
            .block_entity_kind(&shared.world.blocks, state);
        let (Some(kind), Some(trial)) = (kind, self.trials.get_mut(&pos)) else {
            return;
        };
        trial.changed = false;
        let data = shown(trial.nbt.as_deref());
        let packet = play::block_entity_data(pos, kind, &data);
        self.send_to_viewers(chunk_of_block(pos), &packet, None);
    }

    fn set_trial_block(&mut self, pos: Pos, key: &str, value: &str, service: &ChunkService) {
        let data = &self.shared.world.blocks;
        let state = self.block(pos);
        let Some(next) = data.reg.with_property(state, key, value) else {
            return;
        };
        let random = &mut self.random;
        let result = service.edit(chunk_of_block(pos), |view| {
            placement::replace(data, view, pos, next, random);
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
        if let Some(trial) = self.trials.get_mut(&pos) {
            trial.changed = true;
        }
    }

    pub(super) fn tick_trials(&mut self, service: &ChunkService) {
        if self.trials.is_empty() {
            return;
        }
        let positions: Vec<Pos> = self.trials.keys().copied().collect();
        for pos in positions {
            if !super::ticking(&self.slots, chunk_of_block(pos)) {
                continue;
            }
            let Some((_, state, ominous)) = self.trial_state(pos) else {
                self.trials.remove(&pos);
                continue;
            };
            // данные блока переписали мимо нас
            let nbt = self.block_entity_at(pos).flatten();
            let stale = self.trials.get(&pos).is_some_and(|t| {
                nbt.as_ref()
                    .is_some_and(|n| t.nbt.as_ref().is_none_or(|old| !Arc::ptr_eq(old, n)))
            });
            if stale {
                let trial = Trial::load(&self.shared.trials, nbt);
                self.trials.insert(pos, trial);
            }
            self.forget_dead(pos, ominous);
            let next = self.step_trial(pos, state, service);
            if next != state {
                self.set_trial_block(pos, "trial_spawner_state", next.name(), service);
            }
            self.settle_trial(pos, service);
        }
    }

    /// Убитые, пропавшие и ушедшие далеко больше не в счет.
    fn forget_dead(&mut self, pos: Pos, ominous: bool) {
        let now = self.game_time;
        let Some(trial) = self.trials.get(&pos) else {
            return;
        };
        if trial.mobs.is_empty() {
            return;
        }
        let center = [pos.0, pos.1, pos.2].map(f64::from);
        let kept: Vec<u128> = trial
            .mobs
            .iter()
            .copied()
            .filter(|&uuid| {
                let at = self.mob_by_uuid(uuid).and_then(|id| {
                    let alive = self.mobs.get(&id).is_some_and(|m| m.alive());
                    self.mob_position(id).filter(|_| alive)
                });
                at.is_some_and(|at| {
                    let away: f64 = (0..3).map(|i| (at[i].floor() - center[i]).powi(2)).sum();
                    away <= TRACKED * TRACKED
                })
            })
            .collect();
        if let Some(trial) = self.trials.get_mut(&pos)
            && kept.len() != trial.mobs.len()
        {
            trial.mobs = kept;
            trial.next_spawn = now + trial.config(ominous).ticks_between_spawn;
            trial.unsaved = true;
        }
    }

    /// Есть ли кого выпускать; следующий выбирается, если его еще нет.
    fn trial_has_mob(&mut self, pos: Pos, ominous: bool) -> bool {
        let Some(trial) = self.trials.get_mut(&pos) else {
            return false;
        };
        let config = trial.config(ominous);
        if trial.next.is_none() {
            let picked = weighted(&config.potentials, &mut self.random).cloned();
            trial.changed |= picked.is_some();
            trial.next = picked;
        }
        entity_name(trial.next.as_ref()).is_some() || !config.potentials.is_empty()
    }

    fn trial_may_spawn(&self) -> bool {
        self.shared.rules.on(Rule::SpawnerBlocksWork)
            && self.shared.rules.on(Rule::SpawnMobs)
            && self.shared.difficulty() > 0
    }

    /// `TrialSpawnerState.tickAndGetNext`.
    fn step_trial(&mut self, pos: Pos, state: State, service: &ChunkService) -> State {
        let now = self.game_time;
        let ominous = self.trial_state(pos).is_some_and(|s| s.2);
        match state {
            State::Inactive => {
                let shown = self.trial_has_mob(pos, ominous);
                if shown { State::Waiting } else { state }
            }
            State::Waiting | State::Active => {
                if !self.trial_may_spawn() {
                    if let Some(trial) = self.trials.get_mut(&pos) {
                        trial.reset_statistics();
                    }
                    return State::Waiting;
                }
                if !self.trial_has_mob(pos, ominous) {
                    return State::Inactive;
                }
                if state == State::Waiting {
                    self.detect_players(pos, state, service);
                    let seen = self.trials.get(&pos).is_some_and(|t| !t.players.is_empty());
                    return if seen { State::Active } else { state };
                }
                let Some(trial) = self.trials.get(&pos) else {
                    return state;
                };
                let extra = trial.players.len().saturating_sub(1);
                self.detect_players(pos, state, service);
                // знамение могло только что сменить настройки
                let ominous = self.trial_state(pos).is_some_and(|s| s.2);
                let Some(trial) = self.trials.get_mut(&pos) else {
                    return state;
                };
                let config = trial.config(ominous);
                if trial.spawned >= config.total_mobs(extra) {
                    if trial.mobs.is_empty() {
                        trial.cooldown_ends = now + trial.cooldown_length;
                        trial.spawned = 0;
                        trial.next_spawn = 0;
                        trial.unsaved = true;
                        return State::Rewarding;
                    }
                } else if now >= trial.next_spawn
                    && trial.mobs.len() < config.simultaneous_mobs(extra)
                    && let Some(uuid) = self.spawn_trial_mob(pos, &config, ominous)
                    && let Some(trial) = self.trials.get_mut(&pos)
                {
                    trial.mobs.push(uuid);
                    trial.spawned += 1;
                    trial.next_spawn = now + config.ticks_between_spawn;
                    trial.unsaved = true;
                    if let Some(next) = weighted(&config.potentials, &mut self.random) {
                        trial.changed |= trial.next.as_ref() != Some(next);
                        trial.next = Some(next.clone());
                    }
                }
                State::Active
            }
            State::Rewarding => {
                let ready = self
                    .trials
                    .get(&pos)
                    .is_some_and(|t| now >= t.cooldown_ends - t.cooldown_length + SHUTTER_DELAY);
                if !ready {
                    return state;
                }
                self.block_sound(pos, "minecraft:block.trial_spawner.open_shutter");
                State::Ejecting
            }
            State::Ejecting => self.eject_reward(pos, ominous),
            State::Cooldown => {
                self.detect_players(pos, state, service);
                let ominous = self.trial_state(pos).is_some_and(|s| s.2);
                let Some(trial) = self.trials.get_mut(&pos) else {
                    return state;
                };
                if !trial.players.is_empty() {
                    trial.spawned = 0;
                    trial.next_spawn = 0;
                    State::Active
                } else if now >= trial.cooldown_ends {
                    trial.mobs.clear();
                    trial.next = None;
                    trial.reset_statistics();
                    trial.unsaved = true;
                    trial.changed = true;
                    if ominous {
                        self.set_trial_block(pos, "ominous", "false", service);
                    }
                    State::Waiting
                } else {
                    state
                }
            }
        }
    }

    /// По награде на участника с перерывом в полторы секунды.
    fn eject_reward(&mut self, pos: Pos, ominous: bool) -> State {
        let now = self.game_time;
        let Some(trial) = self.trials.get_mut(&pos) else {
            return State::Ejecting;
        };
        let started = trial.cooldown_ends - trial.cooldown_length;
        if (now - started) % BETWEEN_EJECTIONS != 0 {
            return State::Ejecting;
        }
        trial.unsaved = true;
        if trial.players.is_empty() {
            trial.ejecting = None;
            self.block_sound(pos, "minecraft:block.trial_spawner.close_shutter");
            return State::Cooldown;
        }
        if trial.ejecting.is_none() {
            let config = trial.config(ominous);
            trial.ejecting = weighted(&config.eject, &mut self.random).cloned();
        }
        trial.players.remove(0);
        let Some(table) = trial.ejecting.clone() else {
            return State::Ejecting;
        };
        let shared = self.shared;
        let seed = shared.world.seed;
        let found = shared.loot.reward(&shared.item_table, &table, 0.0, seed);
        if !found.is_empty() {
            for stack in found {
                self.eject_item(pos, stack);
            }
            let event = play::level_event(EJECTED, pos, 0);
            self.send_to_viewers(chunk_of_block(pos), &event, None);
        }
        State::Ejecting
    }

    /// Игроки не в творческом и не зрители ближе `range`; `sight` требует прямой видимости.
    fn trial_players(&self, pos: Pos, range: f64, sight: bool) -> Vec<(u64, u128)> {
        let center = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
        let data = &self.shared.world.blocks;
        let mut found: Vec<(u64, u128)> = self
            .players
            .iter()
            .filter(|(_, p)| {
                let at = p.position.map(|v| v.floor());
                let away: f64 = (0..3)
                    .map(|i| (at[i] - f64::from([pos.0, pos.1, pos.2][i])).powi(2))
                    .sum();
                p.game_mode != SPECTATOR
                    && !p.creative()
                    && p.vitals.alive()
                    && away < range * range
            })
            .filter(|(_, p)| {
                let eyes = eye_position(p);
                !sight
                    || ray::impact(data, |at| self.block(at), eyes, center)
                        .is_none_or(|hit| hit.1 == pos)
            })
            .map(|(&id, p)| (id, p.uuid))
            .collect();
        found.sort_unstable();
        found
    }

    /// Раз в секунду смотрит, кто пришел; знамение делает спавнер зловещим.
    fn detect_players(&mut self, pos: Pos, state: State, service: &ChunkService) {
        let now = self.game_time;
        // `BlockPos.asLong`: от него зависит, в какой тик секунды смотрит этот спавнер
        let key = ((i64::from(pos.0) & 0x3ff_ffff) << 38)
            | ((i64::from(pos.2) & 0x3ff_ffff) << 12)
            | (i64::from(pos.1) & 0xfff);
        if (key.wrapping_add(now)) % 20 != 0 {
            return;
        }
        let ominous = self.trial_state(pos).is_some_and(|s| s.2);
        if state == State::Cooldown && ominous {
            return;
        }
        let Some(range) = self.trials.get(&pos).map(|t| t.range) else {
            return;
        };
        let seen = self.trial_players(pos, range, true);
        let omened = !ominous && self.take_omen(pos, &seen, service);
        if state == State::Cooldown && !omened {
            return;
        }
        let first = self.trials.get(&pos).is_some_and(|t| t.players.is_empty());
        let found = if first {
            seen
        } else {
            self.trial_players(pos, range, false)
        };
        let Some(trial) = self.trials.get_mut(&pos) else {
            return;
        };
        let before = trial.players.len();
        for (_, uuid) in found {
            if !trial.players.contains(&uuid) {
                trial.players.push(uuid);
            }
        }
        if trial.players.len() == before {
            return;
        }
        trial.next_spawn = trial.next_spawn.max(now + SHUTTER_DELAY);
        trial.unsaved = true;
        if !omened {
            let count = trial.players.len() as i32;
            let ominous = self.trial_state(pos).is_some_and(|s| s.2);
            let event = if ominous { DETECTED_OMINOUS } else { DETECTED };
            let packet = play::level_event(event, pos, count);
            self.send_to_viewers(chunk_of_block(pos), &packet, None);
        }
    }

    /// У замеченных игроков есть знамение: спавнер становится зловещим, дурное предзнаменование
    /// превращается в знамение испытания.
    fn take_omen(&mut self, pos: Pos, seen: &[(u64, u128)], service: &ChunkService) -> bool {
        let effects = &self.shared.effects;
        let (Some(bad), Some(trial)) = (
            effects.id("minecraft:bad_omen"),
            effects.id("minecraft:trial_omen"),
        ) else {
            return false;
        };
        let holds = |id: u64, effect: i32| {
            let player = self.players.get(&id)?;
            let found = player.vitals.effects.iter().find(|e| e.effect == effect);
            found.map(|e| e.amplifier)
        };
        let marked = seen.iter().find(|&&(id, _)| holds(id, trial).is_some());
        let (player, amplifier) = match marked {
            Some(&(id, _)) => (id, None),
            None => {
                let omen = seen
                    .iter()
                    .rev()
                    .find_map(|&(id, _)| Some((id, holds(id, bad)?)));
                let Some((id, amplifier)) = omen else {
                    return false;
                };
                (id, Some(amplifier))
            }
        };
        if let Some(amplifier) = amplifier {
            self.remove_effect(player, bad);
            let duration = OMEN_PER_LEVEL * (amplifier + 1);
            self.add_effect(player, Instance::new(trial, duration, 0));
        }
        if let Some(player) = self.players.get(&player) {
            let eyes = eye_position(player).map(|v| v.floor() as i32);
            let event = play::level_event(OMINOUS, (eyes[0], eyes[1], eyes[2]), 0);
            self.send_to_viewers(chunk_of_block(pos), &event, None);
        }
        self.turn_ominous(pos, service);
        true
    }

    fn turn_ominous(&mut self, pos: Pos, service: &ChunkService) {
        self.set_trial_block(pos, "ominous", "true", service);
        let event = play::level_event(OMINOUS, pos, 1);
        self.send_to_viewers(chunk_of_block(pos), &event, None);
        let now = self.game_time;
        let Some(trial) = self.trials.get_mut(&pos) else {
            return;
        };
        let mobs = std::mem::take(&mut trial.mobs);
        let config = trial.ominous.clone();
        if !config.potentials.is_empty() {
            trial.next = None;
        }
        trial.spawned = 0;
        trial.next_spawn = now + config.ticks_between_spawn;
        trial.cooldown_ends = now + 160;
        trial.unsaved = true;
        for uuid in mobs {
            let Some(id) = self.mob_by_uuid(uuid) else {
                continue;
            };
            let at = self.mob_position(id);
            if let Some(at) = at.filter(|_| self.take_mob(id).is_some()) {
                let at = at.map(|v| v.floor() as i32);
                let event = play::level_event(APPEARED, (at[0], at[1], at[2]), 0);
                self.send_to_viewers(chunk_of_block(pos), &event, None);
            }
        }
    }

    /// Выпускает одно существо; `None`, если на выбранном месте ему не встать.
    fn spawn_trial_mob(&mut self, pos: Pos, config: &TrialConfig, ominous: bool) -> Option<u128> {
        let data = self.trials.get(&pos)?.next.clone()?;
        let entity = data.get("entity")?;
        let name = entity.get("id")?.as_str()?.to_string();
        let shared = self.shared;
        let kind = shared.kinds.find(&name)?;
        let look = shared.kinds.get(kind);
        let mut spread =
            || (self.random.next_double() - self.random.next_double()) * config.spawn_range;
        let (dx, dz) = (spread(), spread());
        let dy = self.random.next_int_bounded(3) - 1;
        let at = [
            f64::from(pos.0) + dx + 0.5,
            f64::from(pos.1 + dy),
            f64::from(pos.2) + dz + 0.5,
        ];
        let cell = (
            at[0].floor() as i32,
            at[1].floor() as i32,
            at[2].floor() as i32,
        );
        if !self.room_for(look.width, look.height, at) {
            return None;
        }
        let center = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
        let blocks = &shared.world.blocks;
        if ray::impact(blocks, |p| self.block(p), at, center).is_some_and(|hit| hit.1 != pos) {
            return None;
        }
        // свет спавнеру испытаний не важен, монстрам нужна только опора
        let allowed = if look.monster {
            let below = self.block((cell.0, cell.1 - 1, cell.2));
            !blocks.collision.boxes(below, cell).is_empty()
        } else {
            self.rules_allow(look, cell)
        };
        if !allowed {
            return None;
        }
        if let Some(rules) = data.get("custom_spawn_rules")
            && !self.within_light(rules, cell)
        {
            return None;
        }
        let simple = matches!(entity, Tag::Compound(fields) if fields.len() == 1);
        let uuid = if simple {
            let id = self.spawn_mob(kind, at, true);
            self.mob_uuid(id)?
        } else {
            let uuid = self.new_uuid();
            let mut fields = match entity {
                Tag::Compound(fields) => fields.clone(),
                _ => Vec::new(),
            };
            fields.push(("UUID".to_string(), uuid_tag(uuid)));
            fields.push(("PersistenceRequired".to_string(), Tag::Byte(1)));
            if !self.summon(&name, at, Some(Tag::Compound(fields))) {
                return None;
            }
            uuid
        };
        let flame = i32::from(ominous);
        for (event, at) in [(SPAWNED, pos), (APPEARED, cell)] {
            let packet = play::level_event(event, at, flame);
            self.send_to_viewers(chunk_of_block(pos), &packet, None);
        }
        Some(uuid)
    }
}
