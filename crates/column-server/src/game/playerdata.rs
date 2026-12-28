//! Данные игрока из `players/data/<uuid>.dat` в формате ванили: место, инвентарь, здоровье, опыт,
//! режим и эндер-сундук. Поля, про которые сервер еще не знает (эффекты), остаются как были.

use super::actions::{HOTBAR, OFFHAND};
use super::sleeping::Respawn;
use super::{Player, health, stored, survival, waypoints};
use crate::effects::{Commanded, Effects, Instance, Modifier, Operation};
use crate::items::{Items, Stack};
use column_storage::DATA_VERSION;
use column_worldgen::dimension::Dimension;
use column_worldgen::nbt::Tag;
use std::sync::Arc;

/// Ячейки доспехов и второй руки в `equipment` и в `InventoryMenu`.
const EQUIPMENT: [(&str, usize); 5] = [
    ("head", 5),
    ("chest", 6),
    ("legs", 7),
    ("feet", 8),
    ("offhand", OFFHAND),
];

/// Ячейка `InventoryMenu` для номера в `Inventory`: пояс идет там после основной части.
fn menu_slot(saved: usize) -> Option<usize> {
    match saved {
        0..9 => Some(HOTBAR + saved),
        9..36 => Some(saved),
        _ => None,
    }
}

fn list<'a>(data: &'a Tag, name: &str) -> &'a [Tag] {
    match data.get(name) {
        Some(Tag::List(list)) => list,
        _ => &[],
    }
}

fn number(data: &Tag, name: &str) -> Option<f64> {
    match data.get(name)? {
        Tag::Float(v) => Some(f64::from(*v)),
        Tag::Double(v) => Some(*v),
        other => other.as_long().map(|v| v as f64),
    }
}

fn numbers<const N: usize>(data: &Tag, name: &str) -> Option<[f64; N]> {
    let values = list(data, name);
    let mut out = [0.0; N];
    if values.len() != N {
        return None;
    }
    for (place, value) in out.iter_mut().zip(values) {
        *place = match value {
            Tag::Float(v) => f64::from(*v),
            Tag::Double(v) => *v,
            _ => return None,
        };
    }
    out.iter().all(|v| v.is_finite()).then_some(out)
}

/// Измерение, где игрока сохранили.
pub(super) fn dimension(data: &Tag) -> Option<&str> {
    data.get("Dimension")?.as_str()
}

/// Убирает из сохраненного то, что не переживает смерть: опыт, эффекты и следы самой смерти.
pub(super) fn forget_on_death(player: &mut Player) {
    const LOST: [&str; 7] = [
        "XpP",
        "XpLevel",
        "XpTotal",
        "active_effects",
        "AbsorptionAmount",
        "DeathTime",
        "HurtTime",
    ];
    if let Some(saved) = &mut player.saved
        && let Tag::Compound(fields) = Arc::make_mut(saved)
    {
        fields.retain(|(name, _)| !LOST.contains(&name.as_str()));
    }
}

const OPERATIONS: [(&str, Operation); 3] = [
    ("add_value", Operation::Add),
    ("add_multiplied_base", Operation::MultipliedBase),
    ("add_multiplied_total", Operation::MultipliedTotal),
];

/// Заданное командой `/attribute` из списка `attributes`.
fn read_attributes(data: &Tag, effects: &Effects) -> Commanded {
    let mut own = Commanded::default();
    for entry in list(data, "attributes") {
        let Some(kind) = entry
            .get("id")
            .and_then(Tag::as_str)
            .and_then(|name| effects.attribute_id(name))
        else {
            continue;
        };
        let usual = effects.attribute(kind).map(|(_, a)| a.base);
        if let Some(base) = number(entry, "base")
            && Some(base) != usual
        {
            own.bases.insert(kind, base);
        }
        for modifier in list(entry, "modifiers") {
            let key = modifier.get("id").and_then(Tag::as_str);
            let amount = number(modifier, "amount");
            let operation = modifier
                .get("operation")
                .and_then(Tag::as_str)
                .and_then(|name| OPERATIONS.iter().find(|o| o.0 == name));
            let (Some(key), Some(amount), Some(&(_, operation))) = (key, amount, operation) else {
                continue;
            };
            own.modifiers.push(Modifier {
                key: key.to_string(),
                attribute: kind,
                amount,
                operation,
            });
        }
    }
    own
}

