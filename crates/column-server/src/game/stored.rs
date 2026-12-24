//! Сущности на диске: предметы, сферы опыта, взведенный динамит и существа лежат в файлах своих
//! чанков, пока чанк не нужен. Записи, которых сервер не понимает, сохраняются как есть.

use std::collections::BTreeSet;
use std::path::PathBuf;

use column_protocol::clientbound::play;
use column_storage::EntityFiles;
use column_worldgen::fxhash::{FxHashMap, FxHashSet};
use column_worldgen::nbt::Tag;
use column_worldgen::service::ChunkPos;

use super::boats::{Boat, is_boat};
use super::carts::{Cart, is_cart};
use super::clouds::{CLOUD, Cloud, FIREBALL, Fireball};
use super::decor::Decor;
use super::dragon::{DRAGON, Dragon};
use super::drops::Dropped;
use super::grid::Placed;
use super::mobs::Mob;
use super::orbs::Orb;
use super::projectiles::{Flies, Shot};
use super::tnt::Lit;
use super::vehicles::{Rider, mob_riders};
use super::{Game, chunk_of};

/// Общие поля записи сущности (`Entity.saveWithoutId`).
pub(super) struct Common {
    pub uuid: u128,
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    pub on_ground: bool,
}

/// Метки `/tag` списком, как в поле `Tags`.
pub(super) fn tag_list(tags: &BTreeSet<String>) -> Tag {
    Tag::List(tags.iter().map(|t| Tag::String(t.clone())).collect())
}

pub(super) fn read_tags(record: &Tag) -> BTreeSet<String> {
    let list = record.get("Tags").and_then(Tag::as_list);
    let names = list.into_iter().flatten().filter_map(Tag::as_str);
    names.map(str::to_string).collect()
}

impl Common {
    pub(super) fn write(&self, id: &str, own: Vec<(&str, Tag)>) -> Tag {
        let vector = |v: [f64; 3]| Tag::List(v.map(Tag::Double).to_vec());
        let uuid = [96, 64, 32, 0].map(|shift| (self.uuid >> shift) as i32);
        let mut fields = vec![
            ("id", Tag::String(id.into())),
            ("Pos", vector(self.position)),
            ("Motion", vector(self.velocity)),
            (
                "Rotation",
                Tag::List(vec![Tag::Float(0.0), Tag::Float(0.0)]),
            ),
            ("fall_distance", Tag::Double(0.0)),
            ("Fire", Tag::Short(0)),
            ("Air", Tag::Short(300)),
            ("OnGround", Tag::Byte(i8::from(self.on_ground))),
            ("Invulnerable", Tag::Byte(0)),
            ("PortalCooldown", Tag::Int(0)),
            ("UUID", Tag::IntArray(uuid.to_vec())),
        ];
        fields.extend(own);
        Tag::Compound(
            fields
                .into_iter()
                .map(|(name, value)| (name.to_string(), value))
                .collect(),
        )
    }

    /// Поля записи помимо общих и названных в `own`: сервер их не понимает и хранит как есть.
    pub(super) fn foreign(tag: &Tag, own: &[&str]) -> Vec<(String, Tag)> {
        const SHARED: [&str; 11] = [
            "id",
            "Pos",
            "Motion",
            "Rotation",
            "fall_distance",
            "Fire",
            "Air",
            "OnGround",
            "Invulnerable",
            "PortalCooldown",
            "UUID",
        ];
        let Tag::Compound(fields) = tag else {
            return Vec::new();
        };
        let kept = fields
            .iter()
            .filter(|f| !SHARED.contains(&f.0.as_str()) && !own.contains(&f.0.as_str()));
        kept.cloned().collect()
    }

    /// `None`, если у записи нет годного места.
    pub(super) fn read(tag: &Tag) -> Option<Self> {
        let vector = |name: &str| {
            let list = tag.get(name)?.as_list()?;
            let [Tag::Double(x), Tag::Double(y), Tag::Double(z)] = list else {
                return None;
            };
            Some([*x, *y, *z]).filter(|v| v.iter().all(|a| a.is_finite()))
        };
        let uuid = match tag.get("UUID") {
            Some(Tag::IntArray(words)) if words.len() == 4 => words
                .iter()
                .fold(0, |all, &word| all << 32 | u128::from(word as u32)),
            _ => return None,
        };
        Some(Self {
            uuid,
            position: vector("Pos")?,
            velocity: vector("Motion").unwrap_or_default(),
            on_ground: tag.get("OnGround").and_then(Tag::as_int) == Some(1),
        })
    }
}

