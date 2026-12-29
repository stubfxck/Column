//! Жители (`Villager`): край по биому, ремесло по свободному рабочему месту, распорядок дня,
//! запасы товара и торговля с игроком.

use column_protocol::clientbound::play;
use column_protocol::text::Text;
use column_worldgen::features::level::flag;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use super::{Mob, Wish, cell, facing, squared, turn};
use crate::Shared;
use crate::game::Game;
use crate::game::actions::chunk_of_block;
use crate::game::survival::SPECTATOR;
use crate::loot::Deal;
use crate::merchant::{self, Trade};
use crate::mobs::Kind;
use crate::placement::{self, Pos};

pub(super) const VILLAGER: &str = "minecraft:villager";
pub(super) const TRADER: &str = "minecraft:wandering_trader";
/// Ремесло бродячего торговца: своего у него нет, так его и отличают.
const WANDERER: &str = "wanderer";
/// Наборы его сделок по порядку.
const WARES: [&str; 3] = ["buying", "uncommon", "common"];
/// Что житель подбирает и сколько очков это стоит.
const MEALS: [(&str, i32); 4] = [
    ("minecraft:bread", 4),
    ("minecraft:carrot", 1),
    ("minecraft:potato", 1),
    ("minecraft:beetroot", 1),
];
/// Столько нужно для потомства, и больше не носят.
const FED: i32 = 12;
const FULL: i32 = 24;
/// Сколько тиков милуются, отдых родителей и возраст младенца.
const WOOING: i32 = 200;
const REST: i32 = 6000;
const INFANT: i32 = -24_000;
/// События сущности: сердечки и досада.
const LOVE: u8 = 12;
const ANGRY: u8 = 13;
/// Высота спящего над низом кровати (`setPosToBed`).
const ON_BED: f64 = 0.6875;
/// Как далеко ищут рабочее место, кровать и колокол.
const SEARCH: i32 = 48;
/// Тики от последней сделки до повышения и мотания головой.
const PROMOTION: i32 = 40;
const UNHAPPY: i32 = 40;
/// Опыт, нужный для следующей ступени.
const NEXT: [i32; 5] = [0, 10, 70, 150, 250];
/// Покачивание головой и довольные искры у клиента.
const PLEASED: u8 = 14;
/// Выпрямиться и лечь.
const STANDING: i32 = 0;
pub(super) const SLEEPING: i32 = 2;

/// Ремесла и блоки, за которыми их берут.
const JOBS: [(&str, &str); 13] = [
    ("armorer", "blast_furnace"),
    ("butcher", "smoker"),
    ("cartographer", "cartography_table"),
    ("cleric", "brewing_stand"),
    ("farmer", "composter"),
    ("fisherman", "barrel"),
    ("fletcher", "fletching_table"),
    ("leatherworker", "cauldron"),
    ("librarian", "lectern"),
    ("mason", "stonecutter"),
    ("shepherd", "loom"),
    ("toolsmith", "smithing_table"),
    ("weaponsmith", "grindstone"),
];

/// Набор сделок профессии на ее ступени.
fn trade_set(villager: &Villager) -> String {
    format!("minecraft:{}/level_{}", villager.profession, villager.level)
}

/// Ремесло, которое дает этот блок.
fn trade_of(block: &str) -> Option<&'static str> {
    let block = block.strip_prefix("minecraft:").unwrap_or(block);
    let block = if block.ends_with("cauldron") {
        "cauldron"
    } else {
        block
    };
    JOBS.iter().find(|(_, b)| *b == block).map(|(job, _)| *job)
}

/// `VillagerType.byBiome`: биом назван без пространства имен.
fn native(biome: &str) -> &'static str {
    match biome {
        "badlands" | "desert" | "eroded_badlands" | "wooded_badlands" => "minecraft:desert",
        "bamboo_jungle" | "jungle" | "sparse_jungle" => "minecraft:jungle",
        "savanna" | "savanna_plateau" | "windswept_savanna" => "minecraft:savanna",
        "deep_frozen_ocean" | "frozen_ocean" | "frozen_river" | "ice_spikes" | "snowy_beach"
        | "snowy_taiga" | "snowy_plains" | "grove" | "snowy_slopes" | "frozen_peaks"
        | "jagged_peaks" => "minecraft:snow",
        "swamp" | "mangrove_swamp" => "minecraft:swamp",
        "taiga"
        | "old_growth_pine_taiga"
        | "old_growth_spruce_taiga"
        | "windswept_forest"
        | "windswept_gravelly_hills"
        | "windswept_hills" => "minecraft:taiga",
        _ => "minecraft:plains",
    }
}

#[derive(Clone)]
pub(in crate::game) struct Villager {
    pub kind: String,
    /// Без пространства имен: `none`, `nitwit` или ремесло.
    pub profession: String,
    pub level: i32,
    pub xp: i32,
    pub trades: Vec<Trade>,
    job: Option<Pos>,
    /// Свободное место, к которому идет устраиваться.
    wanted: Option<Pos>,
    home: Option<Pos>,
    bell: Option<Pos>,
    pub customer: Option<u64>,
    restocks: i32,
    restocked: i64,
    day: i64,
    promotion: i32,
    pub unhappy: i32,
    pub sleeping: bool,
    worked: i64,
    /// Запас еды в очках, сколько тиков милуется, когда спал и когда видел голема.
    food: i32,
    courting: i32,
    slept: Option<i64>,
    golem_seen: Option<i64>,
    /// Бродячий торговец: сколько тиков ему еще гостить, ноль это без срока.
    pub(super) despawn: i32,
}