fn attribute_tags(own: &Commanded, effects: &Effects) -> Vec<Tag> {
    let mut kinds: Vec<i32> = own.bases.keys().copied().collect();
    kinds.extend(own.modifiers.iter().map(|m| m.attribute));
    kinds.sort_unstable();
    kinds.dedup();
    kinds
        .into_iter()
        .filter_map(|kind| {
            let (name, usual) = effects.attribute(kind)?;
            let base = own.bases.get(&kind).copied().unwrap_or(usual.base);
            let modifiers = own.modifiers.iter().filter(|m| m.attribute == kind);
            let modifiers = modifiers
                .map(|m| {
                    let operation = OPERATIONS.iter().find(|o| o.1 == m.operation);
                    compound([
                        ("id", Tag::String(m.key.clone())),
                        ("amount", Tag::Double(m.amount)),
                        (
                            "operation",
                            Tag::String(operation.map_or("add_value", |o| o.0).to_string()),
                        ),
                    ])
                })
                .collect();
            Some(compound([
                ("id", Tag::String(name.to_string())),
                ("base", Tag::Double(base)),
                ("modifiers", Tag::List(modifiers)),
            ]))
        })
        .collect()
}

/// `ServerPlayer.RespawnConfig` из файла.
fn respawn(data: &Tag) -> Option<Respawn> {
    let entry = data.get("respawn")?;
    let name = entry.get("dimension")?.as_str()?;
    let Some(Tag::IntArray(pos)) = entry.get("pos") else {
        return None;
    };
    let &[x, y, z] = &pos[..] else {
        return None;
    };
    Some(Respawn {
        dimension: Dimension::ALL.iter().position(|d| d.id == name)?,
        pos: (x, y, z),
        yaw: number(entry, "yaw")? as f32,
        pitch: number(entry, "pitch")? as f32,
        forced: number(entry, "forced") == Some(1.0),
    })
}

/// `LastDeathLocation` из файла.
fn last_death(data: &Tag) -> Option<(&'static str, (i32, i32, i32))> {
    let entry = data.get("LastDeathLocation")?;
    let name = entry.get("dimension")?.as_str()?;
    let Some(Tag::IntArray(pos)) = entry.get("pos") else {
        return None;
    };
    let &[x, y, z] = &pos[..] else {
        return None;
    };
    let dimension = Dimension::ALL.iter().find(|d| d.id == name)?;
    Some((dimension.id, (x, y, z)))
}

/// Переносит сохраненное в только что созданного игрока.
pub(super) fn restore(player: &mut Player, data: &Tag, table: &Items, effects: &Effects) {
    if let Some(position) = numbers::<3>(data, "Pos") {
        player.position = position;
    }
    if let Some([yaw, pitch]) = numbers::<2>(data, "Rotation") {
        player.rotation = (yaw as f32, pitch as f32);
    }
    if let Some(mode) = data.get("playerGameType").and_then(Tag::as_int)
        && let Ok(mode @ 0..=3) = u8::try_from(mode)
    {
        player.game_mode = mode;
    }
    let flying = data
        .get("abilities")
        .and_then(|a| a.get("flying"))
        .and_then(Tag::as_int);
    player.flying = match player.game_mode {
        survival::SPECTATOR => true,
        survival::CREATIVE => flying == Some(1),
        _ => false,
    };
    for entry in list(data, "Inventory") {
        if let Some((slot, stack)) = table.read(entry)
            && let Some(at) = menu_slot(slot)
        {
            player.inventory[at] = Some(stack);
        }
    }
    for (name, at) in EQUIPMENT {
        let worn = data.get("equipment").and_then(|e| e.get(name));
        player.inventory[at] = worn.and_then(|t| table.read(t)).map(|(_, stack)| stack);
    }
    for entry in list(data, "EnderItems") {
        if let Some((slot, stack)) = table.read(entry)
            && let Some(place) = player.ender.get_mut(slot)
        {
            *place = Some(stack);
        }
    }
    player.xp.load(data);
    let held = data.get("SelectedItemSlot").and_then(Tag::as_int);
    player.held = held.map_or(0, |h| h.clamp(0, 8) as usize);
    player.seen_credits = data.get("seenCredits").and_then(Tag::as_int) == Some(1);
    player.book.load(data);
    player.tags = stored::read_tags(data);
    player.attributes = read_attributes(data, effects);
    player.icon = waypoints::Icon::load(data);
    player.respawn = respawn(data);
    player.death = last_death(data);
    player.advances.entered_nether = numbers::<3>(data, "entered_nether_pos");
    player.sleep.counter = number(data, "SleepTimer").map_or(0, |t| t.clamp(0.0, 100.0) as u32);
    player.portal_cooldown = data
        .get("PortalCooldown")
        .and_then(Tag::as_int)
        .unwrap_or(0);

    let vitals = &mut player.vitals;
    let held = data.get("active_effects").and_then(Tag::as_list);
    vitals.effects = held
        .into_iter()
        .flatten()
        .filter_map(|tag| {
            let name = tag.get("id")?.as_str()?;
            Some(Instance::load(effects.id(name)?, tag))
        })
        .collect();
    vitals.absorption = number(data, "AbsorptionAmount").map_or(0.0, |a| a.max(0.0) as f32);
    // пределы от эффектов пересчитаются, когда игрок войдет; до того здоровье не режется
    if let Some(health) = number(data, "Health") {
        vitals.health = (health as f32).clamp(0.0, 1024.0);
    }
    if let Some(food) = number(data, "foodLevel") {
        vitals.food = (food as i32).clamp(0, health::MAX_FOOD);
    }
    if let Some(saturation) = number(data, "foodSaturationLevel") {
        vitals.saturation = saturation as f32;
    }
    if let Some(exhaustion) = number(data, "foodExhaustionLevel") {
        vitals.exhaustion = exhaustion as f32;
    }
    vitals.food_timer = number(data, "foodTickTimer").map_or(0, |t| t as i32);
    if let Some(air) = number(data, "Air") {
        vitals.air = air as i32;
    }
    if let Some(fire) = number(data, "Fire") {
        vitals.fire = fire as i32;
    }
    vitals.fall = number(data, "fall_distance").unwrap_or(0.0).max(0.0);
    let grace = number(data, "current_impulse_context_reset_grace_time").map_or(0, |t| t as i32);
    let impulse = numbers::<3>(data, "current_explosion_impact_pos");
    vitals.impulse = impulse.map(|at| (at[1], grace));
    // вышедший мертвым возвращается на экран смерти
    if vitals.health <= 0.0 {
        vitals.dead = Some(0);
    }
}

