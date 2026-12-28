//! Эффекты игроков: наложение и снятие, тик, атрибуты и то, что видит клиент
//! (`LivingEntity.addEffect`, `tickEffects`, `updateInvisibilityStatus`).

use crate::advancements::Event;
use super::entities::{gear, gear_slots};
use super::health::Cause;
use super::{Game, Player};
use crate::effects::{self, Consume, INFINITE, Instance, Modifier, Operation, Work};
use crate::items::Stack;
use column_protocol::clientbound::play;
use column_protocol::clientbound::play::EntityData;
use column_protocol::wire::Reader;
use column_worldgen::features::level::flag;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

/// Цвет брызг у склянки без эффектов (`BASE_POTION_COLOR`).
const WATER_COLOR: i32 = -13_083_194;

/// Как часто длящийся эффект напоминает о себе клиенту.
const REMINDED_EVERY: i32 = 600;
/// Прозрачность частиц фоновых эффектов (`MobEffect.AMBIENT_ALPHA`).
const AMBIENT_ALPHA: i32 = 38;
/// Добавка бега: клиент держит ее сам, но присланный атрибут должен ее нести.
/// Биты общих флагов сущности.
const INVISIBLE: u8 = 0x20;
const GLOWING: u8 = 0x40;
/// Частицы переноса вокруг того, кто съел плод хоруса.
const TELEPORT_PARTICLES: u8 = 46;
/// Эффект зловещего пузырька длится сто минут.
const OMEN_TICKS: i32 = 120_000;

/// Что клиент видит вокруг игрока: частицы и все ли они фоновые.
pub(super) type Haze = (Vec<(i32, Option<i32>)>, bool);

