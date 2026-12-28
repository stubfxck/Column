//! Компоненты фейерверков (`FireworkExplosion` и `Fireworks`) в сетевом и сохраняемом виде.

use column_protocol::wire::{Reader, Writer};
use column_worldgen::nbt::Tag;

/// Формы взрыва по номерам (`FireworkExplosion.Shape`).
pub const SHAPES: [&str; 5] = ["small_ball", "large_ball", "star", "creeper", "burst"];

/// Один взрыв: форма, цвета, цвета угасания, след и мерцание.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Explosion {
    pub shape: usize,
    pub colors: Vec<i32>,
    pub fade: Vec<i32>,
    pub trail: bool,
    pub twinkle: bool,
}

/// Начинка ракеты: сколько порохов тяги и какие взрывы.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fireworks {
    pub flight: i32,
    pub explosions: Vec<Explosion>,
}

fn colors(r: &mut Reader) -> Option<Vec<i32>> {
    let count = r.varint().ok()?;
    (0..count).map(|_| r.i32().ok()).collect()
}

fn write_colors(w: &mut Writer, colors: &[i32]) {
    w.varint(colors.len() as i32);
    colors.iter().for_each(|&c| w.i32(c));
}

/// Список чисел в NBT бывает и массивом, и списком.
fn numbers(tag: Option<&Tag>) -> Vec<i32> {
    match tag {
        Some(Tag::IntArray(values)) => values.clone(),
        Some(Tag::List(values)) => values.iter().filter_map(Tag::as_int).collect(),
        _ => Vec::new(),
    }
}

fn flag(tag: &Tag, name: &str) -> bool {
    tag.get(name).and_then(Tag::as_int).unwrap_or(0) != 0
}

fn field(name: &str, value: Tag) -> (String, Tag) {
    (name.to_string(), value)
}

impl Explosion {
    pub fn read(r: &mut Reader) -> Option<Self> {
        Some(Self {
            shape: usize::try_from(r.varint().ok()?).ok()?,
            colors: colors(r)?,
            fade: colors(r)?,
            trail: r.bool().ok()?,
            twinkle: r.bool().ok()?,
        })
    }

    pub fn write(&self, w: &mut Writer) {
        w.varint(self.shape as i32);
        write_colors(w, &self.colors);
        write_colors(w, &self.fade);
        w.bool(self.trail);
        w.bool(self.twinkle);
    }

    pub fn from_tag(tag: &Tag) -> Self {
        let shape = tag.get("shape").and_then(Tag::as_str);
        Self {
            shape: shape
                .and_then(|name| SHAPES.iter().position(|&s| s == name))
                .unwrap_or(0),
            colors: numbers(tag.get("colors")),
            fade: numbers(tag.get("fade_colors")),
            trail: flag(tag, "has_trail"),
            twinkle: flag(tag, "has_twinkle"),
        }
    }

    pub fn to_tag(&self) -> Tag {
        let list = |values: &[i32]| Tag::List(values.iter().map(|&v| Tag::Int(v)).collect());
        let shape = SHAPES.get(self.shape).unwrap_or(&SHAPES[0]);
        let mut fields = vec![field("shape", Tag::String((*shape).to_string()))];
        if !self.colors.is_empty() {
            fields.push(field("colors", list(&self.colors)));
        }
        if !self.fade.is_empty() {
            fields.push(field("fade_colors", list(&self.fade)));
        }
        if self.trail {
            fields.push(field("has_trail", Tag::Byte(1)));
        }
        if self.twinkle {
            fields.push(field("has_twinkle", Tag::Byte(1)));
        }
        Tag::Compound(fields)
    }

    pub fn wire(&self) -> Vec<u8> {
        let mut w = Writer::new();
        self.write(&mut w);
        w.into_vec()
    }
}

impl Fireworks {
    pub fn read(r: &mut Reader) -> Option<Self> {
        let flight = r.varint().ok()?;
        let count = r.varint().ok()?;
        let explosions = (0..count)
            .map(|_| Explosion::read(r))
            .collect::<Option<_>>()?;
        Some(Self { flight, explosions })
    }

    pub fn wire(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.varint(self.flight);
        w.varint(self.explosions.len() as i32);
        self.explosions.iter().for_each(|e| e.write(&mut w));
        w.into_vec()
    }

    pub fn from_tag(tag: &Tag) -> Self {
        let flight = tag.get("flight_duration").and_then(Tag::as_int);
        let explosions = tag.get("explosions").and_then(Tag::as_list);
        Self {
            flight: flight.unwrap_or(0),
            explosions: explosions
                .map(|list| list.iter().map(Explosion::from_tag).collect())
                .unwrap_or_default(),
        }
    }

    pub fn to_tag(&self) -> Tag {
        let mut fields = vec![field("flight_duration", Tag::Byte(self.flight as i8))];
        if !self.explosions.is_empty() {
            let explosions = self.explosions.iter().map(Explosion::to_tag).collect();
            fields.push(field("explosions", Tag::List(explosions)));
        }
        Tag::Compound(fields)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rocket_survives_the_wire_and_the_disk() {
        let made = Fireworks {
            flight: 3,
            explosions: vec![Explosion {
                shape: 4,
                colors: vec![11_743_532, 15_790_320],
                fade: vec![1_973_019],
                trail: true,
                twinkle: false,
            }],
        };
        let wire = made.wire();
        assert_eq!(Fireworks::read(&mut Reader::new(&wire)), Some(made.clone()));
        assert_eq!(Fireworks::from_tag(&made.to_tag()), made);
    }
}
