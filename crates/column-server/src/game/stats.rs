//! Статистика игрока (`ServerStatsCounter`): счетчики, файл `players/stats/<uuid>.json`, пакет
//! `award_stats` и цели табло по статистике.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use column_protocol::clientbound::play;
use column_worldgen::data::full_id;
use serde_json::{Map, Value};

use super::*;
use crate::registries::Registries;

/// Вид счетчика (`StatType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Kind {
    Mined,
    Crafted,
    Used,
    Broken,
    PickedUp,
    Dropped,
    Killed,
    KilledBy,
    Custom,
}

impl Kind {
    const ALL: [Self; 9] = [
        Self::Mined,
        Self::Crafted,
        Self::Used,
        Self::Broken,
        Self::PickedUp,
        Self::Dropped,
        Self::Killed,
        Self::KilledBy,
        Self::Custom,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Mined => "minecraft:mined",
            Self::Crafted => "minecraft:crafted",
            Self::Used => "minecraft:used",
            Self::Broken => "minecraft:broken",
            Self::PickedUp => "minecraft:picked_up",
            Self::Dropped => "minecraft:dropped",
            Self::Killed => "minecraft:killed",
            Self::KilledBy => "minecraft:killed_by",
            Self::Custom => "minecraft:custom",
        }
    }

    /// Реестр, записи которого считает этот вид.
    fn registry(self) -> &'static str {
        match self {
            Self::Mined => "block",
            Self::Crafted | Self::Used | Self::Broken | Self::PickedUp | Self::Dropped => "item",
            Self::Killed | Self::KilledBy => "entity_type",
            Self::Custom => "custom_stat",
        }
    }
}

/// Счетчики игрока: (вид, номер записи в его реестре) и значение.
#[derive(Default)]
pub(super) struct Stats {
    values: BTreeMap<(Kind, i32), i32>,
    /// Изменившиеся с прошлого запроса клиента.
    dirty: BTreeSet<(Kind, i32)>,
    /// Плывет ли: начав под водой, плывут, пока бегут в воде.
    swimming: bool,
    /// Место в прошлом тике, пока сидит верхом: так считается проезд.
    seat: Option<[f64; 3]>,
}

/// Счетчики, которые идут каждый тик: игровое время, время мира, время без смерти, на
/// корточках и без сна.
const TICKING: [&str; 5] = [
    "minecraft:play_time",
    "minecraft:total_world_time",
    "minecraft:time_since_death",
    "minecraft:sneak_time",
    "minecraft:time_since_rest",
];

/// Сантиметры пути по квадрату его длины.
fn centimetres(square: f64) -> i32 {
    (square.sqrt() as f32 * 100.0).round() as i32
}

impl Stats {
    pub(super) fn add(&mut self, key: (Kind, i32), count: i32) {
        let value = self.values.entry(key).or_default();
        *value = value.saturating_add(count);
        self.dirty.insert(key);
    }

    pub(super) fn get(&self, key: (Kind, i32)) -> i32 {
        self.values.get(&key).copied().unwrap_or(0)
    }

    pub(super) fn reset(&mut self, key: (Kind, i32)) {
        self.values.insert(key, 0);
        self.dirty.insert(key);
    }

    /// Все считается изменившимся: вошедший еще ничего не получал (`markAllDirty`).
    pub(super) fn touch_all(&mut self) {
        self.dirty.extend(self.values.keys().copied());
    }

    fn take_dirty(&mut self) -> Vec<((Kind, i32), i32)> {
        let dirty = std::mem::take(&mut self.dirty).into_iter();
        dirty
            .map(|key| (key, self.values.get(&key).copied().unwrap_or(0)))
            .collect()
    }

    /// Читает файл; незнакомые виды и записи пропускаются.
    pub(super) fn read(&mut self, registries: &Registries, text: &str) -> Result<(), String> {
        let root: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        for kind in Kind::ALL {
            let Some(entries) = root["stats"][kind.name()].as_object() else {
                continue;
            };
            for (name, value) in entries {
                let id = registries.id(kind.registry(), name);
                if let (Ok(id), Some(value)) = (id, value.as_i64()) {
                    let value = i32::try_from(value).unwrap_or(i32::MAX);
                    self.values.insert((kind, id), value);
                }
            }
        }
        Ok(())
    }

    pub(super) fn write(&self, registries: &Registries) -> String {
        let mut stats = Map::new();
        for kind in Kind::ALL {
            let range = self.values.range((kind, i32::MIN)..=(kind, i32::MAX));
            let mut range = range.peekable();
            if range.peek().is_none() {
                continue;
            }
            let names: HashMap<i32, &str> = registries
                .entries(kind.registry())
                .map(|(name, id)| (id, name))
                .collect();
            let entries: Map<String, Value> = range
                .filter_map(|(&(_, id), &value)| {
                    let name = names.get(&id)?;
                    Some(((*name).to_string(), value.into()))
                })
                .collect();
            stats.insert(kind.name().to_string(), Value::Object(entries));
        }
        let mut root = Map::new();
        root.insert("stats".into(), Value::Object(stats));
        root.insert("DataVersion".into(), column_storage::DATA_VERSION.into());
        serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_default()
    }
}