impl Default for Villager {
    fn default() -> Self {
        Self {
            kind: "minecraft:plains".into(),
            profession: "none".into(),
            level: 1,
            xp: 0,
            trades: Vec::new(),
            job: None,
            wanted: None,
            home: None,
            bell: None,
            customer: None,
            restocks: 0,
            restocked: 0,
            day: 0,
            promotion: 0,
            unhappy: 0,
            sleeping: false,
            worked: 0,
            food: 0,
            courting: 0,
            slept: None,
            golem_seen: None,
            despawn: 0,
        }
    }
}

/// Поля записи, которые сервер пишет за жителем сам.
pub(super) const FIELDS: [&str; 8] = [
    "VillagerData",
    "Offers",
    "Xp",
    "LastRestock",
    "RestocksToday",
    "Brain",
    "FoodLevel",
    "DespawnDelay",
];

fn memory(pos: Pos, dimension: &str) -> Tag {
    let value = Tag::Compound(vec![
        ("dimension".into(), Tag::String(dimension.into())),
        ("pos".into(), Tag::IntArray(vec![pos.0, pos.1, pos.2])),
    ]);
    Tag::Compound(vec![("value".into(), value)])
}

fn remembered(record: &Tag, name: &str) -> Option<Pos> {
    let memories = record.get("Brain")?.get("memories")?;
    match memories.get(name)?.get("value")?.get("pos")? {
        Tag::IntArray(v) if v.len() == 3 => Some((v[0], v[1], v[2])),
        _ => None,
    }
}

impl Villager {
    /// Житель, родившийся в этом биоме.
    pub(super) fn native_to(biome: &str) -> Self {
        Self {
            kind: native(biome).into(),
            ..Self::default()
        }
    }

    /// Край, ремесло и ступень: по ним клиент одевает жителя.
    pub(super) fn look(&self, shared: &Shared) -> play::EntityData {
        let id = |registry, name: &str| shared.registries.id(registry, name).unwrap_or(0);
        let profession = format!("minecraft:{}", self.profession);
        play::EntityData::Villager {
            kind: id("villager_type", &self.kind),
            profession: id("villager_profession", &profession),
            level: self.level,
        }
    }

    pub(super) fn wanderer() -> Self {
        Self {
            profession: WANDERER.into(),
            ..Self::default()
        }
    }

    pub(in crate::game) fn trader(&self) -> bool {
        self.profession == WANDERER
    }

    /// Держаться около этого места.
    pub(super) fn stay_near(&mut self, at: Pos) {
        self.home = Some(at);
    }

    /// Убавляет отсчет; `true`, когда торговцу пора уходить.
    pub(super) fn outstayed(&mut self) -> bool {
        if self.despawn > 0 && self.customer.is_none() {
            self.despawn -= 1;
            return self.despawn == 0;
        }
        false
    }

    /// Кровать, на которой житель сейчас спит.
    pub(super) fn lying(&self) -> Option<Pos> {
        self.home.filter(|_| self.sleeping)
    }

