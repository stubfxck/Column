//! Уход за животными: кормление, детеныши и разведение (`Animal`, `AgeableMob`), стрижка овец,
//! дойка коров и цыплята из яиц.

use column_protocol::clientbound::play;
use column_worldgen::features::level::BlockView;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use crate::advancements::{Event, Subject};
use super::{Mob, cell, squared, tame};
use crate::game::Game;
use crate::game::actions::{HOTBAR, OFFHAND, chunk_of_block, eye_position};
use crate::game::survival::SPECTATOR;
use crate::items::Stack;
use crate::mobs::Kind;
use crate::rules::Rule;

/// Возраст новорожденного: через двадцать минут вырастет.
const BABY: i32 = -24_000;
/// Сколько родители ждут до следующего потомства.
const REST: i32 = 6000;
/// Сколько животное ищет пару после корма.
const LOVE: i32 = 600;
/// Сколько тиков пара идет друг к другу, прежде чем появится детеныш.
const COURTSHIP: i32 = 60;
/// Событие сущности: сердечки.
const HEARTS: u8 = 18;
/// Событие сущности: овца щиплет траву.
const GRAZE: u8 = 10;

/// Кого можно кормить и разводить.
const FARM: [&str; 15] = [
    "minecraft:cow",
    "minecraft:mooshroom",
    "minecraft:sheep",
    "minecraft:pig",
    "minecraft:chicken",
    "minecraft:rabbit",
    "minecraft:goat",
    "minecraft:fox",
    "minecraft:panda",
    "minecraft:ocelot",
    "minecraft:armadillo",
    "minecraft:hoglin",
    "minecraft:strider",
    "minecraft:camel",
    "minecraft:bee",
];

/// Что держат в шерсти: цвет и бит стрижки.
fn dye_color(item: &str) -> Option<u8> {
    let color = item.strip_prefix("minecraft:")?.strip_suffix("_dye")?;
    let found = super::COLORS.iter().position(|&c| c == color)?;
    Some(found as u8)
}

pub(super) fn wool(mob: &Mob) -> u8 {
    mob.color | u8::from(mob.sheared) << 4
}

