//! Предмет с компонентами в доводе команды: `имя[компонент=значение,!компонент]`. Здесь же
//! значение переводится в сетевой вид; поддержаны компоненты, которые чаще всего пишут руками.

use column_protocol::wire::Writer;
use column_worldgen::nbt::{self, Tag};

use super::component;

#[derive(Debug, Clone, PartialEq)]
pub struct ItemInput {
    pub name: String,
    /// Имя компонента с пространством имен и значение; `None` это удаление (`!имя`).
    pub components: Vec<(String, Option<Tag>)>,
}

/// Почему значение не годится.
#[derive(Debug, PartialEq, Eq)]
pub enum Problem {
    Malformed,
    Unsupported,
}

type Lookup<'a> = dyn Fn(&str, &str) -> Option<i32> + 'a;

fn network(w: &mut Writer, tag: &Tag) {
    let mut out = Vec::new();
    nbt::write_network(tag, &mut out);
    w.bytes(&out);
}

fn full(name: &str) -> String {
    if name.contains(':') {
        name.to_string()
    } else {
        format!("minecraft:{name}")
    }
}

fn int(tag: &Tag, least: i32) -> Option<i32> {
    match tag {
        Tag::Int(v) => Some(*v),
        Tag::Byte(v) => Some(i32::from(*v)),
        Tag::Short(v) => Some(i32::from(*v)),
        _ => None,
    }
    .filter(|&v| v >= least)
}

fn items(tag: &Tag) -> Option<Vec<&Tag>> {
    match tag {
        Tag::List(list) => Some(list.iter().map(component::unwrap).collect()),
        _ => None,
    }
}

fn float(tag: &Tag) -> Option<f32> {
    match tag {
        Tag::Float(v) => Some(*v),
        Tag::Double(v) => Some(*v as f32),
        other => int(other, i32::MIN).map(|v| v as f32),
    }
}

/// Цвет числом или тремя долями.
fn color(tag: &Tag) -> Option<i32> {
    if let Some(value) = int(tag, i32::MIN) {
        return Some(value);
    }
    let parts = items(tag)?;
    if parts.len() != 3 {
        return None;
    }
    parts.iter().try_fold(0, |color, &part| {
        let part = (float(part)? * 255.0).floor().clamp(0.0, 255.0) as i32;
        Some(color << 8 | part)
    })
}