fn set(fields: &mut Vec<(String, Tag)>, name: &str, value: Tag) {
    match fields.iter_mut().find(|(n, _)| n == name) {
        Some(field) => field.1 = value,
        None => fields.push((name.to_string(), value)),
    }
}

fn compound(entries: impl IntoIterator<Item = (&'static str, Tag)>) -> Tag {
    Tag::Compound(
        entries
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect(),
    )
}

/// Запись предмета без номера слота, как в `equipment`.
fn bare(table: &Items, stack: &Stack) -> Tag {
    match table.write(0, stack) {
        Tag::Compound(mut fields) => {
            fields.retain(|(name, _)| name != "Slot");
            Tag::Compound(fields)
        }
        other => other,
    }
}

/// `Abilities` так, как их выставляет режим игры.
fn abilities(mode: u8, flying: bool) -> Tag {
    let flag = |on: bool| Tag::Byte(i8::from(on));
    let creative = mode == survival::CREATIVE;
    let spectator = mode == survival::SPECTATOR;
    compound([
        ("invulnerable", flag(creative || spectator)),
        ("flying", flag(flying)),
        ("mayfly", flag(creative || spectator)),
        ("instabuild", flag(creative)),
        ("mayBuild", flag(mode != survival::ADVENTURE && !spectator)),
        ("flySpeed", Tag::Float(0.05)),
        ("walkSpeed", Tag::Float(0.1)),
    ])
}

/// Данные игрока для записи поверх прочитанных из файла.
pub(super) fn snapshot(
    player: &Player,
    dimension: &str,
    table: &Items,
    effects: &Effects,
    previous: Option<&Tag>,
) -> Tag {
    let mut fields = match previous {
        Some(Tag::Compound(fields)) => fields.clone(),
        _ => Vec::new(),
    };
    let entries = |slots: &mut dyn Iterator<Item = (usize, &Option<Stack>)>| {
        let written = slots.filter_map(|(at, s)| Some(table.write(at, s.as_ref()?)));
        Tag::List(written.collect())
    };
    let inventory =
        entries(&mut (0..36).filter_map(|i| Some((i, &player.inventory[menu_slot(i)?]))));
    let ender = entries(&mut player.ender.iter().enumerate());
    let worn: Vec<(String, Tag)> = EQUIPMENT
        .iter()
        .filter_map(|&(name, at)| {
            let stack = player.inventory[at].as_ref()?;
            Some((name.to_string(), bare(table, stack)))
        })
        .collect();
    let uuid = (0..4)
        .map(|i| (player.uuid >> (96 - 32 * i)) as u32 as i32)
        .collect();
    let vitals = &player.vitals;
    let doubles = |v: [f64; 3]| Tag::List(v.into_iter().map(Tag::Double).collect());
    let own = [
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("UUID", Tag::IntArray(uuid)),
        ("Dimension", Tag::String(dimension.to_string())),
        ("Pos", doubles(player.position)),
        ("Motion", doubles([0.0; 3])),
        (
            "Rotation",
            Tag::List(vec![
                Tag::Float(player.rotation.0),
                Tag::Float(player.rotation.1),
            ]),
        ),
        ("OnGround", Tag::Byte(i8::from(player.on_ground))),
        ("fall_distance", Tag::Double(vitals.fall)),
        ("Fire", Tag::Short(vitals.fire as i16)),
        ("Air", Tag::Short(vitals.air as i16)),
        ("PortalCooldown", Tag::Int(player.portal_cooldown)),
        ("Health", Tag::Float(vitals.health)),
        ("AbsorptionAmount", Tag::Float(vitals.absorption)),
        ("foodLevel", Tag::Int(vitals.food)),
        ("foodTickTimer", Tag::Int(vitals.food_timer)),
        ("foodSaturationLevel", Tag::Float(vitals.saturation)),
        ("foodExhaustionLevel", Tag::Float(vitals.exhaustion)),
        ("playerGameType", Tag::Int(i32::from(player.game_mode))),
        ("seenCredits", Tag::Byte(i8::from(player.seen_credits))),
        ("recipeBook", player.book.save()),
        ("SelectedItemSlot", Tag::Int(player.held as i32)),
        ("Inventory", inventory),
        ("EnderItems", ender),
        ("abilities", abilities(player.game_mode, player.flying)),
        ("SleepTimer", Tag::Short(player.sleep.counter as i16)),
    ];
    for (name, value) in own.into_iter().chain(player.xp.save()) {
        set(&mut fields, name, value);
    }
    fields.retain(|(name, _)| name != "active_effects");
    let held: Vec<Tag> = vitals
        .effects
        .iter()
        .filter_map(|e| Some(e.save(Some(&effects.get(e.effect)?.name))))
        .collect();
    if !held.is_empty() {
        fields.push(("active_effects".to_string(), Tag::List(held)));
    }
    fields.retain(|(name, _)| name != "attributes");
    let attributes = attribute_tags(&player.attributes, effects);
    if !attributes.is_empty() {
        fields.push(("attributes".to_string(), Tag::List(attributes)));
    }
    fields.retain(|(name, _)| name != "locator_bar_icon");
    fields.extend(player.icon.save().map(|tag| ("locator_bar_icon".to_string(), tag)));
    fields.retain(|(name, _)| name != "Tags");
    if !player.tags.is_empty() {
        fields.push(("Tags".to_string(), stored::tag_list(&player.tags)));
    }
    fields.retain(|(name, _)| name != "current_explosion_impact_pos");
    let grace = vitals.impulse.map_or(0, |i| i.1);
    set(
        &mut fields,
        "current_impulse_context_reset_grace_time",
        Tag::Int(grace),
    );
    if let Some((height, _)) = vitals.impulse {
        let at = [player.position[0], height, player.position[2]];
        let at = at.into_iter().map(Tag::Double).collect();
        fields.push(("current_explosion_impact_pos".to_string(), Tag::List(at)));
    }
    fields.retain(|(name, _)| name != "entered_nether_pos");
    if let Some(at) = player.advances.entered_nether {
        let at = at.into_iter().map(Tag::Double).collect();
        fields.push(("entered_nether_pos".to_string(), Tag::List(at)));
    }
    fields.retain(|(name, _)| name != "LastDeathLocation");
    if let Some((dimension, (x, y, z))) = player.death {
        let entry = vec![
            ("dimension", Tag::String(dimension.to_string())),
            ("pos", Tag::IntArray(vec![x, y, z])),
        ];
        fields.push(("LastDeathLocation".to_string(), compound(entry)));
    }
    fields.retain(|(name, _)| name != "respawn");
    if let Some(point) = player.respawn {
        let (x, y, z) = point.pos;
        let mut entry = vec![
            (
                "dimension",
                Tag::String(Dimension::ALL[point.dimension].id.to_string()),
            ),
            ("pos", Tag::IntArray(vec![x, y, z])),
            ("yaw", Tag::Float(point.yaw)),
            ("pitch", Tag::Float(point.pitch)),
        ];
        // значение по умолчанию кодек ванили не пишет
        if point.forced {
            entry.push(("forced", Tag::Byte(1)));
        }
        fields.push(("respawn".to_string(), compound(entry)));
    }
    fields.retain(|(name, _)| name != "equipment");
    if !worn.is_empty() {
        fields.push(("equipment".to_string(), Tag::Compound(worn)));
    }
    Tag::Compound(fields)
}