    pub(super) fn write(
        &self,
        items: &crate::items::Items,
        dimension: &str,
        own: &mut Vec<(&'static str, Tag)>,
    ) {
        if self.trader() {
            own.push(("DespawnDelay", Tag::Int(self.despawn)));
            if !self.trades.is_empty() {
                own.push(("Offers", merchant::write(items, &self.trades)));
            }
            return;
        }
        own.push(("FoodLevel", Tag::Byte(self.food as i8)));
        let data = vec![
            ("type".into(), Tag::String(self.kind.clone())),
            (
                "profession".into(),
                Tag::String(format!("minecraft:{}", self.profession)),
            ),
            ("level".into(), Tag::Int(self.level)),
        ];
        own.push(("VillagerData", Tag::Compound(data)));
        if !self.trades.is_empty() {
            own.push(("Offers", merchant::write(items, &self.trades)));
        }
        own.push(("Xp", Tag::Int(self.xp)));
        own.push(("LastRestock", Tag::Long(self.restocked)));
        own.push(("RestocksToday", Tag::Int(self.restocks)));
        let memories: Vec<(String, Tag)> = [
            ("minecraft:job_site", self.job),
            ("minecraft:home", self.home),
            ("minecraft:meeting_point", self.bell),
        ]
        .into_iter()
        .filter_map(|(name, pos)| Some((name.to_string(), memory(pos?, dimension))))
        .collect();
        if !memories.is_empty() {
            let brain = vec![("memories".to_string(), Tag::Compound(memories))];
            own.push(("Brain", Tag::Compound(brain)));
        }
    }

    pub(super) fn read(items: &crate::items::Items, record: &Tag) -> Self {
        let data = record.get("VillagerData");
        let text = |name: &str| data.and_then(|d| d.get(name)).and_then(Tag::as_str);
        let number = |name: &str| record.get(name).and_then(Tag::as_int).unwrap_or(0);
        let mut villager = Self::default();
        if let Some(kind) = text("type") {
            villager.kind = kind.to_string();
        }
        if let Some(job) = text("profession") {
            villager.profession = job.strip_prefix("minecraft:").unwrap_or(job).to_string();
        }
        let level = data.and_then(|d| d.get("level")).and_then(Tag::as_int);
        villager.level = level.unwrap_or(1).clamp(1, 5);
        villager.xp = number("Xp");
        villager.trades = record
            .get("Offers")
            .map_or_else(Vec::new, |offers| merchant::read(items, offers));
        villager.restocked = match record.get("LastRestock") {
            Some(Tag::Long(at)) => *at,
            _ => 0,
        };
        villager.restocks = number("RestocksToday");
        villager.food = number("FoodLevel").clamp(0, FULL);
        villager.despawn = number("DespawnDelay");
        villager.job = remembered(record, "minecraft:job_site");
        villager.home = remembered(record, "minecraft:home");
        villager.bell = remembered(record, "minecraft:meeting_point");
        villager
    }

    /// Имя окна и сообщений без бирки.
    pub(super) fn title(&self) -> Text {
        let key = if self.trader() {
            "entity.minecraft.wandering_trader".into()
        } else {
            format!("entity.minecraft.villager.{}", self.profession)
        };
        Text::translate(key, Vec::new())
    }

    fn jobless(&self) -> bool {
        self.profession == "none"
    }

    fn allowed_to_restock(&self, now: i64) -> bool {
        self.restocks == 0 || self.restocks < 2 && now > self.restocked + 2400
    }
}

impl Game<'_> {
    /// Ближайшие подходящие клетки с рабочими местами, кроватями и колоколами: чанки держат их
    /// список, перебора блоков нет.
    fn places(&self, center: [f64; 3], wanted: impl Fn(&str) -> bool) -> Vec<(f64, Pos)> {
        let (x, _, z) = cell(center);
        let blocks = &self.shared.world.blocks;
        let min_y = self.dimension.vert.min_y;
        let reach = (SEARCH >> 4) + 1;
        let mut found = Vec::new();
        for cx in (x >> 4) - reach..=(x >> 4) + reach {
            for cz in (z >> 4) - reach..=(z >> 4) + reach {
                let slot = self.slots.get(&(cx, cz));
                let Some(cached) = slot.and_then(|s| s.chunk.as_ref()) else {
                    continue;
                };
                let chunk = &cached.full.chunk;
                for at in chunk.poi_cells() {
                    let pos = (
                        (cx << 4) + (at & 15) as i32,
                        min_y + (at >> 8) as i32,
                        (cz << 4) + ((at >> 4) & 15) as i32,
                    );
                    let middle = [pos.0, pos.1, pos.2].map(|v| f64::from(v) + 0.5);
                    let distance = squared(middle, center);
                    if distance <= f64::from(SEARCH * SEARCH)
                        && wanted(blocks.reg.name(chunk.blocks[at]))
                    {
                        found.push((distance, pos));
                    }
                }
            }
        }
        found.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        found
    }

    /// Не занято ли место другим жителем.
    fn free(&self, pos: Pos) -> bool {
        let middle = [pos.0, pos.1, pos.2].map(f64::from);
        let low = middle.map(|v| v - f64::from(SEARCH));
        let high = middle.map(|v| v + f64::from(SEARCH));
        !self.mobs_around(low, high).into_iter().any(|id| {
            let other = self.mobs.get(&id).and_then(|m| m.villager.as_deref());
            other.is_some_and(|v| [v.job, v.wanted, v.home].contains(&Some(pos)))
        })
    }

    /// Что стоит в клетке.
    fn block_name(&self, pos: Pos) -> &str {
        self.shared.world.blocks.reg.name(self.block(pos))
    }

    fn is_poi(&self, pos: Pos) -> bool {
        self.shared.world.blocks.has(self.block(pos), flag::POI)
    }

    /// Раз в тик: заботы жителя и то, куда он идет.
    pub(super) fn villager_wish(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        service: &ChunkService,
        afraid: bool,
    ) -> Option<Wish> {
        let mut villager = mob.villager.take()?;
        let wish = self.live(id, mob, kind, &mut villager, service, afraid);
        mob.villager = Some(villager);
        wish
    }

    /// Пора ли спящему вставать; вставший тут же освобождает кровать.
    pub(super) fn restless(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        service: &ChunkService,
    ) -> bool {
        let Some(mut villager) = mob.villager.take() else {
            return false;
        };
        let hurt = mob.brain.panic > 0 || self.shy(id, mob, kind).is_some();
        let bed = villager
            .home
            .is_some_and(|h| !self.loaded_at(h) || self.block_name(h).ends_with("_bed"));
        let up = hurt || !bed || !self.night();
        if up {
            self.rise(id, mob, &mut villager, service);
        }
        mob.villager = Some(villager);
        up
    }

    fn night(&self) -> bool {
        !(10..12_000).contains(&self.day_time().rem_euclid(24_000))
    }

