//! Езда верхом: седло, посадка, управление всадником (свинья с морковкой на удочке, лавомерка с
//! грибом, лошади и верблюды), приручение лошади, которая сбрасывает, пока не смирится.

use column_protocol::clientbound::play;
use column_worldgen::random::Random;

use super::{Game, Mob};
use crate::items::Stack;
use crate::mobs::Kind;

/// Событие сущности: дым отказа и сердечки согласия.
const SMOKE: u8 = 6;
const HEARTS: u8 = 7;
/// Предел норова: при нем лошадь смиряется наверняка.
const TEMPER: i32 = 100;

/// Лошадиные: приручаются, носят седло и слушаются всадника.
pub(super) fn horse(kind: &Kind) -> bool {
    matches!(
        kind.name.as_str(),
        "minecraft:horse"
            | "minecraft:donkey"
            | "minecraft:mule"
            | "minecraft:skeleton_horse"
            | "minecraft:zombie_horse"
    )
}

fn saddled_kind(kind: &Kind) -> bool {
    horse(kind)
        || matches!(
            kind.name.as_str(),
            "minecraft:pig" | "minecraft:strider" | "minecraft:camel"
        )
}

fn ridden_kind(kind: &Kind) -> bool {
    saddled_kind(kind)
        || matches!(
            kind.name.as_str(),
            "minecraft:llama" | "minecraft:trader_llama"
        )
}