impl Game<'_> {
    /// Ест ли этот вид такой предмет (теги `<вид>_food`).
    fn feeds(&self, kind: &Kind, item: i32) -> bool {
        if !FARM.contains(&kind.name.as_str()) {
            return false;
        }
        let name = kind.name.trim_start_matches("minecraft:");
        let name = if name == "mooshroom" { "cow" } else { name };
        let tag = format!("minecraft:{name}_food");
        let registries = &self.shared.registries;
        registries
            .tag("item", &tag)
            .is_some_and(|items| items.contains(&item))
    }

    /// Правый щелчок по существу.
    pub(in crate::game) fn interact(&mut self, id: u64, entity: i32, hand: i32, at: [f64; 3]) {
        if !self.entity_inside_border(entity) {
            return;
        }
        if self.board(id, entity)
            || self.use_cart(id, entity, hand)
            || self.use_knot(id, entity, hand)
        {
            return;
        }
        if self.decor.get(&entity).is_some() {
            self.use_decor(id, entity, hand, at);
            return;
        }
        let shared = self.shared;
        let Some(player) = self.players.get(&id) else {
            return;
        };
        if player.game_mode == SPECTATOR || !player.vitals.alive() || player.teleport.is_some() {
            return;
        }
        let slot = match hand {
            0 => HOTBAR + player.held,
            _ => OFFHAND,
        };
        let item = player.inventory[slot].as_ref().map(|s| s.item);
        let Some(mob) = self.mobs.get(&entity).filter(|m| m.alive()) else {
            return;
        };
        let kind = shared.kinds.get(mob.kind);
        let (min, max) = mob.bounds(kind);
        let eyes = eye_position(player);
        let gap: f64 = (0..3)
            .map(|a| (min[a] - eyes[a]).max(eyes[a] - max[a]).max(0.0).powi(2))
            .sum();
        let reach = if player.creative() { 8.0_f64 } else { 6.0 };
        if gap > reach * reach
            || self.tether(id, slot, entity)
            || self.villager_interact(id, entity)
            || self.pet_interact(id, slot, entity)
            || self.golem_interact(id, slot, entity)
            || self.mount_interact(id, slot, entity)
            || self.barter_interact(id, slot, entity)
            || self.cure_interact(id, slot, entity)
            || self.scoop(id, slot, entity)
        {
            return;
        }
        // tether и пустой рукой снимает поводок, остальному нужен предмет
        let Some(item) = item else {
            return;
        };
        let Some(mob) = self.mobs.get(&entity) else {
            return;
        };
        let name = shared.item_table.name(item);
        let grown = mob.growth >= 0;
        let sheep = kind.name == "minecraft:sheep";
        let cow = matches!(
            kind.name.as_str(),
            "minecraft:cow" | "minecraft:mooshroom" | "minecraft:goat"
        );
        if name == "minecraft:shears" && sheep {
            if grown && !mob.sheared {
                self.shear(id, slot, entity);
            }
        } else if let Some(color) = dye_color(name).filter(|_| sheep) {
            if !mob.sheared && color != mob.color {
                self.dye(id, slot, entity, color);
            }
        } else if name == "minecraft:shears" && kind.name == super::pests::BOGGED {
            if !mob.sheared {
                self.shear_bogged(id, slot, entity);
            }
        } else if name == "minecraft:shears" && kind.name == "minecraft:mooshroom" {
            if grown {
                self.pluck(id, slot, entity);
            }
        } else if name == "minecraft:bowl" && kind.name == "minecraft:mooshroom" {
            if grown {
                self.stew(id, slot, entity);
            }
        } else if name == "minecraft:brush" && kind.name == "minecraft:armadillo" {
            if grown {
                self.groom(id, slot, entity);
            }
        } else if name == "minecraft:bucket" && cow {
            if grown {
                self.milk(id, slot, entity);
            }
        } else if self.feeds(kind, item)
            || tame::tameable(kind) && mob.pet.owner.is_some() && self.food_of(kind, item)
        {
            self.feed(id, slot, entity);
        }
    }

    /// Взрослый, которому пора, влюбляется.
    pub(super) fn enamor(&mut self, id: u64, slot: usize, entity: i32) -> bool {
        let ready = self
            .mobs
            .get(&entity)
            .is_some_and(|m| m.growth == 0 && m.love <= 0);
        if ready {
            self.feed(id, slot, entity);
        }
        ready
    }

    /// Корм взрослому сулит потомство, детенышу прибавляет роста.
    fn feed(&mut self, id: u64, slot: usize, entity: i32) {
        let Some(mob) = self.mobs.get_mut(&entity) else {
            return;
        };
        if mob.growth == 0 && mob.love <= 0 {
            mob.love = LOVE;
            mob.fed_by = Some(id);
            let watchers = mob.watchers.clone();
            self.send_to_all(&watchers, &play::entity_event(entity, HEARTS));
        } else if mob.growth < 0 {
            // десятая часть оставшегося
            let seconds = (-mob.growth / 20) / 10;
            mob.growth = (mob.growth + seconds * 20).min(0);
        } else {
            return;
        }
        self.interacted(id, slot, entity);
        self.consume(id, slot);
    }

    /// Предмет в руке пригодился на существе.
    fn interacted(&mut self, id: u64, slot: usize, entity: i32) {
        let held = self.players.get(&id).and_then(|p| p.inventory[slot].as_ref());
        if let Some(item) = held.map(|s| s.item)
            && let Some(seen) = self.seen_mob(entity)
        {
            let subject = seen.subject();
            self.achieve(id, Event::Interacted { item, subject });
        }
    }

    /// Одна-три шерсти цвета овцы.
    fn shear(&mut self, id: u64, slot: usize, entity: i32) {
        self.shear_wool(entity);
        self.interacted(id, slot, entity);
        self.wear(id, slot, 1);
    }

    /// Ножницы раздатчика: стрижет взрослую овцу, если она задевает коробку.
    pub(in crate::game) fn shear_mob(
        &mut self,
        entity: i32,
        (low, high): ([f64; 3], [f64; 3]),
    ) -> bool {
        let fits = self.mobs.get(&entity).is_some_and(|mob| {
            let kind = self.shared.kinds.get(mob.kind);
            let (min, max) = mob.bounds(kind);
            kind.name == "minecraft:sheep"
                && mob.growth >= 0
                && !mob.sheared
                && (0..3).all(|a| min[a] < high[a] && max[a] > low[a])
        });
        if fits {
            self.shear_wool(entity);
        }
        fits
    }

    fn shear_wool(&mut self, entity: i32) {
        let Some(mob) = self.mobs.get_mut(&entity) else {
            return;
        };
        mob.sheared = true;
        let (position, color) = (mob.position, usize::from(mob.color));
        let wool = format!("minecraft:{}_wool", super::COLORS[color]);
        if let Ok(item) = self.shared.registries.id("item", &wool) {
            for _ in 0..1 + self.random.next_int_bounded(3) {
                let mut side = || f64::from(self.random.next_float() - 0.5) * 0.1;
                let velocity = [side(), 0.2, side()];
                let above = [position[0], position[1] + 1.0, position[2]];
                self.drop_item(above, velocity, Stack::new(item, 1), 10);
            }
        }
        self.sound_at(position, "minecraft:entity.sheep.shear", 1.0, 1.0, None);
    }

    fn dye(&mut self, id: u64, slot: usize, entity: i32, color: u8) {
        let Some(mob) = self.mobs.get_mut(&entity) else {
            return;
        };
        mob.color = color;
        let position = mob.position;
        self.interacted(id, slot, entity);
        self.consume(id, slot);
        self.sound_at(position, "minecraft:item.dye.use", 1.0, 1.0, None);
    }

    /// С болотника срезают два случайных гриба.
    fn shear_bogged(&mut self, id: u64, slot: usize, entity: i32) {
        let Some(mob) = self.mobs.get_mut(&entity) else {
            return;
        };
        mob.sheared = true;
        let position = mob.position;
        for _ in 0..2 {
            let mushroom = if self.random.next_bool() {
                "minecraft:brown_mushroom"
            } else {
                "minecraft:red_mushroom"
            };
            if let Ok(item) = self.shared.registries.id("item", mushroom) {
                let above = [position[0], position[1] + 1.9, position[2]];
                self.drop_item(above, [0.0, 0.2, 0.0], Stack::new(item, 1), 10);
            }
        }
        self.sound_at(position, "minecraft:entity.bogged.shear", 1.0, 1.0, None);
        self.wear(id, slot, 1);
    }

    /// Ножницы делают из грибной коровы обычную и пять грибов.
    fn pluck(&mut self, id: u64, slot: usize, entity: i32) {
        let shared = self.shared;
        let Some(cow) = shared.kinds.find("minecraft:cow") else {
            return;
        };
        let Some(old) = self.take_mob(entity) else {
            return;
        };
        let new = self.spawn_mob(cow, old.position, true);
        if let Some(mob) = self.mobs.get_mut(&new) {
            mob.yaw = old.yaw;
            mob.health = old.health.min(mob.health);
            mob.name = old.name.clone();
        }
        let brown = old.variant.as_deref().is_some_and(|v| v.ends_with("brown"));
        let mushroom = if brown {
            "minecraft:brown_mushroom"
        } else {
            "minecraft:red_mushroom"
        };
        if let Ok(item) = shared.registries.id("item", mushroom) {
            let above = [old.position[0], old.position[1] + 1.0, old.position[2]];
            self.drop_item(above, [0.0, 0.2, 0.0], Stack::new(item, 5), 10);
        }
        self.sound_at(old.position, "minecraft:entity.mooshroom.shear", 1.0, 1.0, None);
        self.wear(id, slot, 1);
    }

    fn stew(&mut self, id: u64, slot: usize, entity: i32) {
        let Some(position) = self.mobs.get(&entity).map(|mob| mob.position) else {
            return;
        };
        let Ok(stew) = self.shared.registries.id("item", "minecraft:mushroom_stew") else {
            return;
        };
        self.fill_bucket(id, slot, stew);
        self.sound_at(position, "minecraft:entity.mooshroom.milk", 1.0, 1.0, None);
    }

    /// Кисть снимает с броненосца щиток.
    fn groom(&mut self, id: u64, slot: usize, entity: i32) {
        let Some(position) = self.mobs.get(&entity).map(|mob| mob.position) else {
            return;
        };
        if let Ok(item) = self.shared.registries.id("item", "minecraft:armadillo_scute") {
            self.drop_item(position, [0.0, 0.2, 0.0], Stack::new(item, 1), 10);
        }
        self.sound_at(position, "minecraft:entity.armadillo.brush", 1.0, 1.0, None);
        self.wear(id, slot, 16);
    }

    /// Ведро становится ведром молока.
    fn milk(&mut self, id: u64, slot: usize, entity: i32) {
        let Some(position) = self.mobs.get(&entity).map(|mob| mob.position) else {
            return;
        };
        let Ok(milk) = self.shared.registries.id("item", "minecraft:milk_bucket") else {
            return;
        };
        self.fill_bucket(id, slot, milk);
        self.sound_at(position, "minecraft:entity.cow.milk", 1.0, 1.0, None);
    }

    /// Возраст и влюбленность идут своим чередом, стриженая овца ищет траву.
    pub(super) fn ripen(&mut self, id: i32, mob: &mut Mob, kind: &Kind, service: &ChunkService) {
        if mob.growth < 0 {
            mob.growth += 1;
            // выросшая черепаха роняет щиток
            if mob.growth == 0
                && kind.name == "minecraft:turtle"
                && self.shared.rules.on(Rule::MobDrops)
                && let Ok(item) = self.shared.registries.id("item", "minecraft:turtle_scute")
            {
                self.drop_item(mob.position, [0.0, 0.2, 0.0], Stack::new(item, 1), 10);
            }
        } else if mob.growth > 0 {
            mob.growth -= 1;
        }
        if mob.growth != 0 {
            mob.love = 0;
        }
        mob.love = (mob.love - 1).max(0);
        if kind.name != "minecraft:sheep" || !mob.sheared {
            return;
        }
        let odds = if mob.growth < 0 { 50 } else { 1000 };
        if self.random.next_int_bounded(odds) == 0 && self.graze(mob, service) {
            self.send_to_all(&mob.watchers, &play::entity_event(id, GRAZE));
            mob.sheared = false;
            if mob.growth < 0 {
                mob.growth = (mob.growth + 1200).min(0);
            }
        }
    }

    /// `EatBlockGoal`: трава на месте или дерн под ногами. Блок цел, если запрещен вред от мобов.
    fn graze(&mut self, mob: &Mob, service: &ChunkService) -> bool {
        let data = &self.shared.world.blocks;
        let here = cell(mob.position);
        let below = (here.0, here.1 - 1, here.2);
        let named = |state| data.reg.block_of(state).name.as_str();
        let (pos, state) = if named(self.block(here)) == "minecraft:short_grass" {
            (here, data.air)
        } else if named(self.block(below)) == "minecraft:grass_block" {
            let dirt = data.reg.default_state("minecraft:dirt");
            (below, dirt.unwrap_or(data.air))
        } else {
            return false;
        };
        if self.shared.rules.on(Rule::MobGriefing)
            && let Some((_, edited)) = service.edit(chunk_of_block(pos), |view| {
                view.set(pos.0, pos.1, pos.2, state)
            })
        {
            self.publish(edited);
        }
        true
    }

    /// `BreedGoal`: влюбленные одного вида сходятся, и рядом появляется детеныш. `true`, пока
    /// животное занято парой.
    pub(super) fn court(&mut self, id: i32, mob: &mut Mob, kind: &Kind) -> Option<[f64; 3]> {
        if mob.love <= 0 || mob.growth != 0 {
            mob.courting = 0;
            return None;
        }
        let low = mob.position.map(|v| v - 8.0);
        let high = mob.position.map(|v| v + 8.0);
        let partner = self
            .mobs
            .around(low, high)
            .into_iter()
            .filter_map(|other| {
                let mate = self.mobs.get(&other)?;
                let fits = mate.alive()
                    && (mate.kind == mob.kind || self.hybrids(kind, mate.kind))
                    && mate.love > 0
                    && mate.growth == 0
                    && mate.brain.panic == 0
                    // волки и кошки дают потомство только прирученными и стоя
                    && (!tame::tameable(kind) || mate.pet.owner.is_some() && !mate.pet.sitting);
                fits.then(|| (squared(mate.position, mob.position), other))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let Some((distance, other)) = partner else {
            mob.courting = 0;
            return None;
        };
        let at = self.mobs.get(&other)?.position;
        mob.courting += 1;
        if mob.courting >= COURTSHIP && distance < 9.0 {
            self.breed(id, mob, kind, other);
            return None;
        }
        Some(at)
    }

    fn hybrids(&self, kind: &Kind, other: usize) -> bool {
        let pair = [kind.name.as_str(), self.shared.kinds.get(other).name.as_str()];
        matches!(
            pair,
            ["minecraft:horse", "minecraft:donkey"] | ["minecraft:donkey", "minecraft:horse"]
        )
    }

    fn breed(&mut self, id: i32, mob: &mut Mob, kind: &Kind, other: i32) {
        let Some(partner) = self.mobs.get_mut(&other) else {
            return;
        };
        let mate_gait = partner.gait;
        partner.growth = REST;
        partner.love = 0;
        partner.courting = 0;
        let feeder = partner.fed_by.take().or(mob.fed_by.take());
        let inherited = partner.color;
        let (mate_pet, mate_variant) = (partner.pet, partner.variant.clone());
        let mixed = partner.kind != mob.kind;
        mob.growth = REST;
        mob.love = 0;
        mob.courting = 0;
        let own = self.random.next_int_bounded(2) == 0;
        let color = if own { mob.color } else { inherited };
        // хозяин детеныша тот же, ошейник и окрас от одного из родителей
        let mut pet = if own { mob.pet } else { mate_pet };
        pet.sitting = false;
        let variant = if own {
            mob.variant.clone()
        } else {
            mate_variant
        };
        if let Some(feeder) = feeder {
            let subject = Subject {
                variant: variant.as_deref(),
                baby: true,
                ..Subject::of(&kind.name)
            };
            self.achieve(feeder, Event::Bred(subject));
            self.award_custom(feeder, "animals_bred", 1);
        }
        // от лошади и осла родится мул
        let born = if mixed { "minecraft:mule" } else { &kind.name };
        if let Some(index) = self.shared.kinds.find(born) {
            let child = self.newborn(index, mob.position, color, pet, variant);
            // задатки лошадиных наследуются от родителей
            if let (Some(a), Some(b)) = (mob.gait, mate_gait) {
                let gait = super::pack::Gait::cross(a, b, &mut self.random);
                if let Some(baby) = self.mobs.get_mut(&child) {
                    baby.gait = Some(gait);
                    baby.health = gait.health;
                }
            }
        }
        self.send_to_all(&mob.watchers, &play::entity_event(id, HEARTS));
        if self.shared.rules.on(Rule::MobDrops) {
            let points = 1 + self.random.next_int_bounded(7);
            self.award(mob.position, points);
        }
    }

    /// Появляется детеныш.
    fn newborn(
        &mut self,
        kind: usize,
        position: [f64; 3],
        color: u8,
        pet: tame::Pet,
        variant: Option<String>,
    ) -> i32 {
        let id = self.spawn_mob(kind, position, false);
        let look = self.shared.kinds.get(kind);
        if let Some(baby) = self.mobs.get_mut(&id) {
            baby.growth = BABY;
            baby.color = color;
            baby.pet = pet;
            baby.persistent |= pet.owner.is_some();
            baby.health = tame::max_health(baby, look);
            if variant.is_some() {
                baby.variant = variant;
            }
        }
        id
    }

    /// Разбившееся яйцо: в одном случае из восьми цыпленок, изредка сразу четыре.
    pub(in crate::game) fn hatch(&mut self, position: [f64; 3]) {
        if self.random.next_int_bounded(8) != 0 {
            return;
        }
        let count = if self.random.next_int_bounded(32) == 0 {
            4
        } else {
            1
        };
        if let Some(chicken) = self.shared.kinds.find("minecraft:chicken") {
            for _ in 0..count {
                self.newborn(chicken, position, 0, tame::Pet::default(), None);
            }
        }
    }
}