    fn loaded_at(&self, pos: Pos) -> bool {
        let slot = self.slots.get(&chunk_of_block(pos));
        slot.is_some_and(|s| s.chunk.is_some())
    }

    /// Забота и цель на этот тик; `None` значит, что житель убегает.
    fn live(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        villager: &mut Villager,
        service: &ChunkService,
        afraid: bool,
    ) -> Option<Wish> {
        villager.unhappy = (villager.unhappy - 1).max(0);
        let beat = mob.age + id;
        if beat % 20 == 0 && !villager.trader() {
            self.mind_places(mob, villager);
        }
        if let Some(customer) = villager.customer {
            if let Some(at) = self.still_trading(customer, id, mob) {
                let (yaw, _) = facing(mob.eyes(kind), at);
                mob.head = turn(mob.head, yaw, 10.0);
                mob.yaw = turn(mob.yaw, yaw, 5.0);
                mob.brain.path.clear();
                return Some(Wish::default());
            }
            villager.customer = None;
        }
        if villager.promotion > 0 {
            villager.promotion -= 1;
            if villager.promotion == 0 {
                self.promote(id, villager, mob.position);
            }
        }
        if beat % 100 == 0 && !villager.trader() {
            self.call_golem(mob, villager, afraid);
        }
        if afraid {
            return None;
        }
        if villager.trader() {
            // далеко от места, где объявился, не уходит
            let far = villager.home.filter(|h| {
                let at = [h.0, h.1, h.2].map(|v| f64::from(v) + 0.5);
                squared(at, mob.position) > 16.0 * 16.0
            });
            return Some(self.stroll(mob, kind, far, 8.0));
        }
        let time = self.day_time().rem_euclid(24_000);
        if mob.growth < 0 {
            return Some(self.stroll(mob, kind, None, 0.0));
        }
        if !self.night() {
            if let Some(wish) = self.forage(id, mob, kind, villager) {
                return Some(wish);
            }
            if let Some(wish) = self.woo(id, mob, kind, villager) {
                return Some(wish);
            }
        }
        if self.night() {
            if let Some(home) = villager.home {
                let middle = [home.0, home.1, home.2].map(|v| f64::from(v) + 0.5);
                let (dx, dz) = (middle[0] - mob.position[0], middle[2] - mob.position[2]);
                if dx.hypot(dz) < 1.8 && (middle[1] - mob.position[1]).abs() < 1.5 {
                    self.lie(id, mob, villager, home, service);
                    return Some(Wish::default());
                }
                return Some(self.stroll(mob, kind, Some(home), 1.2));
            }
            return Some(self.stroll(mob, kind, None, 0.0));
        }
        if let Some(wanted) = villager.wanted {
            return Some(self.apply_for_job(id, mob, kind, villager, wanted));
        }
        if (2_000..9_000).contains(&time)
            && let Some(job) = villager.job
        {
            let middle = [job.0, job.1, job.2].map(|v| f64::from(v) + 0.5);
            if squared(middle, mob.position) <= 1.73 * 1.73 {
                self.work(mob, villager, job);
                return Some(Wish::default());
            }
            return Some(self.stroll(mob, kind, Some(job), 1.5));
        }
        if (9_000..11_000).contains(&time)
            && let Some(bell) = villager.bell
        {
            return Some(self.stroll(mob, kind, Some(bell), 4.0));
        }
        Some(self.stroll(mob, kind, None, 0.0))
    }

    /// Идет к клетке, пока не окажется ближе `near`, а без цели прогуливается.
    fn stroll(&mut self, mob: &mut Mob, kind: &Kind, goal: Option<Pos>, near: f64) -> Wish {
        match goal {
            Some(goal) => {
                let at = [goal.0, goal.1, goal.2].map(|v| f64::from(v) + 0.5);
                if squared(at, mob.position) <= near * near {
                    mob.brain.path.clear();
                } else {
                    mob.brain.repath -= 1;
                    if mob.brain.repath <= 0 || mob.brain.path.is_empty() {
                        mob.brain.repath = 20;
                        mob.brain.path = self.find_path(mob.position, at, kind);
                    }
                    mob.brain.pace = 1.0;
                }
            }
            None => {
                if mob.brain.path.is_empty() && self.random.next_int_bounded(120) == 0 {
                    mob.brain.path = self.wander(mob, kind, None);
                    mob.brain.pace = 1.0;
                }
            }
        }
        let wish = self.follow_path(mob, kind);
        self.gaze(mob, kind, wish.speed > 0.0);
        wish
    }