impl Game<'_> {
    pub(super) fn amplifier(&self, player: &Player, name: &str) -> Option<i32> {
        let effect = self.shared.effects.id(name)?;
        let found = player.vitals.effects.iter().find(|e| e.effect == effect);
        found.map(|e| e.amplifier)
    }

    /// Флаги невидимости и свечения от эффектов.
    fn aura(&self, player: &Player) -> u8 {
        let has = |name| self.amplifier(player, name).is_some();
        let invisible = u8::from(has("minecraft:invisibility")) * INVISIBLE;
        let glowing = u8::from(has("minecraft:glowing")) * GLOWING;
        invisible | glowing
    }

    /// Частицы эффектов игрока (`updateSynchronizedMobEffectParticles`).
    fn haze(&self, player: &Player) -> Haze {
        let visible = player.vitals.effects.iter().filter(|e| e.visible);
        // без эффектов клиент не считает их фоновыми
        let mut ambient = !player.vitals.effects.is_empty();
        let particles = visible
            .filter_map(|held| {
                ambient &= held.ambient;
                let particle = self.shared.effects.get(held.effect)?.particle;
                let alpha = if held.ambient { AMBIENT_ALPHA } else { 255 };
                let color = particle.color.map(|c| c & 0xFF_FFFF | alpha << 24);
                Some((particle.kind, color))
            })
            .collect();
        (particles, ambient)
    }

    fn send_effect(&self, player: &Player, held: &Instance, added: bool) {
        let flags = u8::from(held.ambient)
            | u8::from(held.visible) << 1
            | u8::from(held.icon) << 2
            | u8::from(added) << 3;
        player.out.packet(play::update_mob_effect(
            player.entity_id,
            held.effect,
            held.amplifier,
            held.duration,
            flags,
        ));
    }

    /// `addEffect`: `true`, если что-то изменилось.
    pub(super) fn add_effect(&mut self, id: u64, new: Instance) -> bool {
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        if !player.vitals.alive() {
            return false;
        }
        let kind = new.effect;
        let amplifier = new.amplifier;
        let effects = &mut player.vitals.effects;
        let (changed, added) = match effects.iter_mut().find(|e| e.effect == kind) {
            Some(held) => (held.update(&new), false),
            None => {
                effects.push(new);
                (true, true)
            }
        };
        if changed {
            let player = &self.players[&id];
            if let Some(held) = player.vitals.effects.iter().find(|e| e.effect == kind) {
                self.send_effect(player, held, added);
            }
            self.refit(id);
        }
        // `onEffectStarted`: поглощение дает сердца при каждом наложении
        let work = self.shared.effects.get(kind).map(|e| e.work);
        if work == Some(Work::Absorption)
            && let Some(player) = self.players.get_mut(&id)
        {
            let vitals = &mut player.vitals;
            let hearts = 4.0 * (amplifier + 1) as f32;
            vitals.absorption = vitals.absorption.max(hearts).min(vitals.max_absorption);
        }
        changed
    }

    pub(super) fn remove_effect(&mut self, id: u64, effect: i32) -> bool {
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        let held = player.vitals.effects.len();
        player.vitals.effects.retain(|e| e.effect != effect);
        if player.vitals.effects.len() == held {
            return false;
        }
        player
            .out
            .packet(play::remove_mob_effect(player.entity_id, effect));
        self.refit(id);
        true
    }

    pub(super) fn clear_effects(&mut self, id: u64) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let held: Vec<i32> = player.vitals.effects.iter().map(|e| e.effect).collect();
        for &effect in &held {
            self.remove_effect(id, effect);
        }
        !held.is_empty()
    }

    /// Добавки от эффектов, вещей в руках и на теле и бега; одноименные заменяют друг друга.
    fn modifiers(&self, player: &Player) -> Vec<Modifier> {
        let shared = self.shared;
        let mut all = Vec::new();
        for held in &player.vitals.effects {
            let own = shared.effects.get(held.effect);
            let level = f64::from(held.amplifier + 1);
            all.extend(
                own.into_iter()
                    .flat_map(|e| &e.modifiers)
                    .map(|m| Modifier {
                        amount: m.amount * level,
                        ..m.clone()
                    }),
            );
        }
        for (slot, at) in gear_slots(player).into_iter().enumerate() {
            let Some(stack) = &player.inventory[at] else {
                continue;
            };
            let own = shared.item_table.modifiers(stack.item).iter();
            let own = own.filter(|w| w.slots & (1 << slot) != 0);
            all.extend(own.map(|w| w.modifier.clone()));
            for (name, level) in shared.loot.enchantments(stack) {
                all.extend(shared.enchants.of(&name, level, slot));
                if player.vitals.soul.active {
                    all.extend(shared.enchants.located(&name, level, slot));
                }
            }
        }
        if player.sprinting
            && let Ok(attribute) = shared
                .registries
                .id("attribute", "minecraft:movement_speed")
        {
            all.push(Modifier {
                key: "minecraft:sprinting".to_string(),
                attribute,
                amount: f64::from(0.3_f32),
                operation: Operation::MultipliedTotal,
            });
        }
        all.extend(player.attributes.modifiers.iter().cloned());
        let mut unique: Vec<Modifier> = Vec::with_capacity(all.len());
        for new in all {
            unique.retain(|m| m.attribute != new.attribute || m.key != new.key);
            unique.push(new);
        }
        unique
    }

    /// Основа атрибута: заданная командой или обычная.
    pub(super) fn attribute_base(&self, player: &Player, kind: i32) -> f64 {
        let own = player.attributes.bases.get(&kind).copied();
        let usual = || self.shared.effects.attribute(kind).map(|(_, a)| a.base);
        own.or_else(usual).unwrap_or(0.0)
    }

    /// Добавки одного атрибута: имя, величина, действие.
    pub(super) fn attribute_modifiers(&self, player: &Player, kind: i32) -> Vec<Modifier> {
        let mut all = self.modifiers(player);
        all.retain(|m| m.attribute == kind);
        all
    }

    /// Атрибут игрока со всеми добавками.
    pub(super) fn attribute(&self, player: &Player, name: &str) -> f64 {
        let Ok(kind) = self.shared.registries.id("attribute", name) else {
            return 0.0;
        };
        let Some((_, mut attribute)) = self.shared.effects.attribute(kind) else {
            return 0.0;
        };
        attribute.base = self.attribute_base(player, kind);
        let own: Vec<_> = self
            .modifiers(player)
            .iter()
            .filter(|m| m.attribute == kind)
            .map(|m| (m.operation, m.amount))
            .collect();
        effects::value(&attribute, &own)
    }

    /// Пересчитывает то, что зависит от атрибутов, и рассылает изменившиеся.
    pub(super) fn refit(&mut self, id: u64) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let modifiers = self.modifiers(player);
        let table = &self.shared.effects;
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let vitals = &mut player.vitals;
        // атрибуты, которых добавки касаются сейчас или касались раньше
        let mut touched = std::mem::take(&mut vitals.touched);
        touched.extend(modifiers.iter().map(|m| m.attribute));
        touched.extend(player.attributes.bases.keys().copied());
        touched.sort_unstable();
        touched.dedup();

        let mut changed = Vec::new();
        for &kind in &touched {
            let Some((name, mut attribute)) = table.attribute(kind) else {
                continue;
            };
            if let Some(&base) = player.attributes.bases.get(&kind) {
                attribute.base = base;
            }
            let own = modifiers.iter().filter(|m| m.attribute == kind);
            let amounts: Vec<_> = own.clone().map(|m| (m.operation, m.amount)).collect();
            let value = effects::value(&attribute, &amounts);
            match name {
                "minecraft:max_health" => {
                    vitals.max_health = value as f32;
                    vitals.health = vitals.health.min(vitals.max_health);
                }
                "minecraft:max_absorption" => {
                    vitals.max_absorption = value as f32;
                    vitals.absorption = vitals.absorption.min(vitals.max_absorption);
                }
                "minecraft:safe_fall_distance" => vitals.safe_fall = value,
                "minecraft:burning_time" => vitals.burning = value,
                _ => {}
            }
            if !attribute.synced {
                continue;
            }
            let list: Vec<_> = own
                .map(|m| (m.key.clone(), m.amount, m.operation as u8))
                .collect();
            match vitals.sent_attributes.iter_mut().find(|a| a.0 == kind) {
                Some(sent) if sent.1 == attribute.base && sent.2 == list => {}
                Some(sent) => {
                    (sent.1, sent.2) = (attribute.base, list.clone());
                    changed.push((kind, attribute.base, list));
                }
                None => {
                    vitals.sent_attributes.push((kind, attribute.base, list.clone()));
                    changed.push((kind, attribute.base, list));
                }
            }
        }
        vitals.touched = touched;
        if !changed.is_empty() {
            let attributes: Vec<_> = changed
                .iter()
                .map(|(kind, base, list)| play::Attribute {
                    id: *kind,
                    base: *base,
                    modifiers: list.iter().map(|(k, a, o)| (k.as_str(), *a, *o)).collect(),
                })
                .collect();
            player
                .out
                .packet(play::update_attributes(player.entity_id, &attributes));
        }
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let (haze, aura) = (self.haze(player), self.aura(player));
        if let Some(player) = self.players.get_mut(&id) {
            player.vitals.haze = haze;
            player.vitals.aura = aura;
        }
    }

    /// Вещи и бег: сменились, значит атрибуты пора пересчитать (`detectEquipmentUpdates`).
    pub(super) fn watch_gear(&mut self, id: u64) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let slots = gear_slots(player);
        let held = slots.iter().zip(&player.vitals.gear);
        let same = held
            .into_iter()
            .all(|(&at, old)| player.inventory[at] == *old);
        if same && player.sprinting == player.vitals.sprinting {
            return;
        }
        player.vitals.gear = gear(player);
        player.vitals.sprinting = player.sprinting;
        self.refit(id);
    }

    /// Все эффекты заново: после входа, возрождения и перехода.
    pub(super) fn resend_effects(&mut self, id: u64) {
        self.refit(id);
        let Some(player) = self.players.get(&id) else {
            return;
        };
        for held in &player.vitals.effects {
            self.send_effect(player, held, false);
        }
    }

    /// Поля своих данных, которые меняются эффектами.
    pub(super) fn report_effects(&mut self, id: u64) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let flags = super::entities::flags(player);
        let absorption = player.vitals.absorption;
        let haze = player.vitals.haze.clone();
        let sent = &mut player.vitals.sent_effects;
        let mut data = Vec::new();
        if sent.haze != haze {
            data.push(EntityData::EffectParticles(haze.0.clone()));
            data.push(EntityData::EffectAmbient(haze.1));
            sent.haze = haze;
        }
        if sent.absorption != absorption {
            sent.absorption = absorption;
            data.push(EntityData::Absorption(absorption));
        }
        if sent.flags != flags {
            sent.flags = flags;
            data.push(EntityData::SharedFlags(flags));
        }
        if !data.is_empty() {
            player
                .out
                .packet(play::set_entity_data(player.entity_id, &data));
        }
    }

    /// `tickEffects` одного игрока.
    pub(super) fn tick_effects(&mut self, id: u64, service: &ChunkService) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.vitals.lived = player.vitals.lived.wrapping_add(1);
        let lived = player.vitals.lived;
        let held: Vec<i32> = player.vitals.effects.iter().map(|e| e.effect).collect();
        for kind in held {
            // действие предыдущего эффекта могло убить или все снять
            let Some(now) = self.players.get(&id).and_then(|p| {
                let found = p.vitals.effects.iter().find(|e| e.effect == kind);
                found.filter(|_| p.vitals.alive()).cloned()
            }) else {
                continue;
            };
            let work = self.shared.effects.get(kind).map(|e| e.work);
            let work = work.unwrap_or_default();
            let ticks = if now.duration == INFINITE {
                lived
            } else {
                now.duration
            };
            if work.due(ticks, now.amplifier) && !self.apply_work(id, work, now.amplifier, service)
            {
                self.remove_effect(id, kind);
                continue;
            }
            let Some(player) = self.players.get_mut(&id) else {
                return;
            };
            let effects = &mut player.vitals.effects;
            let Some(held) = effects.iter_mut().find(|e| e.effect == kind) else {
                continue;
            };
            let uncovered = held.pass();
            let (alive, duration) = (held.alive(), held.duration);
            if !alive {
                self.remove_effect(id, kind);
            } else if uncovered || duration % REMINDED_EVERY == 0 {
                let player = &self.players[&id];
                if let Some(held) = player.vitals.effects.iter().find(|e| e.effect == kind) {
                    self.send_effect(player, held, false);
                }
                if uncovered {
                    self.refit(id);
                }
            }
        }
    }

    /// `applyEffectTick`; `false`, если эффекту пора кончиться.
    fn apply_work(&mut self, id: u64, work: Work, amplifier: i32, service: &ChunkService) -> bool {
        let Some(player) = self.players.get_mut(&id) else {
            return true;
        };
        let vitals = &mut player.vitals;
        let level = amplifier + 1;
        match work {
            Work::None => {}
            Work::Regeneration => vitals.heal(1.0),
            Work::Poison => {
                if vitals.health > 1.0 {
                    self.hurt(id, Cause::Magic, 1.0, service);
                }
            }
            Work::Wither => {
                self.hurt(id, Cause::Wither, 1.0, service);
            }
            Work::Hunger => vitals.exhaust(0.005 * level as f32),
            // `FoodData.eat` с множителем насыщения единица
            Work::Saturation => vitals.eat(level, 2.0 * level as f32),
            Work::InstantHealth => vitals.heal(4_i32.wrapping_shl(amplifier as u32).max(0) as f32),
            Work::InstantDamage => {
                let amount = 6_i32.wrapping_shl(amplifier as u32);
                self.hurt(id, Cause::Magic, amount as f32, service);
            }
            Work::Absorption => return vitals.absorption > 0.0,
        }
        true
    }

    /// Выпитое или наложенное разом: мгновенные эффекты действуют сразу (`applyToLivingEntity`).
    fn imbibe(&mut self, id: u64, effect: Instance, service: &ChunkService) {
        match self.shared.effects.get(effect.effect).map(|e| e.work) {
            Some(work) if work.instant() => {
                self.apply_work(id, work, effect.amplifier, service);
            }
            _ => {
                self.add_effect(id, effect);
            }
        }
    }

    /// Что делает дожеванное или допитое, кроме сытости.
    pub(super) fn consumed(&mut self, id: u64, stack: &Stack, service: &ChunkService) {
        let shared = self.shared;
        self.achieve(id, Event::Consumed(stack.item));
        self.apply_consumes(id, shared.item_table.consumes(stack.item));
        for effect in self.potion_effects(stack) {
            self.imbibe(id, effect, service);
        }
        for effect in self.stew_effects(stack) {
            self.add_effect(id, effect);
        }
        if let Some(amplifier) = self.omen_amplifier(stack)
            && let Some(omen) = shared.effects.id("minecraft:bad_omen")
        {
            let mut effect = Instance::new(omen, OMEN_TICKS, amplifier);
            effect.visible = false;
            self.add_effect(id, effect);
        }
    }

    /// Действия съеденного или спасающего от смерти (`ConsumeEffect`).
    pub(super) fn apply_consumes(&mut self, id: u64, list: &[Consume]) {
        for consume in list {
            match consume {
                Consume::Apply(list, chance) => {
                    if self.random.next_float() >= *chance {
                        continue;
                    }
                    for effect in list {
                        self.add_effect(id, effect.clone());
                    }
                }
                Consume::Remove(list) => {
                    for &effect in list {
                        self.remove_effect(id, effect);
                    }
                }
                Consume::ClearAll => {
                    self.clear_effects(id);
                }
                Consume::Teleport(diameter) => {
                    self.chorus_jump(id, *diameter);
                }
            }
        }
    }

    /// `TeleportRandomlyConsumeEffect`: шестнадцать попыток встать на твердое неподалеку.
    fn chorus_jump(&mut self, id: u64, diameter: f32) {
        let (min_y, top) = (self.dimension.vert.min_y, self.dimension.logical_height);
        let highest = f64::from(min_y + top - 1);
        self.unseat(id);
        for _ in 0..16 {
            let Some(player) = self.players.get(&id) else {
                return;
            };
            let [x, y, z] = player.position;
            let (width, height) = player.size();
            let rotation = player.rotation;
            let spread = f64::from(diameter);
            let mut step = || (self.random.next_double() - 0.5) * spread;
            let target = [
                x + step(),
                (y + step()).clamp(f64::from(min_y), highest),
                z + step(),
            ];
            let Some(target) = self.jump_target(target, width, height) else {
                continue;
            };
            self.teleport(id, target, rotation);
            if let Some(player) = self.players.get(&id) {
                let packet = play::entity_event(player.entity_id, TELEPORT_PARTICLES);
                player.out.packet(packet.clone());
                self.send_to_watchers(id, &packet);
            }
            let sound = "minecraft:item.chorus_fruit.teleport";
            self.sound_at(target, sound, 1.0, 1.0, None);
            break;
        }
    }

    /// Куда встанет перенесенный наугад (`randomTeleport`): опускается до опоры и проверяет,
    /// что там свободно и сухо. Только в загруженных чанках.
    fn jump_target(&self, mut at: [f64; 3], width: f64, height: f64) -> Option<[f64; 3]> {
        let data = &self.shared.world.blocks;
        let cell = |v: f64| v.floor() as i32;
        let (x, z) = (cell(at[0]), cell(at[2]));
        self.slots.get(&(x >> 4, z >> 4))?.chunk.as_ref()?;
        let mut y = cell(at[1]);
        loop {
            if y <= self.dimension.vert.min_y {
                return None;
            }
            if data.has(self.block((x, y - 1, z)), flag::BLOCKS_MOTION) {
                break;
            }
            at[1] -= 1.0;
            y -= 1;
        }
        let half = width / 2.0;
        let min = [at[0] - half, at[1], at[2] - half];
        let max = [at[0] + half, at[1] + height, at[2] + half];
        let center = self.border.center();
        let edge = self.border.size() / 2.0;
        let outside = [(0, center[0]), (2, center[1])]
            .into_iter()
            .any(|(a, middle)| min[a] < middle - edge || max[a] > middle + edge);
        if outside || self.obstructed(min, max) {
            return None;
        }
        let span = |a: usize| cell(min[a])..max[a].ceil() as i32;
        let wet = span(0).any(|x| {
            span(1).any(|y| span(2).any(|z| data.has(self.block((x, y, z)), flag::FLUID)))
        });
        (!wet).then_some(at)
    }

    /// Цвет брызг зелья: среднее цветов видимых эффектов, у зелий без них цвет воды.
    pub(super) fn potion_color(&self, stack: &Stack) -> i32 {
        self.effects_color(&self.potion_effects(stack))
    }

    /// Смесь цветов видимых эффектов (`PotionContents.getColorOptional`).
    pub(super) fn effects_color(&self, effects: &[Instance]) -> i32 {
        let (mut sum, mut total) = ([0i64; 3], 0i64);
        for effect in effects {
            let Some(tint) = self.shared.effects.get(effect.effect).and_then(|e| e.tint) else {
                continue;
            };
            if !effect.visible {
                continue;
            }
            let weight = i64::from(effect.amplifier) + 1;
            for (i, shift) in [16, 8, 0].into_iter().enumerate() {
                sum[i] += weight * i64::from((tint >> shift) & 0xFF);
            }
            total += weight;
        }
        if total == 0 {
            return WATER_COLOR;
        }
        let [red, green, blue] = sum.map(|part| (part / total) as i32);
        0xFF00_0000_u32 as i32 | red << 16 | green << 8 | blue
    }

    /// Действует ли эффект разом.
    pub(super) fn instant(&self, effect: i32) -> bool {
        let found = self.shared.effects.get(effect);
        found.is_some_and(|e| e.work.instant())
    }

    /// Эффект из разлетевшегося зелья: сила и длительность убывают с расстоянием.
    pub(super) fn splash_effect(
        &mut self,
        id: u64,
        mut effect: Instance,
        scale: f64,
        service: &ChunkService,
    ) {
        match self.shared.effects.get(effect.effect).map(|e| e.work) {
            Some(work) if work.instant() => {
                let base = if work == Work::InstantHealth { 4 } else { 6 };
                let amount = scale * f64::from(base << effect.amplifier.min(20)) + 0.5;
                let amount = amount as i32 as f32;
                if work == Work::InstantHealth {
                    if let Some(player) = self.players.get_mut(&id) {
                        player.vitals.heal(amount);
                    }
                } else {
                    self.hurt(id, Cause::Magic, amount, service);
                }
            }
            _ => {
                if effect.duration != INFINITE {
                    effect.duration = (scale * f64::from(effect.duration) + 0.5) as i32;
                    if effect.duration <= 20 {
                        return;
                    }
                }
                self.add_effect(id, effect);
            }
        }
    }

    /// Эффекты зелья в предмете и его собственные (`potion_contents`).
    pub(super) fn potion_effects(&self, stack: &Stack) -> Vec<Instance> {
        let shared = self.shared;
        let table = &shared.item_table;
        let Some(kind) = table.component_kind("minecraft:potion_contents") else {
            return Vec::new();
        };
        let mut found = Vec::new();
        match table.component(stack, kind) {
            (Some(wire), _) => {
                let mut r = Reader::new(wire);
                let mut read = || -> column_protocol::Result<()> {
                    if r.bool()? {
                        found.extend_from_slice(shared.effects.potion(r.varint()?));
                    }
                    if r.bool()? {
                        r.i32()?;
                    }
                    for _ in 0..r.varint()? {
                        found.push(wire_effect(&mut r)?);
                    }
                    Ok(())
                };
                // обрывок компонента: берется то, что прочиталось
                let _ = read();
            }
            (None, Some(saved)) => {
                let potion = saved.as_str().or_else(|| saved.get("potion")?.as_str());
                if let Some(potion) =
                    potion.and_then(|name| shared.registries.id("potion", name).ok())
                {
                    found.extend_from_slice(shared.effects.potion(potion));
                }
                let custom = saved.get("custom_effects").and_then(|t| t.as_list());
                found.extend(custom.into_iter().flatten().filter_map(|tag| {
                    let name = tag.get("id")?.as_str()?;
                    Some(Instance::load(shared.effects.id(name)?, tag))
                }));
            }
            (None, None) => {}
        }
        found
    }

    /// Эффекты подозрительной похлебки: пары из эффекта и длительности.
    fn stew_effects(&self, stack: &Stack) -> Vec<Instance> {
        let shared = self.shared;
        let table = &shared.item_table;
        let Some(kind) = table.component_kind("minecraft:suspicious_stew_effects") else {
            return Vec::new();
        };
        let mut found = Vec::new();
        match table.component(stack, kind) {
            (Some(wire), _) => {
                let mut r = Reader::new(wire);
                let count = r.varint().unwrap_or(0);
                for _ in 0..count {
                    let (Ok(effect), Ok(duration)) = (r.varint(), r.varint()) else {
                        break;
                    };
                    found.push(Instance::new(effect, duration, 0));
                }
            }
            (None, Some(saved)) => {
                let list = saved.as_list().into_iter().flatten();
                found.extend(list.filter_map(|tag| {
                    let name = tag.get("id")?.as_str()?;
                    let duration = tag.get("duration").and_then(|d| d.as_int());
                    let effect = shared.effects.id(name)?;
                    Some(Instance::new(effect, duration.unwrap_or(160), 0))
                }));
            }
            (None, None) => {}
        }
        found
    }

    fn omen_amplifier(&self, stack: &Stack) -> Option<i32> {
        let table = &self.shared.item_table;
        if table.name(stack.item) != "minecraft:ominous_bottle" {
            return None;
        }
        let kind = table.component_kind("minecraft:ominous_bottle_amplifier")?;
        Some(match table.component(stack, kind) {
            (Some(wire), _) => Reader::new(wire).varint().unwrap_or(0),
            (None, saved) => saved.and_then(|t| t.as_int()).unwrap_or(0),
        })
    }
}

/// `MobEffectInstance.STREAM_CODEC`: номер эффекта и подробности, спрятанные вложены.
fn wire_effect(r: &mut Reader) -> column_protocol::Result<Instance> {
    let effect = r.varint()?;
    wire_details(r, effect, 0)
}

fn wire_details(r: &mut Reader, effect: i32, depth: u32) -> column_protocol::Result<Instance> {
    let amplifier = r.varint()?;
    let duration = r.varint()?;
    let mut instance = Instance::new(effect, duration, amplifier);
    instance.ambient = r.bool()?;
    instance.visible = r.bool()?;
    instance.icon = r.bool()?;
    // глубже сотни прячут только нарочно
    if r.bool()? && depth < 100 {
        instance.hidden = Some(Box::new(wire_details(r, effect, depth + 1)?));
    }
    Ok(instance)
}
