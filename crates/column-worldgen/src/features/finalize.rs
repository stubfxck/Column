//! `finalizeSpawn` мобов, которых ставят постройки. Ваниль тратит на это общий ГСЧ мира
//! (`level.getRandom()`), поэтому расход повторяется вызов в вызов: от него зависят следующие
//! решения в том же чанке (сколько аллеев в клетке особняка, кто сядет на курицу). Считается,
//! что мир свежий и сложность не выше обычной: зачарований и тыкв Хэллоуина нет.

use super::level::FeatureLevel;
use super::spawned;
use crate::nbt::Tag;

/// Слоты брони в порядке `EquipmentSlot.VALUES`.
const ARMOR: [&str; 4] = ["feet", "legs", "chest", "head"];

/// Ставит существо постройки: доделывает запись, как это делает `finalizeSpawn`, и добавляет
/// спутников (курицу под детенышем зомби, наутилуса под утопленником с трезубцем).
pub fn add(level: &mut FeatureLevel, mut record: Tag) {
    let id = record
        .get("id")
        .and_then(Tag::as_str)
        .unwrap_or_default()
        .to_string();
    match id.as_str() {
        "minecraft:evoker"
        | "minecraft:witch"
        | "minecraft:elder_guardian"
        | "minecraft:allay"
        | "minecraft:iron_golem"
        | "minecraft:villager"
        | "minecraft:piglin_brute" => mob(level),
        "minecraft:vindicator" => {
            mob(level);
            // зачарование топора
            level.region_random().next_float();
        }
        "minecraft:camel" => mob(level),
        "minecraft:cat" => {
            mob(level);
            variant(level);
            variant(level);
        }
        "minecraft:cow" | "minecraft:pig" => {
            variant(level);
            variant(level);
            mob(level);
        }
        "minecraft:sheep" => {
            // цвет: редкий решает первый бросок, обычный бросает еще раз (вдруг розовая)
            if level.region_random().next_int_bounded(100) >= 18 {
                level.region_random().next_int_bounded(500);
            }
            mob(level);
        }
        "minecraft:horse" => horse(level),
        "minecraft:hoglin" => {
            if level.region_random().next_float() < 0.2 {
                set(&mut record, "IsBaby", Tag::Byte(1));
            }
            mob(level);
        }
        "minecraft:piglin" => piglin(level, &mut record),
        "minecraft:zombie_villager" => {
            zombie(level, &mut record, false);
        }
        "minecraft:drowned" => drowned(level, &mut record),
        _ => {}
    }
    level.add_entity(record);
}

/// `Mob.finalizeSpawn`: прибавка к дальности зрения и леворукость.
fn mob(level: &mut FeatureLevel) {
    let random = level.region_random();
    random.next_double();
    random.next_double();
    random.next_float();
}

/// Выбор вида или голоса из реестра: один вызов `nextInt`.
fn variant(level: &mut FeatureLevel) {
    level.region_random().next_int_bounded(2);
}

fn horse(level: &mut FeatureLevel) {
    let random = level.region_random();
    // масть и отметины, затем здоровье, скорость и прыжок
    random.next_int_bounded(7);
    random.next_int_bounded(5);
    random.next_int_bounded(8);
    random.next_int_bounded(9);
    for _ in 0..6 {
        random.next_double();
    }
    mob(level);
}

fn piglin(level: &mut FeatureLevel, record: &mut Tag) {
    // пауза до первой охоты на хоглинов
    level.region_random().next_int_bounded(1801);
    let held = equipped(record, "mainhand");
    let mut armed = u32::from(held);
    for (slot, item) in [
        ("head", "minecraft:golden_helmet"),
        ("chest", "minecraft:golden_chestplate"),
        ("legs", "minecraft:golden_leggings"),
        ("feet", "minecraft:golden_boots"),
    ] {
        if level.region_random().next_float() < 0.1 {
            equip(record, slot, item);
        }
    }
    armed += ARMOR.iter().filter(|slot| equipped(record, slot)).count() as u32;
    for _ in 0..armed {
        level.region_random().next_float();
    }
    mob(level);
}