    /// Раз в секунду: пропавшие места забываются, недостающие ищутся.
    fn mind_places(&mut self, mob: &Mob, villager: &mut Villager) {
        let gone = |game: &Self, pos: Pos| {
            let slot = game.slots.get(&chunk_of_block(pos));
            slot.is_some_and(|s| s.chunk.is_some()) && !game.is_poi(pos)
        };
        if villager.job.is_some_and(|p| gone(self, p)) {
            villager.job = None;
        }
        if villager.wanted.is_some_and(|p| gone(self, p)) {
            villager.wanted = None;
        }
        if villager.home.is_some_and(|p| gone(self, p)) {
            villager.home = None;
        }
        if villager.bell.is_some_and(|p| gone(self, p)) {
            villager.bell = None;
        }
        if mob.growth >= 0
            && villager.job.is_none()
            && villager.wanted.is_none()
            && villager.profession != "nitwit"
        {
            let own = (!villager.jobless()).then(|| villager.profession.clone());
            let fits = |name: &str| {
                trade_of(name).is_some_and(|job| own.as_deref().is_none_or(|own| own == job))
            };
            let found = self.places(mob.position, fits);
            villager.wanted = found.into_iter().map(|p| p.1).find(|&p| self.free(p));
        }
        // `ResetProfession`: без места, опыта и на первой ступени ремесло забывается
        let green = villager.xp == 0 && villager.level <= 1 && villager.profession != "nitwit";
        if villager.job.is_none() && green && !villager.jobless() {
            villager.profession = "none".into();
            villager.trades.clear();
        }
        if villager.home.is_none() {
            let beds = self.places(mob.position, |name| name.ends_with("_bed"));
            villager.home = beds.into_iter().map(|p| p.1).find(|&p| self.free(p));
        }
        if villager.bell.is_none() && (mob.age / 20) % 5 == 0 {
            let bells = self.places(mob.position, |name| name == "minecraft:bell");
            villager.bell = bells.first().map(|p| p.1);
        }
    }

    /// Подбирает еду с земли.
    fn forage(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        villager: &mut Villager,
    ) -> Option<Wish> {
        if villager.food >= FULL || (mob.age + id) % 5 != 0 {
            return None;
        }
        let meals: Vec<(i32, i32)> = MEALS
            .iter()
            .filter_map(|&(name, points)| Some((self.shared.item_table.id(name)?, points)))
            .collect();
        let low = mob.position.map(|v| v - 6.0);
        let high = mob.position.map(|v| v + 6.0);
        let found = self
            .drops
            .around(low, high)
            .into_iter()
            .filter_map(|drop| {
                let item = self.drops.get(&drop)?;
                let (min, max) = item.bounds();
                let at = [(min[0] + max[0]) / 2.0, min[1], (min[2] + max[2]) / 2.0];
                let points = meals.iter().find(|m| m.0 == item.stack().item)?.1;
                Some((squared(at, mob.position), drop, at, points))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))?;
        let (apart, drop, at, points) = found;
        if apart > 3.0 {
            return Some(self.approach(mob, kind, at));
        }
        let count = self.drops.get(&drop)?.stack().count;
        let wanted = ((FULL - villager.food + points - 1) / points).min(count);
        villager.food += wanted * points;
        if count > wanted {
            self.drops.get_mut(&drop)?.set_count(count - wanted);
        } else if let Some(gone) = self.drops.remove(&drop) {
            self.forget_drop(drop, &gone);
        }
        mob.persistent = true;
        Some(Wish::default())
    }