/// То, что поднято из файла чанка.
#[derive(Default)]
struct Kept {
    /// Чужие записи.
    foreign: Vec<Tag>,
    /// Есть ли у чанка запись в файле.
    written: bool,
}

pub(super) struct Stored {
    files: EntityFiles,
    chunks: FxHashMap<ChunkPos, Kept>,
}

impl Stored {
    pub(super) fn new(dir: PathBuf) -> Self {
        Self {
            files: EntityFiles::new(dir),
            chunks: FxHashMap::default(),
        }
    }
}

impl Game<'_> {
    /// Поднимает сущности чанка из файла; повторный вызов ничего не делает.
    pub(super) fn wake_entities(&mut self, pos: ChunkPos) {
        let Some(stored) = &mut self.stored else {
            return;
        };
        if stored.chunks.contains_key(&pos) {
            return;
        }
        let records = stored.files.read(pos).unwrap_or_else(|e| {
            eprintln!("{e}");
            Vec::new()
        });
        let mut kept = Kept {
            foreign: Vec::new(),
            written: !records.is_empty(),
        };
        for record in records {
            if !self.raise(&record) {
                kept.foreign.push(record);
            }
        }
        if let Some(stored) = &mut self.stored {
            stored.chunks.insert(pos, kept);
        }
    }

    /// Оживляет то, что постройки поставили в только что пришедший чанк. Незнакомые виды
    /// остаются записями и уходят в файл сущностей вместе с остальными.
    pub(super) fn wake_spawned(&mut self, pos: ChunkPos, records: Vec<Tag>) {
        for mut record in records {
            // номер у постройки не задан
            if let Tag::Compound(fields) = &mut record
                && !fields.iter().any(|f| f.0 == "UUID")
            {
                let uuid = self.new_uuid();
                let words = std::array::from_fn::<i32, 4, _>(|i| (uuid >> (96 - 32 * i)) as i32);
                fields.push(("UUID".into(), Tag::IntArray(words.to_vec())));
            }
            if !self.raise(&record)
                && let Some(stored) = &mut self.stored
            {
                let kept = stored.chunks.entry(pos).or_default();
                kept.foreign.push(record);
            }
        }
    }

    /// Оживляет сущность по ее записи. `false`, если такой сервер не знает или запись негодная.
    pub(super) fn raise(&mut self, record: &Tag) -> bool {
        let shared = self.shared;
        match record.get("id").and_then(Tag::as_str) {
            Some("minecraft:item") => Dropped::load(record, &shared.item_table)
                .map(|item| self.drops.insert(shared.entity_id(), item))
                .is_some(),
            Some("minecraft:experience_orb") => Orb::load(record)
                .map(|orb| self.orbs.insert(shared.entity_id(), orb))
                .is_some(),
            Some("minecraft:tnt") => Lit::load(record)
                .map(|lit| self.tnt.insert(shared.entity_id(), lit))
                .is_some(),
            Some(name) if Flies::from_name(name).is_some() => {
                Shot::load(record, &shared.item_table)
                    .map(|shot| self.shots.insert(shared.entity_id(), shot))
                    .is_some()
            }
            Some(DRAGON) => Dragon::load(record)
                .map(|dragon| self.add_dragon(dragon))
                .is_some(),
            Some(CLOUD) => {
                let effect = |name: &str| shared.effects.id(name);
                let color = |list: &[crate::effects::Instance]| self.effects_color(list);
                Cloud::load(record, effect, color)
                    .map(|cloud| self.clouds.insert(shared.entity_id(), cloud))
                    .is_some()
            }
            Some(FIREBALL) => Fireball::load(record)
                .map(|ball| self.fireballs.insert(shared.entity_id(), ball))
                .is_some(),
            Some(name) if is_boat(name) => Boat::load(record, &shared.item_table)
                .map(|boat| self.raise_boat(boat))
                .is_some(),
            Some(name) if is_cart(name) => Cart::load(record, &shared.item_table)
                .map(|cart| self.raise_cart(cart))
                .is_some(),
            Some(
                "minecraft:item_frame"
                | "minecraft:glow_item_frame"
                | "minecraft:painting"
                | "minecraft:armor_stand"
                | "minecraft:end_crystal",
            ) => {
                let uuid = Common::read(record).map(|c| c.uuid);
                uuid.and_then(|uuid| {
                    Decor::load(record, uuid, &shared.item_table, &shared.paintings)
                })
                .map(|decor| self.decor.insert(shared.entity_id(), decor))
                .is_some()
            }
            Some(name) => shared.kinds.find(name).is_some_and(|kind| {
                let Some(mob) =
                    Mob::load(record, kind, shared.kinds.get(kind), &shared.world.blocks)
                else {
                    return false;
                };
                self.mobs.insert(shared.entity_id(), mob);
                true
            }),
            None => false,
        }
    }

    /// Ставит лодку и сажает в нее тех пассажиров записи, которых сервер знает.
    fn raise_boat(&mut self, mut boat: Boat) {
        let id = self.shared.entity_id();
        let passengers = boat.take_passengers();
        let (seated, unknown) = self.raise_riders(id, passengers);
        for mob in seated {
            boat.mount(Rider::Mob(mob));
        }
        boat.keep_passengers(unknown);
        self.boats.insert(id, boat);
    }

    fn raise_cart(&mut self, mut cart: Cart) {
        let id = self.shared.entity_id();
        let passengers = cart.take_passengers();
        let (seated, unknown) = self.raise_riders(id, passengers);
        for mob in seated {
            cart.mount(Rider::Mob(mob));
        }
        cart.keep_passengers(unknown);
        self.carts.insert(id, cart);
    }

    /// Поднимает пассажиров транспорта `vehicle`: кого подняли и чьи записи остались.
    fn raise_riders(&mut self, vehicle: i32, records: Vec<Tag>) -> (Vec<i32>, Vec<Tag>) {
        let shared = self.shared;
        let (mut seated, mut unknown) = (Vec::new(), Vec::new());
        for record in records {
            let kind = record.get("id").and_then(Tag::as_str);
            let mob = kind.and_then(|name| {
                let kind = shared.kinds.find(name)?;
                Mob::load(&record, kind, shared.kinds.get(kind), &shared.world.blocks)
            });
            let Some(mut mob) = mob else {
                unknown.push(record);
                continue;
            };
            let entity = shared.entity_id();
            mob.riding = Some(vehicle);
            self.mobs.insert(entity, mob);
            seated.push(entity);
        }
        (seated, unknown)
    }

    /// Записи тех из существ, кто жив: они пишутся вместе с транспортом.
    fn aboard(&self, riders: impl Iterator<Item = i32>) -> Vec<Tag> {
        riders
            .filter_map(|m| {
                let mob = self.mobs.get(&m).filter(|m| m.alive())?;
                let shared = self.shared;
                Some(mob.save(shared.kinds.get(mob.kind), &shared.world.blocks))
            })
            .collect()
    }

    /// Чанки из `wanted`, в которых сейчас есть сущности, которые пора записать.
    fn occupied(&self, wanted: Option<&FxHashSet<ChunkPos>>) -> BTreeSet<ChunkPos> {
        let items = self.drops.iter().map(|(_, item)| item.position());
        let orbs = self.orbs.iter().map(|(_, orb)| orb.position());
        let tnt = self.tnt.values().map(Lit::position);
        let mobs = self.mobs.iter().map(|(_, mob)| mob.position());
        let shots = self.shots.values().map(Shot::position);
        let decor = self.decor.iter().map(|(_, decor)| decor.position());
        let boats = self.boats.iter().map(|(_, boat)| boat.position());
        let carts = self.carts.iter().map(|(_, cart)| cart.position());
        let dragons = self.dragons.values().map(|dragon| dragon.position);
        let clouds = self.clouds.values().map(Cloud::position);
        let balls = self.fireballs.values().map(Fireball::position);
        items
            .chain(orbs)
            .chain(tnt)
            .chain(mobs)
            .chain(shots)
            .chain(decor)
            .chain(boats)
            .chain(carts)
            .chain(dragons)
            .chain(clouds)
            .chain(balls)
            .map(chunk_of)
            .filter(|pos| wanted.is_none_or(|w| w.contains(pos)))
            .collect()
    }

    /// Пишет сущности чанков `wanted` (всех при `None`) в файлы.
    fn write_entities(&mut self, wanted: Option<&FxHashSet<ChunkPos>>) {
        if self.stored.is_none() {
            return;
        }
        // сначала старое из файла: иначе новое его затрет
        for pos in self.occupied(wanted) {
            self.wake_entities(pos);
        }
        let mut records: FxHashMap<ChunkPos, Vec<Tag>> = FxHashMap::default();
        let table = &self.shared.item_table;
        for (_, item) in self.drops.iter() {
            let pos = chunk_of(item.position());
            if wanted.is_none_or(|w| w.contains(&pos)) {
                records.entry(pos).or_default().push(item.save(table));
            }
        }
        for (_, orb) in self.orbs.iter() {
            let pos = chunk_of(orb.position());
            if wanted.is_none_or(|w| w.contains(&pos)) {
                records.entry(pos).or_default().push(orb.save());
            }
        }
        for lit in self.tnt.values() {
            let pos = chunk_of(lit.position());
            if wanted.is_none_or(|w| w.contains(&pos)) {
                records.entry(pos).or_default().push(lit.save());
            }
        }
        for (_, mob) in self.mobs.iter() {
            let pos = chunk_of(mob.position());
            // падающее замертво на диск не идет, а сидящие пишутся вместе с лодкой
            if mob.alive() && mob.riding.is_none() && wanted.is_none_or(|w| w.contains(&pos)) {
                let kind = self.shared.kinds.get(mob.kind);
                let blocks = &self.shared.world.blocks;
                records.entry(pos).or_default().push(mob.save(kind, blocks));
            }
        }
        for (_, decor) in self.decor.iter() {
            let pos = chunk_of(decor.position());
            if wanted.is_none_or(|w| w.contains(&pos)) {
                records.entry(pos).or_default().push(decor.save(table));
            }
        }
        for (_, boat) in self.boats.iter() {
            let pos = chunk_of(boat.position());
            if wanted.is_none_or(|w| w.contains(&pos)) {
                let aboard = self.aboard(boat.mob_riders());
                records
                    .entry(pos)
                    .or_default()
                    .push(boat.save(table, aboard));
            }
        }
        for (_, cart) in self.carts.iter() {
            let pos = chunk_of(cart.position());
            if wanted.is_none_or(|w| w.contains(&pos)) {
                let aboard = self.aboard(mob_riders(&cart.riders));
                records
                    .entry(pos)
                    .or_default()
                    .push(cart.save(table, aboard));
            }
        }
        for shot in self.shots.values() {
            let pos = chunk_of(shot.position());
            if wanted.is_none_or(|w| w.contains(&pos)) {
                records.entry(pos).or_default().push(shot.save(table));
            }
        }
        for dragon in self.dragons.values() {
            let pos = chunk_of(dragon.position);
            if wanted.is_none_or(|w| w.contains(&pos)) {
                records.entry(pos).or_default().push(dragon.save());
            }
        }
        let effects = &self.shared.effects;
        for cloud in self.clouds.values() {
            let pos = chunk_of(cloud.position());
            if wanted.is_none_or(|w| w.contains(&pos)) {
                let record = cloud.save(|effect| effects.name(effect));
                records.entry(pos).or_default().push(record);
            }
        }
        for ball in self.fireballs.values() {
            let pos = chunk_of(ball.position());
            if wanted.is_none_or(|w| w.contains(&pos)) {
                records.entry(pos).or_default().push(ball.save());
            }
        }
        let Some(stored) = &mut self.stored else {
            return;
        };
        for (&pos, kept) in &mut stored.chunks {
            if wanted.is_some_and(|w| !w.contains(&pos)) {
                continue;
            }
            let mut list = kept.foreign.clone();
            list.append(&mut records.remove(&pos).unwrap_or_default());
            if list.is_empty() && !kept.written {
                continue;
            }
            let written = !list.is_empty();
            match stored.files.write(pos, list) {
                Ok(()) => kept.written = written,
                Err(e) => eprintln!("{e}"),
            }
        }
    }

    /// Автосохранение и остановка.
    pub(super) fn save_entities(&mut self) {
        self.write_entities(None);
    }

    /// Чанки отпущены: их сущности уходят на диск и из памяти.
    pub(super) fn unload_entities(&mut self, gone: &FxHashSet<ChunkPos>) {
        self.write_entities(Some(gone));
        let Some(stored) = &mut self.stored else {
            return;
        };
        for pos in gone {
            stored.chunks.remove(pos);
        }
        let inside = |position: [f64; 3]| gone.contains(&chunk_of(position));
        let items: Vec<i32> = self
            .drops
            .iter()
            .filter(|(_, item)| inside(item.position()))
            .map(|(&id, _)| id)
            .collect();
        for id in items {
            if let Some(item) = self.drops.remove(&id) {
                self.forget_drop(id, &item);
            }
        }
        let orbs: Vec<i32> = self
            .orbs
            .iter()
            .filter(|(_, orb)| inside(orb.position()))
            .map(|(&id, _)| id)
            .collect();
        for id in orbs {
            if let Some(orb) = self.orbs.remove(&id) {
                self.forget_orb(id, &orb);
            }
        }
        let mobs: Vec<i32> = self
            .mobs
            .iter()
            .filter(|(_, mob)| mob.riding.is_none() && inside(mob.position()))
            .map(|(&id, _)| id)
            .collect();
        for id in mobs {
            if let Some(mob) = self.mobs.remove(&id) {
                self.send_to_all(&mob.watchers, &play::remove_entities(&[id]));
            }
        }
        let shots: Vec<i32> = self
            .shots
            .iter()
            .filter(|(_, shot)| inside(shot.position()))
            .map(|(&id, _)| id)
            .collect();
        for id in shots {
            if let Some(shot) = self.shots.remove(&id) {
                self.send_to_all(shot.watchers(), &play::remove_entities(&[id]));
            }
        }
        let decor: Vec<i32> = self
            .decor
            .iter()
            .filter(|(_, decor)| inside(decor.position()))
            .map(|(&id, _)| id)
            .collect();
        for id in decor {
            if let Some(decor) = self.decor.remove(&id) {
                self.send_to_all(decor.watchers(), &play::remove_entities(&[id]));
            }
        }
        let boats: Vec<i32> = self
            .boats
            .iter()
            .filter(|(_, boat)| inside(boat.position()))
            .map(|(&id, _)| id)
            .collect();
        for id in boats {
            self.unload_boat(id);
        }
        let carts: Vec<i32> = self
            .carts
            .iter()
            .filter(|(_, cart)| inside(cart.position()))
            .map(|(&id, _)| id)
            .collect();
        for id in carts {
            self.unload_cart(id);
        }
        let dragons: Vec<i32> = self
            .dragons
            .iter()
            .filter(|(_, dragon)| inside(dragon.position))
            .map(|(&id, _)| id)
            .collect();
        for id in dragons {
            self.discard_dragon(id);
        }
        let clouds: Vec<i32> = self
            .clouds
            .iter()
            .filter(|(_, cloud)| inside(cloud.position()))
            .map(|(&id, _)| id)
            .collect();
        for id in clouds {
            self.remove_cloud(id);
        }
        let balls: Vec<i32> = self
            .fireballs
            .iter()
            .filter(|(_, ball)| inside(ball.position()))
            .map(|(&id, _)| id)
            .collect();
        for id in balls {
            if let Some(ball) = self.fireballs.remove(&id) {
                self.send_to_all(ball.watchers(), &play::remove_entities(&[id]));
            }
        }
        let tnt: Vec<i32> = self
            .tnt
            .iter()
            .filter(|(_, lit)| inside(lit.position()))
            .map(|(&id, _)| id)
            .collect();
        for id in tnt {
            if let Some(lit) = self.tnt.remove(&id) {
                self.send_to_all(lit.watchers(), &play::remove_entities(&[id]));
            }
        }
    }
}
