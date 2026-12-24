//! Ведьма: бросает взрывные зелья и пьет свои (`Witch`, `RangedAttackGoal`).

use column_protocol::clientbound::play;
use column_protocol::item::ItemStack;
use column_protocol::wire::Writer;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;

use super::super::Game;
use super::super::projectiles::{Flies, Shot};
use super::{HOSTILE_SOUNDS, Mob, Wish, facing, squared, turn};
use crate::Shared;
use crate::items::Stack;
use crate::mobs::Kind;

/// Дальше этого ведьма не бросает.
const RADIUS: f64 = 10.0;
/// Пауза между бросками и сколько пьется зелье.
const BETWEEN: i32 = 60;
const DRINK: i32 = 32;
/// Три минуты действия ускорения и огнестойкости.
const LASTING: i32 = 3600;
/// Ускорение дает двадцать процентов.
const SWIFT: f64 = 1.2;
/// Событие сущности: фиолетовые искры над шляпой.
const SPARKLE: u8 = 15;
/// `Projectile.shoot` с неточностью 8.
const SCATTER: f64 = 0.017_227_5 * 8.0;

/// Что ведьма пьет.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Brew {
    Healing,
    Swiftness,
    FireResistance,
    WaterBreathing,
}

impl Brew {
    fn potion(self) -> &'static str {
        match self {
            Self::Healing => "minecraft:healing",
            Self::Swiftness => "minecraft:swiftness",
            Self::FireResistance => "minecraft:fire_resistance",
            Self::WaterBreathing => "minecraft:water_breathing",
        }
    }
}

/// Предмет `item` с зельем `potion`.
fn potion_item(shared: &Shared, item: &str, potion: &str) -> Option<Stack> {
    let item = shared.registries.id("item", item).ok()?;
    let number = shared.registries.id("potion", potion).ok()?;
    let table = &shared.item_table;
    let kind = table.component_kind("minecraft:potion_contents")?;
    let mut w = Writer::new();
    w.bool(true);
    w.varint(number);
    w.bool(false);
    w.varint(0);
    w.bool(false);
    let tag = Tag::Compound(vec![("potion".into(), Tag::String(potion.into()))]);
    let mut stack = Stack::new(item, 1);
    table.set_component(&mut stack, kind, Some((w.into_vec(), tag)));
    Some(stack)
}

/// Что у ведьмы в руке: склянка, пока она пьет.
pub(super) fn held(shared: &Shared, mob: &Mob) -> Option<ItemStack> {
    let (brew, _) = mob.brain.drinking?;
    potion_item(shared, "minecraft:potion", brew.potion()).map(|s| s.wire())
}