    /// `VillagerMakeLove`: двое сытых взрослых и свободная кровать дают младенца.
    fn woo(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        villager: &mut Villager,
    ) -> Option<Wish> {
        if villager.food < FED || mob.growth != 0 {
            villager.courting = 0;
            return None;
        }
        let ready = |m: &Mob| {
            m.alive()
                && m.growth == 0
                && m.villager
                    .as_ref()
                    .is_some_and(|v| v.food >= FED && !v.sleeping)
        };
        let low = mob.position.map(|v| v - 8.0);
        let high = mob.position.map(|v| v + 8.0);
        let partner = self
            .mobs_around(low, high)
            .into_iter()
            .filter_map(|other| {
                let mate = self.mobs.get(&other).filter(|m| ready(m))?;
                Some((squared(mate.position, mob.position), other, mate.position))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let Some((apart, other, at)) = partner else {
            villager.courting = 0;
            return None;
        };
        villager.courting += 1;
        if villager.courting % 40 == 1 {
            self.send_to_all(&mob.watchers, &play::entity_event(id, LOVE));
        }
        // ребенка заводит тот, у кого номер меньше
        if villager.courting >= WOOING && apart < 9.0 && id < other {
            villager.courting = 0;
            let beds = self.places(mob.position, |name| name.ends_with("_bed"));
            let spare = beds
                .into_iter()
                .map(|p| p.1)
                .any(|p| Some(p) != villager.home && self.free(p));
            if !spare {
                self.send_to_all(&mob.watchers, &play::entity_event(id, ANGRY));
                return Some(Wish::default());
            }
            villager.food -= FED;
            mob.growth = REST;
            if let Some(mate) = self.mobs.get_mut(&other) {
                mate.growth = REST;
                if let Some(mate) = mate.villager.as_mut() {
                    mate.food -= FED;
                    mate.courting = 0;
                }
            }
            let kind_index = mob.kind;
            let child = self.spawn_mob(kind_index, mob.position, true);
            if let Some(child) = self.mobs.get_mut(&child) {
                child.growth = INFANT;
            }
            return Some(Wish::default());
        }
        if apart > 2.0 {
            return Some(self.approach(mob, kind, at));
        }
        Some(Wish::default())
    }

    /// `spawnGolemIfNeeded`: выспавшиеся жители без голема рядом зовут его, впятером, а в
    /// страхе хватает троих.
    fn call_golem(&mut self, mob: &Mob, villager: &mut Villager, afraid: bool) {
        let now = self.game_time;
        let shared = self.shared;
        let Some(golem) = shared.kinds.find("minecraft:iron_golem") else {
            return;
        };
        let low = mob.position.map(|v| v - 16.0);
        let high = mob.position.map(|v| v + 16.0);
        if self.mobs_of(golem, low, high) > 0 {
            villager.golem_seen = Some(now);
            return;
        }
        // болтают не каждый раз
        if !afraid && self.random.next_int_bounded(10) != 0 {
            return;
        }
        let willing = |v: &Villager| {
            v.slept.is_some_and(|t| now - t < 24_000)
                && v.golem_seen.is_none_or(|t| now - t >= 600)
        };
        if !willing(villager) {
            return;
        }
        let low = mob.position.map(|v| v - 10.0);
        let high = mob.position.map(|v| v + 10.0);
        let others: Vec<i32> = self
            .mobs_around(low, high)
            .into_iter()
            .filter(|other| {
                self.mobs
                    .get(other)
                    .and_then(|m| m.villager.as_deref())
                    .is_some_and(willing)
            })
            .collect();
        let needed = if afraid { 3 } else { 5 };
        if others.len() + 1 < needed {
            return;
        }
        let look = shared.kinds.get(golem);
        for _ in 0..10 {
            let x = mob.position[0].floor() + f64::from(self.random.next_int_bounded(17) - 8) + 0.5;
            let z = mob.position[2].floor() + f64::from(self.random.next_int_bounded(17) - 8) + 0.5;
            let top = mob.position[1].floor() as i32 + 6;
            let floor = (top - 12..=top).rev().find(|&y| {
                let below = (x.floor() as i32, y - 1, z.floor() as i32);
                !self.solid_at([x, f64::from(y) + 0.5, z])
                    && !shared
                        .world
                        .blocks
                        .collision
                        .boxes(self.block(below), below)
                        .is_empty()
            });
            let Some(y) = floor else {
                continue;
            };
            let at = [x, f64::from(y), z];
            if !self.room_for(look.width, look.height, at) {
                continue;
            }
            self.spawn_mob(golem, at, true);
            villager.golem_seen = Some(now);
            for other in others {
                if let Some(v) = self.mobs.get_mut(&other).and_then(|m| m.villager.as_mut()) {
                    v.golem_seen = Some(now);
                }
            }
            return;
        }
    }

    /// Идет к свободному месту и, дойдя, берется за ремесло (`AssignProfessionFromJobSite`).
    fn apply_for_job(
        &mut self,
        id: i32,
        mob: &mut Mob,
        kind: &Kind,
        villager: &mut Villager,
        wanted: Pos,
    ) -> Wish {
        let middle = [wanted.0, wanted.1, wanted.2].map(|v| f64::from(v) + 0.5);
        if squared(middle, mob.position) > 4.0 {
            return self.stroll(mob, kind, Some(wanted), 1.5);
        }
        villager.wanted = None;
        let Some(job) = trade_of(self.block_name(wanted)) else {
            return Wish::default();
        };
        villager.job = Some(wanted);
        self.send_to_all(&mob.watchers, &play::entity_event(id, PLEASED));
        if villager.jobless() {
            villager.profession = job.into();
            villager.trades.clear();
            mob.persistent = true;
        }
        Wish::default()
    }

    /// Труд у рабочего места (`WorkAtPoi`): изредка звук и пополнение запасов.
    fn work(&mut self, mob: &mut Mob, villager: &mut Villager, job: Pos) {
        let middle = [job.0, job.1, job.2].map(|v| f64::from(v) + 0.5);
        let (yaw, _) = facing(mob.position, middle);
        mob.head = turn(mob.head, yaw, 10.0);
        if self.game_time - villager.worked < 300 || self.random.next_int_bounded(2) != 0 {
            return;
        }
        villager.worked = self.game_time;
        let sound = format!("minecraft:entity.villager.work_{}", villager.profession);
        self.sound_at(mob.position, &sound, 1.0, 1.0, None);
        if self.should_restock(villager) {
            self.restock(villager);
        }
    }

    fn should_restock(&mut self, villager: &mut Villager) -> bool {
        let now = self.game_time;
        let day = self.day_time().div_euclid(24_000);
        let mut fresh = now > villager.restocked + 12_000;
        fresh |= villager.day > 0 && day > villager.day;
        villager.day = day;
        if fresh {
            villager.restocked = now;
            // пропущенные за прошлый день пополнения учитываются в спросе
            let missed = 2 - villager.restocks;
            if missed > 0 {
                for trade in &mut villager.trades {
                    trade.uses = 0;
                }
                for _ in 0..missed {
                    villager.trades.iter_mut().for_each(Trade::update_demand);
                }
            }
            villager.restocks = 0;
        }
        villager.allowed_to_restock(now) && villager.trades.iter().any(|t| t.uses > 0)
    }

    fn restock(&mut self, villager: &mut Villager) {
        for trade in &mut villager.trades {
            trade.update_demand();
            trade.uses = 0;
        }
        villager.restocked = self.game_time;
        villager.restocks += 1;
    }

    /// Следующая ступень и ее сделки.
    fn promote(&mut self, id: i32, villager: &mut Villager, at: [f64; 3]) {
        villager.level = (villager.level + 1).min(5);
        let set = trade_set(villager);
        // набор с картами к постройкам ищет по миру: тик его не ждет, сделки придут потом
        if self.shared.loot.set_explores(&set) {
            let kind = villager.kind.clone();
            self.wanted_deals.push((id, set, kind, at));
        } else {
            self.new_trades(villager, at);
        }
    }

    /// Добавляет сделки нынешней ступени (`updateTrades`).
    fn new_trades(&mut self, villager: &mut Villager, at: [f64; 3]) {
        let sets = if villager.trader() {
            WARES
                .map(|w| format!("minecraft:wandering_trader/{w}"))
                .to_vec()
        } else {
            vec![trade_set(villager)]
        };
        let seed = self.shared.world.seed;
        let explore = self.explorer(at);
        let loot = &self.shared.loot;
        for set in sets {
            let deals = loot.deals(&set, &villager.kind, seed, Some(&explore));
            villager.trades.extend(deals.into_iter().map(Trade::new));
        }
    }

    /// Пришли сделки, заказанные поиском `job`.
    pub(in crate::game) fn take_deals(&mut self, job: u64, deals: &[Deal]) {
        let Some(at) = self.awaited_deals.iter().position(|&(j, _)| j == job) else {
            return;
        };
        let (_, id) = self.awaited_deals.swap_remove(at);
        let mob = self.mobs.get_mut(&id);
        let Some(villager) = mob.and_then(|m| m.villager.as_mut()) else {
            return;
        };
        let new = deals.iter().cloned().map(Trade::new);
        villager.trades.extend(new);
        if let Some(customer) = villager.customer {
            self.send_offers(customer, id);
        }
    }

    /// Ложится на кровать, если она свободна.
    fn lie(
        &mut self,
        id: i32,
        mob: &mut Mob,
        villager: &mut Villager,
        head: Pos,
        service: &ChunkService,
    ) {
        let data = &self.shared.world.blocks;
        if data.reg.property(self.block(head), "occupied") == Some("true") {
            return;
        }
        self.set_occupied(head, true, service);
        villager.sleeping = true;
        villager.slept = Some(self.game_time);
        mob.brain.path.clear();
        mob.position = [
            f64::from(head.0) + 0.5,
            f64::from(head.1) + ON_BED,
            f64::from(head.2) + 0.5,
        ];
        mob.velocity = [0.0; 3];
        let data = [
            play::EntityData::Pose(SLEEPING),
            play::EntityData::SleepingPos(Some(head)),
        ];
        self.send_to_all(&mob.watchers, &play::set_entity_data(id, &data));
    }

    /// Встает и освобождает кровать.
    pub(super) fn rise(
        &mut self,
        id: i32,
        mob: &mut Mob,
        villager: &mut Villager,
        service: &ChunkService,
    ) {
        villager.sleeping = false;
        let data = [
            play::EntityData::Pose(STANDING),
            play::EntityData::SleepingPos(None),
        ];
        self.send_to_all(&mob.watchers, &play::set_entity_data(id, &data));
        let Some(head) = villager
            .home
            .filter(|&h| self.block_name(h).ends_with("_bed"))
        else {
            return;
        };
        let blocks = &self.shared.world.blocks;
        let facing = placement::facing(blocks, self.block(head));
        self.set_occupied(head, false, service);
        let yaw = mob.yaw;
        let found = service.edit(chunk_of_block(head), |view| {
            placement::bed_stand_up(blocks, view, head, facing, yaw)
        });
        if let Some(stand) = found.and_then(|(stand, _)| stand) {
            mob.position = stand;
        }
    }

    /// Ему ли все еще открыто окно: не ушел ли игрок.
    fn still_trading(&self, player: u64, entity: i32, mob: &Mob) -> Option<[f64; 3]> {
        let player = self.players.get(&player)?;
        let open = self.trading_with(player) == Some(entity);
        let near = squared(player.position, mob.position) <= 10.0 * 10.0;
        let [x, y, z] = player.position;
        (open && near && player.game_mode != SPECTATOR).then_some([x, y + player.eye_height(), z])
    }

    /// Щелчок по жителю; `true`, если он потрачен.
    pub(super) fn villager_interact(&mut self, id: u64, entity: i32) -> bool {
        let Some(mob) = self.mobs.get(&entity) else {
            return false;
        };
        let Some(villager) = mob.villager.as_deref() else {
            return false;
        };
        if villager.customer.is_some() || villager.sleeping {
            return true;
        }
        let trader = !villager.jobless() && villager.profession != "nitwit";
        let grown = mob.growth >= 0;
        let position = mob.position;
        let mut villager = villager.clone();
        if trader && villager.trades.is_empty() {
            self.new_trades(&mut villager, position);
        }
        if !grown || villager.trades.is_empty() {
            villager.unhappy = UNHAPPY;
            self.sound_at(position, "minecraft:entity.villager.no", 1.0, 1.0, None);
        } else {
            villager.customer = Some(id);
            self.discount(id, &mut villager);
        }
        let open = villager.customer.is_some();
        let Some(mob) = self.mobs.get_mut(&entity) else {
            return true;
        };
        let title = mob.name.clone().map_or_else(|| villager.title(), Text::raw);
        mob.villager = Some(Box::new(villager));
        if open {
            self.open_trading(id, entity, title);
        }
        if grown {
            self.award_custom(id, "talked_to_villager", 1);
        }
        true
    }

    pub(in crate::game) fn wandering(&self, entity: i32) -> bool {
        let villager = self.mobs.get(&entity).and_then(|m| m.villager.as_ref());
        villager.is_some_and(|v| v.trader())
    }

    /// Стоит ли еще житель перед этим покупателем.
    pub(in crate::game) fn villager_serves(&self, entity: i32, player: u64) -> bool {
        self.mobs.get(&entity).is_some_and(|mob| {
            let villager = mob.villager.as_ref();
            mob.alive() && villager.is_some_and(|v| v.customer == Some(player))
        })
    }

    /// Покупатель закрыл окно.
    pub(in crate::game) fn dismiss_customer(&mut self, entity: i32, player: u64) {
        let mob = self.mobs.get_mut(&entity);
        let Some(villager) = mob.and_then(|m| m.villager.as_mut()) else {
            return;
        };
        if villager.customer == Some(player) {
            villager.customer = None;
            villager.trades.iter_mut().for_each(|t| t.special = 0);
        }
    }

    pub(in crate::game) fn trades_of(&self, entity: i32) -> Vec<Trade> {
        let mob = self.mobs.get(&entity);
        let villager = mob.and_then(|m| m.villager.as_ref());
        villager.map_or_else(Vec::new, |v| v.trades.clone())
    }

    /// Сделки для окна клиента, ступень и опыт.
    pub(in crate::game) fn offers_of(&self, entity: i32) -> Option<(Vec<play::Offer>, i32, i32)> {
        let villager = self.mobs.get(&entity)?.villager.as_ref()?;
        let items = &self.shared.item_table;
        let cost = |price: &crate::loot::Price, count: i32| {
            let potion = price.potion.as_deref();
            let component = potion.map(|p| self.shared.loot.potion_component(p));
            play::Cost {
                item: price.item,
                count,
                components: component.into_iter().collect(),
            }
        };
        let offers = villager
            .trades
            .iter()
            .map(|trade| play::Offer {
                buy: cost(&trade.deal.buy, trade.cost(items)),
                sell: trade.deal.sell.wire(),
                buy_b: trade.deal.buy_b.as_ref().map(|p| cost(p, p.count)),
                sold_out: trade.sold_out(),
                uses: trade.uses,
                max_uses: trade.deal.max_uses,
                xp: trade.deal.xp,
                special: trade.special,
                multiplier: trade.deal.multiplier,
                demand: trade.demand,
            })
            .collect();
        Some((offers, villager.level, villager.xp))
    }

    /// Возвращает жителю сделки после щелчка по окну и засчитывает прошедшие.
    pub(in crate::game) fn finish_trades(&mut self, id: u64, trades: Vec<Trade>, done: &[usize]) {
        let Some(entity) = self.players.get(&id).and_then(|p| self.trading_with(p)) else {
            return;
        };
        let mob = self.mobs.get_mut(&entity);
        let Some(villager) = mob.and_then(|m| m.villager.as_mut()) else {
            return;
        };
        villager.trades = trades;
        self.traded(entity, done);
        self.send_offers(id, entity);
    }

    /// Скидка герою деревни (`updateSpecialPrices`).
    fn discount(&mut self, player: u64, villager: &mut Villager) {
        let Some(player) = self.players.get(&player) else {
            return;
        };
        if villager.trader() {
            return;
        }
        let hero = self.amplifier(player, "minecraft:hero_of_the_village");
        for trade in &mut villager.trades {
            trade.special = hero.map_or(0, |amplifier| {
                let share = 0.3 + 0.0625 * f64::from(amplifier);
                let off = (share * f64::from(trade.deal.buy.count)).floor() as i32;
                -off.max(1)
            });
        }
    }

    /// Сделка прошла: опыт жителю и игроку, звук и очередь на повышение.
    fn traded(&mut self, entity: i32, done: &[usize]) {
        let Some(mob) = self.mobs.get_mut(&entity) else {
            return;
        };
        let position = mob.position;
        let Some(villager) = mob.villager.as_mut() else {
            return;
        };
        let mut rewards = Vec::new();
        for &index in done {
            let Some(trade) = villager.trades.get(index) else {
                continue;
            };
            villager.xp += trade.deal.xp;
            let ready = !villager.trader()
                && villager.level < 5
                && villager.xp >= NEXT[villager.level as usize];
            if ready {
                villager.promotion = PROMOTION;
            }
            rewards.push((trade.reward, ready));
        }
        for (reward, ready) in rewards {
            if reward {
                let mut points = 3 + self.random.next_int_bounded(4);
                if ready {
                    points += 5;
                }
                let [x, y, z] = position;
                self.award([x, y + 0.5, z], points);
            }
            self.sound_at(position, "minecraft:entity.villager.yes", 1.0, 1.0, None);
        }
    }
}