/// `Zombie.finalizeSpawn`; отвечает, вышел ли детеныш.
fn zombie(level: &mut FeatureLevel, record: &mut Tag, drowned: bool) -> bool {
    mob(level);
    // умение подбирать вещи
    level.region_random().next_float();
    let baby = level.region_random().next_float() < 0.05;
    if baby {
        set(record, "IsBaby", Tag::Byte(1));
        // готовых кур в области генерации нет, так что первая ветка ничего не находит
        if level.region_random().next_float() >= 0.05 && level.region_random().next_float() < 0.05 {
            variant(level);
            variant(level);
            mob(level);
            companion(
                level,
                record,
                "minecraft:chicken",
                ("IsChickenJockey", Tag::Byte(1)),
            );
        }
    }
    // умение ломать двери
    level.region_random().next_float();
    if drowned {
        if f64::from(level.region_random().next_float()) > 0.9 {
            let item = if level.region_random().next_int_bounded(16) < 10 {
                "minecraft:trident"
            } else {
                "minecraft:fishing_rod"
            };
            equip(record, "mainhand", item);
        }
    } else {
        // броня при нулевой особой сложности не выпадает, но бросок делается
        level.region_random().next_float();
        if level.region_random().next_float() < 0.01 {
            let item = match level.region_random().next_int_bounded(6) {
                0 => "minecraft:iron_sword",
                1 => "minecraft:iron_spear",
                _ => "minecraft:iron_shovel",
            };
            equip(record, "mainhand", item);
        }
    }
    let armed = ["mainhand"]
        .iter()
        .chain(&ARMOR)
        .filter(|slot| equipped(record, slot))
        .count();
    for _ in 0..armed {
        level.region_random().next_float();
    }
    baby
}

fn drowned(level: &mut FeatureLevel, record: &mut Tag) {
    let baby = zombie(level, record, true);
    if !equipped(record, "offhand") && level.region_random().next_float() < 0.03 {
        equip(record, "offhand", "minecraft:nautilus_shell");
    }
    let trident = item_in(record, "mainhand") == Some("minecraft:trident");
    if !trident || level.region_random().next_float() >= 0.5 || baby {
        return;
    }
    let [x, y, z] = position(record).map(|v| v.floor() as i32);
    if matches!(
        level.biome(x, y, z),
        "minecraft:river" | "minecraft:frozen_river"
    ) {
        return;
    }
    // вид, память об обидах и `Mob.finalizeSpawn`
    variant(level);
    level.region_random().next_int_bounded(1201);
    mob(level);
    companion(
        level,
        record,
        "minecraft:zombie_nautilus",
        ("PersistenceRequired", Tag::Byte(1)),
    );
}

/// Спутник на том же месте, куда встал хозяин.
fn companion(level: &mut FeatureLevel, rider: &Tag, id: &str, mark: (&str, Tag)) {
    let yaw = match rider.get("Rotation").and_then(Tag::as_list) {
        Some([Tag::Float(yaw), ..]) => *yaw,
        _ => 0.0,
    };
    level.add_entity(spawned::record(id, position(rider), yaw, vec![mark]));
}

fn position(record: &Tag) -> [f64; 3] {
    match record.get("Pos").and_then(Tag::as_list) {
        Some([Tag::Double(x), Tag::Double(y), Tag::Double(z)]) => [*x, *y, *z],
        _ => [0.0; 3],
    }
}

fn set(record: &mut Tag, name: &str, value: Tag) {
    let Tag::Compound(fields) = record else {
        return;
    };
    fields.retain(|f| f.0 != name);
    fields.push((name.to_string(), value));
}

fn item_in<'a>(record: &'a Tag, slot: &str) -> Option<&'a str> {
    record.get("equipment")?.get(slot)?.get("id")?.as_str()
}

fn equipped(record: &Tag, slot: &str) -> bool {
    item_in(record, slot).is_some_and(|id| id != "minecraft:air")
}

fn equip(record: &mut Tag, slot: &str, item: &str) {
    let mut equipment = record
        .get("equipment")
        .cloned()
        .unwrap_or_else(|| Tag::Compound(Vec::new()));
    let stack = Tag::Compound(vec![
        ("id".to_string(), Tag::String(item.to_string())),
        ("count".to_string(), Tag::Int(1)),
    ]);
    set(&mut equipment, slot, stack);
    set(record, "equipment", equipment);
}
