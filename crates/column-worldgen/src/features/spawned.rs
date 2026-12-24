//! Сущности, которые генератор ставит вместе с постройками: записи в формате ванили, которые
//! чанк хранит до первой загрузки сервером.

use crate::nbt::Tag;

pub fn doubles(values: [f64; 3]) -> Tag {
    Tag::List(values.map(Tag::Double).to_vec())
}

fn angles(yaw: f32, pitch: f32) -> Tag {
    Tag::List(vec![Tag::Float(yaw), Tag::Float(pitch)])
}

/// Запись сущности `id` на месте `pos`, повернутой на `yaw`; номер ей выдаст сервер.
pub fn record(id: &str, pos: [f64; 3], yaw: f32, extra: Vec<(&str, Tag)>) -> Tag {
    let mut fields = vec![
        ("id".to_string(), Tag::String(id.to_string())),
        ("Pos".to_string(), doubles(pos)),
        ("Rotation".to_string(), angles(yaw, 0.0)),
    ];
    fields.extend(extra.into_iter().map(|(name, tag)| (name.to_string(), tag)));
    Tag::Compound(fields)
}

/// Существо постройки: стоит посреди клетки и не пропадает вдали.
pub fn resident(id: &str, (x, y, z): (i32, i32, i32)) -> Tag {
    let pos = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
    record(id, pos, 0.0, vec![("PersistenceRequired", Tag::Byte(1))])
}

/// Запись из шаблона на новом месте: прежние место, поворот и номер заменяются.
pub fn moved(nbt: &Tag, pos: [f64; 3], turn: impl Fn(f32) -> f32) -> Tag {
    let Tag::Compound(fields) = nbt else {
        return Tag::Compound(Vec::new());
    };
    let (mut yaw, mut pitch) = (0.0, 0.0);
    if let Some([Tag::Float(a), Tag::Float(b)]) = nbt.get("Rotation").and_then(Tag::as_list) {
        (yaw, pitch) = (*a, *b);
    }
    let mut out: Vec<(String, Tag)> = fields
        .iter()
        .filter(|(name, _)| !matches!(name.as_str(), "Pos" | "Rotation" | "UUID"))
        .cloned()
        .collect();
    out.push(("Pos".to_string(), doubles(pos)));
    out.push(("Rotation".to_string(), angles(turn(yaw), pitch)));
    Tag::Compound(out)
}
