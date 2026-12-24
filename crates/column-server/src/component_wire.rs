//! Где кончается значение компонента в сетевом виде. У предметов внутри ящика или мешка
//! длин нет: чтобы прочитать следующее, значение проходится по своему формату.

use column_protocol::wire::Reader;
use column_worldgen::nbt;

use crate::items::Items;

/// Глубже вложенные предметы ваниль не кладет.
const DEPTH: u8 = 4;

/// Проходит значение компонента `name` (без пространства имен). `None`: формат не разобран
/// или байты оборваны.
pub fn skip(items: &Items, name: &str, r: &mut Reader, depth: u8) -> Option<()> {
    match name {
        "unbreakable" | "creative_slot_lock" | "glider" => {}
        "max_stack_size"
        | "max_damage"
        | "damage"
        | "rarity"
        | "repair_cost"
        | "map_id"
        | "map_post_processing"
        | "enchantable"
        | "ominous_bottle_amplifier"
        | "base_color"
        | "dye"
        | "additional_trade_cost" => varint(r)?,
        "dyed_color" | "map_color" | "minimum_attack_charge" | "potion_duration_scale" => {
            take(r, 4)?
        }
        "enchantment_glint_override" => take(r, 1)?,
        "item_model" | "tooltip_style" | "note_block_sound" => string(r)?,
        "custom_data"
        | "custom_name"
        | "item_name"
        | "bucket_entity_data"
        | "lock"
        | "container_loot"
        | "debug_stick_state"
        | "map_decorations"
        | "recipes"
        | "intangible_projectile" => tag(r)?,
        "lore" => list(r, tag)?,
        "enchantments" | "stored_enchantments" | "suspicious_stew_effects" => list(r, |r| {
            varint(r)?;
            varint(r)
        })?,
        "banner_patterns" => list(r, |r| {
            // узор прямо в пакете: имя и ключ перевода
            if number(r)? == 0 {
                string(r)?;
                string(r)?;
            }
            varint(r)
        })?,
        "pot_decorations" => list(r, varint)?,
        "block_state" => list(r, |r| {
            string(r)?;
            string(r)
        })?,
        "custom_model_data" => {
            list(r, |r| take(r, 4))?;
            list(r, |r| take(r, 1))?;
            list(r, string)?;
            list(r, |r| take(r, 4))?;
        }
        "tooltip_display" => {
            take(r, 1)?;
            list(r, varint)?;
        }
        // отделка: материал и узор из реестров, заданные прямо в пакете не разбираются
        "trim" => {
            registered(r)?;
            registered(r)?;
        }
        "instrument" => registered(r)?,
        "profile" => profile(r)?,
        "potion_contents" => {
            optional(r, varint)?;
            optional(r, |r| take(r, 4))?;
            list(r, |r| {
                varint(r)?;
                effect(r, 0)
            })?;
            optional(r, string)?;
        }
        "writable_book_content" => list(r, |r| {
            string(r)?;
            optional(r, string)
        })?,
        "written_book_content" => {
            string(r)?;
            optional(r, string)?;
            string(r)?;
            varint(r)?;
            list(r, |r| {
                tag(r)?;
                optional(r, tag)
            })?;
            take(r, 1)?;
        }
        "firework_explosion" => explosion(r)?,
        "fireworks" => {
            varint(r)?;
            list(r, explosion)?;
        }
        "lodestone_tracker" => {
            optional(r, |r| {
                string(r)?;
                take(r, 8)
            })?;
            take(r, 1)?;
        }
        "entity_data" | "block_entity_data" => {
            varint(r)?;
            tag(r)?;
        }
        "charged_projectiles" | "bundle_contents" if depth < DEPTH => {
            list(r, |r| template(items, r, depth + 1))?
        }
        "container" if depth < DEPTH => {
            list(r, |r| optional(r, |r| template(items, r, depth + 1)))?
        }
        "bees" => list(r, |r| {
            varint(r)?;
            tag(r)?;
            varint(r)?;
            varint(r)
        })?,
        // варианты мобов и цвета: номер
        _ if name.contains('/') => varint(r)?,
        _ => return None,
    }
    Some(())
}

/// Значение компонента как отрезок `data` с начала читателя.
pub fn value<'a>(items: &Items, kind: i32, r: &mut Reader<'a>) -> Option<&'a [u8]> {
    let mut probe = Reader::new(r.take(r.remaining()).ok()?);
    let all = probe.take(probe.remaining()).ok()?;
    let mut probe = Reader::new(all);
    skip(items, items.component_name(kind)?, &mut probe, 0)?;
    let (value, rest) = all.split_at(all.len() - probe.remaining());
    *r = Reader::new(rest);
    Some(value)
}

/// Предмет внутри другого: номер, количество и отличия без длин.
fn template(items: &Items, r: &mut Reader, depth: u8) -> Option<()> {
    varint(r)?;
    varint(r)?;
    let (added, removed) = (number(r)?, number(r)?);
    for _ in 0..added {
        let kind = number(r)?;
        skip(items, items.component_name(kind)?, r, depth)?;
    }
    (0..removed).try_for_each(|_| varint(r))
}

fn effect(r: &mut Reader, depth: u8) -> Option<()> {
    varint(r)?;
    varint(r)?;
    take(r, 3)?;
    optional(r, |r| {
        if depth < DEPTH {
            effect(r, depth + 1)
        } else {
            None
        }
    })
}

fn explosion(r: &mut Reader) -> Option<()> {
    varint(r)?;
    list(r, |r| take(r, 4))?;
    list(r, |r| take(r, 4))?;
    take(r, 2)
}

fn profile(r: &mut Reader) -> Option<()> {
    let properties = |r: &mut Reader| {
        list(r, |r| {
            string(r)?;
            string(r)?;
            optional(r, string)
        })
    };
    if r.bool().ok()? {
        take(r, 16)?;
        string(r)?;
    } else {
        optional(r, string)?;
        optional(r, |r| take(r, 16))?;
    }
    properties(r)?;
    for _ in 0..3 {
        optional(r, string)?;
    }
    optional(r, |r| take(r, 1))
}

fn number(r: &mut Reader) -> Option<i32> {
    r.varint().ok()
}

fn varint(r: &mut Reader) -> Option<()> {
    number(r).map(|_| ())
}

/// Ссылка на реестр: номер плюс один. Ноль значит значение прямо в пакете, его тут не бывает.
fn registered(r: &mut Reader) -> Option<()> {
    (number(r)? > 0).then_some(())
}

fn take(r: &mut Reader, len: usize) -> Option<()> {
    r.take(len).ok().map(|_| ())
}

fn string(r: &mut Reader) -> Option<()> {
    let len = usize::try_from(number(r)?).ok()?;
    take(r, len)
}

fn tag(r: &mut Reader) -> Option<()> {
    let mut probe = Reader::new(r.take(r.remaining()).ok()?);
    let all = probe.take(probe.remaining()).ok()?;
    let len = nbt::network_len(all).ok()?;
    *r = Reader::new(all.get(len..)?);
    Some(())
}

fn optional<'a>(
    r: &mut Reader<'a>,
    each: impl FnOnce(&mut Reader<'a>) -> Option<()>,
) -> Option<()> {
    if r.bool().ok()? {
        each(r)?;
    }
    Some(())
}

fn list<'a>(r: &mut Reader<'a>, mut each: impl FnMut(&mut Reader<'a>) -> Option<()>) -> Option<()> {
    let len = usize::try_from(number(r)?).ok()?;
    // каждый элемент занимает хотя бы байт
    if len > r.remaining() {
        return None;
    }
    (0..len).try_for_each(|_| each(r))
}