/// Значение компонента `name` в сетевом и сохраняемом виде; `id` дает номер записи реестра.
pub fn encode(name: &str, tag: &Tag, id: &Lookup) -> Result<(Vec<u8>, Tag), Problem> {
    use Problem::{Malformed, Unsupported};

    let mut w = Writer::new();
    let mut saved = tag.clone();
    match name.strip_prefix("minecraft:").unwrap_or(name) {
        "custom_name" | "item_name" => {
            if !component::valid(tag) {
                return Err(Malformed);
            }
            network(&mut w, tag);
        }
        "lore" => {
            let lines = items(tag).ok_or(Malformed)?;
            if lines.len() > 256 || !lines.iter().all(|line| component::valid(line)) {
                return Err(Malformed);
            }
            w.varint(lines.len() as i32);
            for line in lines {
                network(&mut w, line);
            }
        }
        "custom_data" => {
            if !matches!(tag, Tag::Compound(_)) {
                return Err(Malformed);
            }
            network(&mut w, tag);
        }
        "damage" | "repair_cost" | "map_id" => w.varint(int(tag, 0).ok_or(Malformed)?),
        "max_damage" => w.varint(int(tag, 1).ok_or(Malformed)?),
        "max_stack_size" => {
            let size = int(tag, 1).filter(|&v| v <= 99).ok_or(Malformed)?;
            w.varint(size);
        }
        "ominous_bottle_amplifier" => {
            w.varint(int(tag, 0).filter(|&v| v <= 4).ok_or(Malformed)?);
        }
        "unbreakable" | "glider" | "creative_slot_lock" => {
            if !matches!(tag, Tag::Compound(_)) {
                return Err(Malformed);
            }
            saved = Tag::Compound(Vec::new());
        }
        "enchantment_glint_override" => w.bool(int(tag, 0).ok_or(Malformed)? != 0),
        "rarity" => {
            const NAMES: [&str; 4] = ["common", "uncommon", "rare", "epic"];
            let at = tag
                .as_str()
                .and_then(|v| NAMES.iter().position(|&n| n == v));
            w.varint(at.ok_or(Malformed)? as i32);
        }
        "item_model" | "tooltip_style" | "note_block_sound" => {
            let value = tag.as_str().ok_or(Malformed)?;
            let fits =
                |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-./:".contains(c);
            if value.is_empty() || !value.chars().all(fits) {
                return Err(Malformed);
            }
            saved = Tag::String(full(value));
            w.string(&full(value));
        }
        "enchantments" | "stored_enchantments" => {
            let Tag::Compound(fields) = tag else {
                return Err(Malformed);
            };
            w.varint(fields.len() as i32);
            let mut levels = Vec::new();
            for (enchantment, level) in fields {
                let enchantment = full(enchantment);
                let number = id("enchantment", &enchantment).ok_or(Malformed)?;
                let level = int(level, 1).filter(|&v| v <= 255).ok_or(Malformed)?;
                w.varint(number);
                w.varint(level);
                levels.push((enchantment, Tag::Int(level)));
            }
            saved = Tag::Compound(levels);
        }
        "dyed_color" => {
            let value = color(tag).ok_or(Malformed)?;
            w.bytes(&value.to_be_bytes());
            saved = Tag::Int(value);
        }
        "potion_contents" => {
            let (potion, tint) = match tag {
                Tag::String(potion) => (Some(potion.as_str()), None),
                Tag::Compound(fields) => {
                    if fields
                        .iter()
                        .any(|f| f.0 != "potion" && f.0 != "custom_color")
                    {
                        return Err(Unsupported);
                    }
                    let tint = tag.get("custom_color");
                    let tint = tint.map(|v| color(v).ok_or(Malformed)).transpose()?;
                    (tag.get("potion").and_then(Tag::as_str), tint)
                }
                _ => return Err(Malformed),
            };
            let mut fields = Vec::new();
            w.bool(potion.is_some());
            if let Some(potion) = potion {
                w.varint(id("potion", &full(potion)).ok_or(Malformed)?);
                fields.push(("potion".to_string(), Tag::String(full(potion))));
            }
            w.bool(tint.is_some());
            if let Some(tint) = tint {
                w.bytes(&tint.to_be_bytes());
                fields.push(("custom_color".to_string(), Tag::Int(tint)));
            }
            w.varint(0);
            w.bool(false);
            saved = Tag::Compound(fields);
        }
        "custom_model_data" => {
            if !matches!(tag, Tag::Compound(_)) {
                return Err(Malformed);
            }
            let list = |field: &str| match tag.get(field) {
                Some(list) => items(list).ok_or(Malformed),
                None => Ok(Vec::new()),
            };
            let floats = list("floats")?;
            w.varint(floats.len() as i32);
            for value in floats {
                w.bytes(&float(value).ok_or(Malformed)?.to_be_bytes());
            }
            let flags = list("flags")?;
            w.varint(flags.len() as i32);
            for value in flags {
                w.bool(int(value, 0).ok_or(Malformed)? != 0);
            }
            let strings = list("strings")?;
            w.varint(strings.len() as i32);
            for value in strings {
                w.string(value.as_str().ok_or(Malformed)?);
            }
            let colors = list("colors")?;
            w.varint(colors.len() as i32);
            for value in colors {
                w.bytes(&color(value).ok_or(Malformed)?.to_be_bytes());
            }
        }
        _ => return Err(Unsupported),
    }
    Ok((w.into_vec(), saved))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_reach_the_wire() {
        let id = |registry: &str, _: &str| (registry == "enchantment").then_some(33);
        let ok = |name: &str, tag: Tag| encode(name, &tag, &id).map(|v| v.0);
        assert_eq!(ok("minecraft:damage", Tag::Int(300)), Ok(vec![0xAC, 0x02]));
        assert_eq!(ok("unbreakable", Tag::Compound(Vec::new())), Ok(vec![]));
        let levels = Tag::Compound(vec![("sharpness".into(), Tag::Int(5))]);
        assert_eq!(ok("enchantments", levels), Ok(vec![1, 33, 5]));
        assert_eq!(ok("damage", Tag::Int(-1)), Err(Problem::Malformed));
        assert_eq!(ok("food", Tag::Int(1)), Err(Problem::Unsupported));
    }
}