impl Game<'_> {
    /// Тик ведьмы: пить, целиться, бросать.
    pub(super) fn witch(&mut self, id: i32, mob: &mut Mob, kind: &Kind) -> Wish {
        self.mutter(mob, kind);
        self.sip(mob, kind);
        if self.random.next_float() < 7.5e-4 {
            self.send_to_all(&mob.watchers, &play::entity_event(id, SPARKLE));
        }
        self.keep_prey(id, mob, kind, None);
        let prey = mob
            .brain
            .target
            .and_then(|t| self.prey(t).map(|at| (t, at)));
        let mut wish = match prey {
            Some((target, at)) => self.lob(mob, kind, target, at),
            None => {
                mob.brain.seen = 0;
                self.roam(mob, kind)
            }
        };
        if mob.brain.drinking.is_some() {
            // пьющая стоит на месте
            wish = Wish::default();
        } else if mob.brain.hasted > 0 {
            wish.speed *= SWIFT;
        }
        wish
    }

    /// Выбирает и допивает зелье.
    fn sip(&mut self, mob: &mut Mob, kind: &Kind) {
        mob.brain.hasted = (mob.brain.hasted - 1).max(0);
        mob.brain.fireproof = (mob.brain.fireproof - 1).max(0);
        if let Some((brew, left)) = mob.brain.drinking {
            if left > 0 {
                mob.brain.drinking = Some((brew, left - 1));
                return;
            }
            mob.brain.drinking = None;
            match brew {
                Brew::Healing => mob.health = (mob.health + 4.0).min(kind.health),
                Brew::Swiftness => mob.brain.hasted = LASTING,
                Brew::FireResistance => mob.brain.fireproof = LASTING,
                Brew::WaterBreathing => {}
            }
            return;
        }
        let far = mob
            .brain
            .target
            .and_then(|t| self.prey(t))
            .is_some_and(|at| squared(at, mob.position) > 121.0);
        let brew = if self.random.next_float() < 0.15 && self.head_under_water(mob, kind) {
            Brew::WaterBreathing
        } else if self.random.next_float() < 0.15 && mob.fire > 0 && mob.brain.fireproof == 0 {
            Brew::FireResistance
        } else if self.random.next_float() < 0.05 && mob.health < kind.health {
            Brew::Healing
        } else if self.random.next_float() < 0.5 && far && mob.brain.hasted == 0 {
            Brew::Swiftness
        } else {
            return;
        };
        mob.brain.drinking = Some((brew, DRINK));
        let pitch = 0.8 + self.random.next_float() * 0.4;
        self.sound_from(
            mob.position,
            "minecraft:entity.witch.drink",
            HOSTILE_SOUNDS,
            1.0,
            pitch,
            None,
        );
    }

    fn head_under_water(&self, mob: &Mob, kind: &Kind) -> bool {
        let eyes = mob.eyes(kind);
        let at = eyes.map(|v| v.floor() as i32);
        let state = self.block((at[0], at[1], at[2]));
        let water = column_worldgen::features::level::flag::WATER;
        self.shared.world.blocks.has(state, water)
    }

    /// `RangedAttackGoal`: подходит и бросает раз в три секунды.
    fn lob(&mut self, mob: &mut Mob, kind: &Kind, target: u64, at: [f64; 3]) -> Wish {
        let player = &self.players[&target];
        let eyes = [at[0], at[1] + player.eye_height(), at[2]];
        let visible = self.sees(mob.eyes(kind), eyes);
        mob.brain.seen = if visible { mob.brain.seen + 1 } else { 0 };
        let apart = squared(at, mob.position);
        let (yaw, pitch) = facing(mob.eyes(kind), eyes);
        mob.head = turn(mob.head, yaw, 30.0);
        mob.pitch = pitch.clamp(-30.0, 30.0);
        let wish = if apart <= RADIUS * RADIUS && mob.brain.seen >= 5 {
            mob.brain.path.clear();
            mob.yaw = turn(mob.yaw, yaw, 30.0);
            Wish::default()
        } else {
            self.approach(mob, kind, at)
        };
        mob.brain.reload -= 1;
        if mob.brain.reload == 0 && visible {
            if mob.brain.drinking.is_none() {
                self.throw_brew(mob, target, eyes);
            }
            mob.brain.reload = BETWEEN;
        } else if mob.brain.reload < 0 {
            mob.brain.reload = BETWEEN;
        }
        wish
    }

    /// `performRangedAttack`: какое зелье и куда.
    fn throw_brew(&mut self, mob: &Mob, target: u64, eyes: [f64; 3]) {
        let player = &self.players[&target];
        let moving = player.combat.movement();
        let [x, y, z] = mob.position;
        let way = [
            player.position[0] + moving[0] - x,
            eyes[1] - 1.1 - y,
            player.position[2] + moving[2] - z,
        ];
        let flat = way[0].hypot(way[2]);
        let lacks = |name: &str| self.amplifier(player, name).is_none();
        let healthy = player.vitals.health >= 8.0;
        let potion = if flat >= 8.0 && lacks("minecraft:slowness") {
            "minecraft:slowness"
        } else if healthy && lacks("minecraft:poison") {
            "minecraft:poison"
        } else if flat <= 3.0 && lacks("minecraft:weakness") && self.random.next_float() < 0.25 {
            "minecraft:weakness"
        } else {
            "minecraft:harming"
        };
        let Some(item) = potion_item(self.shared, "minecraft:splash_potion", potion) else {
            return;
        };
        let aim = [way[0], way[1] + flat * 0.2, way[2]];
        let length = aim.iter().map(|v| v * v).sum::<f64>().sqrt().max(1.0e-5);
        let power = if flat <= 2.0 { 0.45 } else { 0.75 };
        let velocity = aim.map(|v| {
            let noise = SCATTER * (self.random.next_double() - self.random.next_double());
            (v / length + noise) * power
        });
        let uuid = self.new_uuid();
        let from = mob.eyes(self.shared.kinds.get(mob.kind));
        let mut shot = Shot::new(Flies::Potion, uuid, [from[0], from[1] - 0.1, from[2]]);
        shot.launch(velocity);
        shot.owner = Some(mob.uuid);
        shot.item = Some(item);
        self.add_shot(shot);
        let pitch = 0.8 + self.random.next_float() * 0.4;
        self.sound_from(
            mob.position,
            "minecraft:entity.witch.throw",
            HOSTILE_SOUNDS,
            1.0,
            pitch,
            None,
        );
    }
}