impl Game<'_> {
    fn held_name(&self, id: u64, slot: usize) -> &str {
        let held = self
            .players
            .get(&id)
            .and_then(|p| p.inventory[slot].as_ref());
        held.map_or("", |s| self.shared.item_table.name(s.item))
    }

    /// Щелчок по тому, на ком ездят: надеть седло, задобрить или сесть.
    pub(super) fn mount_interact(&mut self, id: u64, slot: usize, entity: i32) -> bool {
        let shared = self.shared;
        let item = self.held_name(id, slot).to_string();
        let Some(mob) = self
            .mobs
            .get(&entity)
            .filter(|m| m.alive() && m.growth >= 0)
        else {
            return false;
        };
        let kind = shared.kinds.get(mob.kind);
        if !ridden_kind(kind) {
            return false;
        }
        let (tamed, saddled, taken, position) =
            (mob.tamed, mob.saddled, mob.rider.is_some(), mob.position);
        let wild = horse(kind) && !tamed;
        // прирученных разводят: лошадей и ослов золотом, лам снопом сена
        let dainty = match kind.name.as_str() {
            "minecraft:horse" | "minecraft:donkey" => matches!(
                item.as_str(),
                "minecraft:golden_carrot"
                    | "minecraft:golden_apple"
                    | "minecraft:enchanted_golden_apple"
            ),
            "minecraft:llama" | "minecraft:trader_llama" => item == "minecraft:hay_block",
            _ => false,
        };
        if tamed && dainty && self.enamor(id, slot, entity) {
            return true;
        }
        if item == "minecraft:saddle" && saddled_kind(kind) && !saddled && !wild {
            if let Some(mob) = self.mobs.get_mut(&entity) {
                mob.saddled = true;
                mob.persistent = true;
            }
            let sound = if kind.name == "minecraft:pig" {
                "minecraft:entity.pig.saddle"
            } else {
                "minecraft:entity.horse.saddle"
            };
            self.sound_at(position, sound, 0.5, 1.0, None);
            self.consume(id, slot);
            return true;
        }
        let sweets = [
            "minecraft:sugar",
            "minecraft:wheat",
            "minecraft:apple",
            "minecraft:golden_carrot",
            "minecraft:golden_apple",
        ];
        if wild && sweets.contains(&item.as_str()) {
            if let Some(mob) = self.mobs.get_mut(&entity) {
                mob.temper = (mob.temper + 5).min(TEMPER);
                mob.health = (mob.health + 2.0).min(kind.health);
            }
            self.consume(id, slot);
            return true;
        }
        // корм свинье и прочим идет в рот, а не под седло
        let feeding = !horse(kind) && !item.is_empty() && {
            let name = kind.name.trim_start_matches("minecraft:");
            let tag = format!("minecraft:{name}_food");
            shared
                .item_table
                .id(&item)
                .zip(shared.registries.tag("item", &tag))
                .is_some_and(|(held, food)| food.contains(&held))
        };
        let needs_saddle = matches!(kind.name.as_str(), "minecraft:pig" | "minecraft:strider");
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        if feeding
            || needs_saddle && !saddled
            || taken
            || player.sneaking
            || player.riding.is_some()
            || item == "minecraft:lead"
            || item == "minecraft:name_tag"
        {
            return false;
        }
        let entity_id = player.entity_id;
        player
            .out
            .packet(play::set_passengers(entity, &[entity_id]));
        if let Some(mob) = self.mobs.get_mut(&entity) {
            mob.rider = Some(id);
        }
        if let Some(player) = self.players.get_mut(&id) {
            player.riding = Some(entity);
            player.vitals.fall = 0.0;
        }
        true
    }

    /// Правит ли всадник сам: тогда существо не думает, а идет по его пакетам.
    fn reined(&self, id: u64, mob: &Mob, kind: &Kind) -> bool {
        let holds = |item: &str| {
            self.players.get(&id).is_some_and(|p| {
                [
                    crate::game::actions::HOTBAR + p.held,
                    crate::game::actions::OFFHAND,
                ]
                .into_iter()
                .any(|slot| {
                    p.inventory[slot]
                        .as_ref()
                        .is_some_and(|s| self.shared.item_table.name(s.item) == item)
                })
            })
        };
        mob.saddled
            && match kind.name.as_str() {
                "minecraft:pig" => holds("minecraft:carrot_on_a_stick"),
                "minecraft:strider" => holds("minecraft:warped_fungus_on_a_stick"),
                "minecraft:camel" => true,
                _ => horse(kind) && mob.tamed,
            }
    }

    /// Тик верхового: `true`, если им правят и самому ему идти не надо.
    pub(super) fn ride_tick(&mut self, entity: i32, mob: &mut Mob, kind: &Kind) -> bool {
        let Some(id) = mob.rider else {
            return false;
        };
        let seated = self
            .players
            .get(&id)
            .is_some_and(|p| p.riding == Some(entity) && p.vitals.alive());
        if !seated || !mob.alive() {
            mob.rider = None;
            if seated {
                self.unhorse(id, entity, mob, kind);
            }
            return false;
        }
        if horse(kind) && !mob.tamed && self.random.next_int_bounded(50) == 0 {
            if self.random.next_int_bounded(TEMPER) < mob.temper {
                mob.tamed = true;
                mob.persistent = true;
                self.send_to_all(&mob.watchers, &play::entity_event(entity, HEARTS));
            } else {
                mob.temper += 5;
                mob.rider = None;
                self.send_to_all(&mob.watchers, &play::entity_event(entity, SMOKE));
                self.voice(mob, kind, "angry");
                self.unhorse(id, entity, mob, kind);
                return false;
            }
        }
        let seat = [
            mob.position[0],
            mob.position[1] + kind.height * 0.75,
            mob.position[2],
        ];
        self.carry(crate::game::vehicles::Rider::Player(id), seat, mob.yaw);
        self.reined(id, mob, kind)
    }

    /// Всадник слезает: стоит сбоку от того, на ком сидел.
    fn unhorse(&mut self, id: u64, entity: i32, mob: &Mob, kind: &Kind) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.riding = None;
        player.out.packet(play::set_passengers(entity, &[]));
        let look = player.rotation;
        let (sin, cos) = f64::from(mob.yaw).to_radians().sin_cos();
        let side = kind.width / 2.0 + 0.4;
        let beside = [
            mob.position[0] + cos * side,
            mob.position[1],
            mob.position[2] + sin * side,
        ];
        let half = 0.3;
        let free = !self.stuck(
            [beside[0] - half, beside[1], beside[2] - half],
            [beside[0] + half, beside[1] + 1.8, beside[2] + half],
        );
        let landing = if free { beside } else { mob.position };
        self.teleport(id, landing, look);
    }

    /// Присед всадника. `false`, если сидит он не на существе.
    pub(in crate::game) fn dismount_mob(&mut self, id: u64, entity: i32) -> bool {
        let Some(mut mob) = self.mobs.remove(&entity) else {
            return false;
        };
        mob.rider = None;
        let kind = self.shared.kinds.get(mob.kind);
        self.unhorse(id, entity, &mob, kind);
        self.mobs.insert(entity, mob);
        true
    }

    /// `handleMoveVehicle` верхом. `false`, если правят не существом.
    pub(in crate::game) fn steer_mob(
        &mut self,
        id: u64,
        entity: i32,
        position: [f64; 3],
        yaw: f32,
        on_ground: bool,
    ) -> bool {
        let Some(mut mob) = self.mobs.remove(&entity) else {
            return false;
        };
        let kind = self.shared.kinds.get(mob.kind);
        let far: f64 = (0..3)
            .map(|a| (position[a] - mob.position[a]).powi(2))
            .sum();
        let finite = position.iter().all(|v| v.is_finite()) && yaw.is_finite();
        if mob.rider == Some(id) && finite && far <= 100.0 && self.reined(id, &mob, kind) {
            mob.stride = std::array::from_fn(|a| position[a] - mob.position[a]);
            mob.position = position;
            mob.yaw = yaw;
            mob.head = yaw;
            mob.on_ground = on_ground;
            mob.fall = 0.0;
            let seat = [position[0], position[1] + kind.height * 0.75, position[2]];
            self.carry(crate::game::vehicles::Rider::Player(id), seat, yaw);
        }
        self.mobs.insert(entity, mob);
        true
    }

    /// Седло падает вместе с погибшим.
    pub(super) fn drop_saddle(&mut self, mob: &Mob) {
        if mob.saddled
            && let Some(item) = self.shared.item_table.id("minecraft:saddle")
        {
            self.drop_item(mob.position, [0.0, 0.2, 0.0], Stack::new(item, 1), 10);
        }
    }
}