/// Имя цели табло по статистике: `minecraft.mined:minecraft.stone`.
fn criterion(kind: Kind, key: &str) -> String {
    format!(
        "{}:{}",
        kind.name().replace(':', "."),
        key.replace(':', ".")
    )
}

impl Game<'_> {
    /// Поднимает счетчики вошедшего из файла мира.
    pub(super) fn load_stats(&mut self, id: u64) {
        let shared = self.shared;
        let (Some(saved), Some(player)) = (self.saved, self.players.get_mut(&id)) else {
            return;
        };
        let read = saved.dir.stats(player.uuid).and_then(|text| match text {
            Some(text) => player.stats.read(&shared.registries, &text),
            None => Ok(()),
        });
        if let Err(e) = read {
            eprintln!("статистика игрока не прочитана: {e}");
        }
        player.stats.touch_all();
    }

    pub(super) fn save_stats(&self, id: u64) {
        let (Some(saved), Some(player)) = (self.saved, self.players.get(&id)) else {
            return;
        };
        let text = player.stats.write(&self.shared.registries);
        if let Err(e) = saved.dir.save_stats(player.uuid, &text) {
            eprintln!("статистика игрока не сохранена: {e}");
        }
    }

    /// `awardStat`: счетчик игрока и цели табло по нему.
    pub(super) fn count_stat(&mut self, id: u64, kind: Kind, value: i32, count: i32) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.stats.add((kind, value), count);
        self.score_stat(id, kind, value, Some(count));
    }

    /// `ITEM_USED`: пригодилась вещь из ячейки. Звать до того, как она истратится.
    pub(super) fn used_slot(&mut self, id: u64, slot: usize) {
        let held = self
            .players
            .get(&id)
            .and_then(|p| p.inventory[slot].as_ref());
        if let Some(item) = held.map(|s| s.item) {
            self.count_stat(id, Kind::Used, item, 1);
        }
    }

    /// Урон в статистике считается десятыми долями здоровья.
    pub(super) fn damage_stat(&mut self, id: u64, name: &str, amount: f32) {
        // урон без предела (`/kill`) не считается
        if amount > 0.0 && amount < 3.4e37 {
            self.award_custom(id, name, (amount * 10.0).round() as i32);
        }
    }

    /// `ServerPlayer.die`: кто убил, счетчик смертей и сброс отсчетов.
    pub(super) fn death_stats(&mut self, id: u64, killer: Option<&str>, mob: Option<i32>) {
        let slayer = self
            .players
            .iter()
            .find(|(_, p)| Some(p.name.as_str()) == killer)
            .map(|(&slayer, _)| slayer);
        // недавний удар игрока важнее удара существа (`getKillCredit`)
        let by = match killer {
            Some(_) => Some("minecraft:player".to_string()),
            None => mob.and_then(|m| self.mob_kind_name(m)).map(full_id),
        };
        if let Some(Ok(kind)) = by.map(|by| self.shared.registries.id("entity_type", &by)) {
            self.count_stat(id, Kind::KilledBy, kind, 1);
        }
        if let Some(slayer) = slayer.filter(|&slayer| slayer != id) {
            self.award_custom(slayer, "player_kills", 1);
        }
        self.award_custom(id, "deaths", 1);
        self.reset_custom(id, "time_since_death");
        self.reset_custom(id, "time_since_rest");
    }

    /// Остановка сервера отпускает всех: каждому засчитывается выход.
    pub(super) fn count_leaving(&mut self) {
        let ids: Vec<u64> = self.players.keys().copied().collect();
        for id in ids {
            self.award_custom(id, "leave_game", 1);
        }
    }

    /// Выброс из руки (`drop(stack, true)`): то же, что `throw`, но идет в статистику.
    pub(super) fn toss(&mut self, id: u64, stack: Stack) {
        self.count_stat(id, Kind::Dropped, stack.item, stack.count);
        self.award_custom(id, "drop", 1);
        self.throw(id, stack);
    }

    /// Свой счетчик ванили по имени без пространства (`Stats.CUSTOM`).
    pub(super) fn award_custom(&mut self, id: u64, name: &str, count: i32) {
        if let Ok(value) = self.shared.registries.id("custom_stat", &full_id(name)) {
            self.count_stat(id, Kind::Custom, value, count);
        }
    }

    pub(super) fn reset_custom(&mut self, id: u64, name: &str) {
        let found = self.shared.registries.id("custom_stat", &full_id(name));
        let (Ok(value), Some(player)) = (found, self.players.get_mut(&id)) else {
            return;
        };
        player.stats.reset((Kind::Custom, value));
        self.score_stat(id, Kind::Custom, value, None);
    }

    /// Меняет цели табло с этим критерием; без прибавки счет сбрасывается.
    fn score_stat(&mut self, id: u64, kind: Kind, value: i32, count: Option<i32>) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let mut board = self.table();
        if !board.watches_stats() {
            return;
        }
        let entries = self.shared.registries.entries(kind.registry());
        let Some((key, _)) = entries.into_iter().find(|e| e.1 == value) else {
            return;
        };
        let name = player.name.clone();
        let shown = board.shown_name(&name, Text::literal(name.clone())).tag();
        board.for_criteria(&criterion(kind, key), &name, Some(&shown), |score| {
            score.value = count.map_or(0, |count| score.value.saturating_add(count));
        });
    }

    /// Счетчики времени и путь верхом, раз в тик.
    pub(super) fn tick_stats(&mut self) {
        let registries = &self.shared.registries;
        let keys = TICKING.map(|name| registries.id("custom_stat", name).ok());
        let mut rides = Vec::new();
        let mut counted = Vec::new();
        for (&id, player) in &mut self.players {
            let alive = player.vitals.alive();
            let due = [true, true, alive, player.sneaking, !player.lying()];
            for (key, due) in keys.iter().zip(due) {
                if let (Some(key), true) = (*key, due) {
                    player.stats.add((Kind::Custom, key), 1);
                    counted.push((id, key));
                }
            }
            let seat = player.riding.map(|_| player.position);
            let before = std::mem::replace(&mut player.stats.seat, seat);
            if let (Some(vehicle), Some(from), Some(to)) = (player.riding, before, seat) {
                let square = (0..3).map(|a| (to[a] - from[a]).powi(2)).sum::<f64>();
                if square > 0.0 {
                    rides.push((id, vehicle, centimetres(square)));
                }
            }
        }
        if self.table().watches_stats() {
            for (id, key) in counted {
                self.score_stat(id, Kind::Custom, key, Some(1));
            }
        }
        for (id, vehicle, distance) in rides {
            if let Some(name) = self.ride_stat(vehicle) {
                self.award_custom(id, name, distance);
            }
        }
    }

    /// Каким счетчиком идет путь на этом транспорте.
    fn ride_stat(&self, vehicle: i32) -> Option<&'static str> {
        if self.carts.get(&vehicle).is_some() {
            return Some("minecart_one_cm");
        }
        if self.boats.get(&vehicle).is_some() {
            return Some("boat_one_cm");
        }
        Some(
            match self
                .mob_kind_name(vehicle)?
                .trim_start_matches("minecraft:")
            {
                "pig" => "pig_one_cm",
                "strider" => "strider_one_cm",
                "happy_ghast" => "happy_ghast_one_cm",
                "horse" | "donkey" | "mule" | "skeleton_horse" | "zombie_horse" | "llama"
                | "trader_llama" | "camel" | "camel_husk" => "horse_one_cm",
                "nautilus" | "zombie_nautilus" => "nautilus_one_cm",
                _ => return None,
            },
        )
    }

    /// `checkMovementStatistics`: пройденное за пакет движения и прыжок.
    pub(super) fn movement_stats(
        &mut self,
        id: u64,
        from: [f64; 3],
        was_on_ground: bool,
        (wet, under_water): (bool, bool),
    ) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let to = player.position;
        let [dx, dy, dz] = [0, 1, 2].map(|i| to[i] - from[i]);
        if dx == 0.0 && dy == 0.0 && dz == 0.0 {
            return;
        }
        let (on_ground, sprinting) = (player.on_ground, player.sprinting);
        let (sneaking, gliding) = (player.sneaking, player.gliding);
        let swimming = !player.flying && sprinting && (under_water || player.stats.swimming && wet);
        if was_on_ground && !on_ground && dy > 0.0 {
            self.award_custom(id, "jump", 1);
        }
        let full = centimetres(dx * dx + dy * dy + dz * dz);
        let flat = centimetres(dx * dx + dz * dz);
        let (name, distance) = if swimming {
            ("swim_one_cm", full)
        } else if under_water {
            ("walk_under_water_one_cm", full)
        } else if wet {
            ("walk_on_water_one_cm", flat)
        } else if self.climbable(to) {
            ("climb_one_cm", (dy * 100.0).round() as i32)
        } else if on_ground && sprinting {
            ("sprint_one_cm", flat)
        } else if on_ground && sneaking {
            ("crouch_one_cm", flat)
        } else if on_ground {
            ("walk_one_cm", flat)
        } else if gliding {
            ("aviate_one_cm", full)
        } else {
            ("fly_one_cm", if flat > 25 { flat } else { 0 })
        };
        if distance > 0 {
            self.award_custom(id, name, distance);
        }
        if let Some(player) = self.players.get_mut(&id) {
            player.stats.swimming = swimming;
        }
    }

    /// Клиент открыл экран статистики.
    pub(super) fn send_stats(&mut self, id: u64) {
        let registries = &self.shared.registries;
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let entries: Vec<(i32, i32, i32)> = player
            .stats
            .take_dirty()
            .into_iter()
            .filter_map(|((kind, value), count)| {
                let kind = registries.id("stat_type", kind.name()).ok()?;
                Some((kind, value, count))
            })
            .collect();
        player.out.packet(play::award_stats(&entries));
    }
}
