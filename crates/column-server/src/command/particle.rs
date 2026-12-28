//! Довод частицы (`ParticleArgument`): имя и, где нужны, ее настройки в SNBT. Настройки
//! проверяются и пишутся так, как их ждет клиент.

use column_protocol::wire::Writer;
use column_worldgen::features::level::BlockData;
use column_worldgen::nbt::Tag;

/// Разобранная частица: имя и настройки, если они были.
#[derive(Debug, Clone, PartialEq)]
pub struct Particle {
    pub name: String,
    pub options: Option<Tag>,
}

/// Кто знает номера состояний и предметов.
pub struct Ids<'a> {
    pub blocks: &'a BlockData,
    pub item: &'a dyn Fn(&str) -> Option<i32>,
}

fn number(tag: &Tag) -> Option<f64> {
    match tag {
        Tag::Byte(v) => Some(f64::from(*v)),
        Tag::Short(v) => Some(f64::from(*v)),
        Tag::Int(v) => Some(f64::from(*v)),
        Tag::Long(v) => Some(*v as f64),
        Tag::Float(v) => Some(f64::from(*v)),
        Tag::Double(v) => Some(*v),
        _ => None,
    }
}

fn list<const N: usize>(tag: &Tag) -> Option<[f64; N]> {
    let values: Option<Vec<f64>> = match tag {
        Tag::List(values) => values.iter().map(number).collect(),
        Tag::IntArray(values) => Some(values.iter().map(|&v| f64::from(v)).collect()),
        Tag::LongArray(values) => Some(values.iter().map(|&v| v as f64).collect()),
        Tag::ByteArray(values) => Some(values.iter().map(|&v| f64::from(v as i8)).collect()),
        _ => None,
    };
    values?.try_into().ok()
}

/// Доля цвета в восьми битах.
fn channel(value: f64) -> i32 {
    (value as f32 * 255.0).floor() as i32 & 0xff
}

/// Цвет числом или долями: `RGB` из трех, `ARGB` из четырех.
fn color(tag: &Tag, alpha: bool) -> Option<i32> {
    if let Some(value) = number(tag) {
        return Some(value as i64 as i32);
    }
    let [r, g, b, a] = if alpha {
        list::<4>(tag)?
    } else {
        let [r, g, b] = list::<3>(tag)?;
        [r, g, b, 1.0]
    };
    Some(channel(a) << 24 | channel(r) << 16 | channel(g) << 8 | channel(b))
}

fn state(tag: &Tag, blocks: &BlockData) -> Option<u16> {
    let reg = &blocks.reg;
    let full = |name: &str| {
        if name.contains(':') {
            name.to_string()
        } else {
            format!("minecraft:{name}")
        }
    };
    if let Some(name) = tag.as_str() {
        return reg.default_state(&full(name));
    }
    let mut state = reg.default_state(&full(tag.get("Name")?.as_str()?))?;
    if let Some(Tag::Compound(properties)) = tag.get("Properties") {
        for (name, value) in properties {
            let value = value.as_str()?;
            state = reg.with_property(state, name, value).unwrap_or(state);
        }
    }
    Some(state)
}

/// Настройки частицы байтами, какими они идут за ее номером. `None`, если они не подходят.
pub fn encode(particle: &Particle, ids: &Ids) -> Option<Vec<u8>> {
    let options = particle.options.as_ref();
    let field = |name: &str| options.and_then(|o| o.get(name));
    let float = |name: &str| field(name).and_then(number).map(|v| v as f32);
    let int = |name: &str| field(name).and_then(number).map(|v| v as i64 as i32);
    // необязательное поле: нет это значение по умолчанию, негодное это ошибка
    let or = |name: &str, default: f32| match field(name) {
        None => Some(default),
        Some(tag) => number(tag).map(|v| v as f32),
    };
    let scale = || float("scale").filter(|v| (0.01..=4.0).contains(v));
    let mut w = Writer::default();
    let name = particle.name.strip_prefix("minecraft:").unwrap_or(&particle.name);
    match name {
        "block" | "block_marker" | "falling_dust" | "dust_pillar" | "block_crumble" => {
            w.varint(i32::from(state(field("block_state")?, ids.blocks)?));
        }
        "dust" => {
            w.i32(color(field("color")?, false)?);
            w.f32(scale()?);
        }
        "dust_color_transition" => {
            w.i32(color(field("from_color")?, false)?);
            w.i32(color(field("to_color")?, false)?);
            w.f32(scale()?);
        }
        "entity_effect" | "tinted_leaves" | "flash" => {
            w.i32(color(field("color")?, true)?);
        }
        "effect" | "instant_effect" => {
            let shade = match field("color") {
                None => -1,
                Some(tag) => color(tag, false)?,
            };
            w.i32(shade);
            w.f32(or("power", 1.0)?);
        }
        "dragon_breath" => w.f32(or("power", 1.0)?),
        "geyser" => w.i32(int("water_blocks").filter(|&v| v > 0)?),
        "geyser_base" => {
            w.i32(int("water_blocks").filter(|&v| v > 0)?);
            w.f32(float("burst_impulse_base")?);
        }
        "sculk_charge" => w.f32(float("roll")?),
        "shriek" => w.varint(int("delay")?),
        "vibration" => {
            let destination = field("destination")?;
            let kind = destination.get("type")?.as_str()?;
            if kind.strip_prefix("minecraft:").unwrap_or(kind) != "block" {
                return None;
            }
            let [x, y, z] = list::<3>(destination.get("pos")?)?.map(|v| v as i32);
            w.varint(0);
            w.position(x, y, z);
            w.varint(int("arrival_in_ticks")?);
        }
        "trail" => {
            for axis in list::<3>(field("target")?)? {
                w.f64(axis);
            }
            w.i32(color(field("color")?, false)?);
            w.varint(int("duration").filter(|&v| v > 0)?);
        }
        "item" => {
            let item = field("item")?;
            let (name, count) = match item.as_str() {
                Some(name) => (name, 1),
                None => {
                    let count = match item.get("count") {
                        None => 1,
                        Some(tag) => number(tag)? as i32,
                    };
                    (item.get("id")?.as_str()?, count)
                }
            };
            if !(1..=99).contains(&count) || item.get("components").is_some() {
                return None;
            }
            let name = if name.contains(':') {
                name.to_string()
            } else {
                format!("minecraft:{name}")
            };
            w.varint((ids.item)(&name)?);
            w.varint(count);
            // своих компонентов нет: ничего не добавлено и не убрано
            w.varint(0);
            w.varint(0);
        }
        // остальным настройки не нужны
        _ => {}
    }
    Some(w.into_vec())
}
