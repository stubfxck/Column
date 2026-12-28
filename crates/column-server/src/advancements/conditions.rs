//! Условия на урон и перемещение, общие для нескольких триггеров.

use column_worldgen::data::full_id;
use serde_json::Value;

use super::{ItemMatch, Loader};

/// Урон, о котором сообщает событие.
#[derive(Clone, Copy, Debug)]
pub struct Damage<'a> {
    /// Тип урона.
    pub kind: &'a str,
    /// Вид прямого виновника: стрела, трезубец, сам игрок.
    pub direct: &'a str,
    /// Что у прямого виновника в руке.
    pub weapon: Option<i32>,
    /// Сколько било до брони и щита.
    pub dealt: f32,
    pub blocked: bool,
}

/// `DamagePredicate` и `DamageSourcePredicate`.
#[derive(Debug, Default)]
pub struct DamageMatch {
    /// Набор типов урона и должен ли тип в нем быть.
    tags: Vec<(Vec<String>, bool)>,
    /// Виды прямого виновника; пусто значит любой.
    direct: Vec<String>,
    weapon: Option<ItemMatch>,
    dealt: Option<f32>,
    blocked: Option<bool>,
}

impl DamageMatch {
    pub fn test(&self, damage: &Damage) -> bool {
        let tagged = |(set, expected): &(Vec<String>, bool)| {
            set.iter().any(|name| name == damage.kind) == *expected
        };
        self.tags.iter().all(tagged)
            && (self.direct.is_empty() || self.direct.iter().any(|d| d == damage.direct))
            && self
                .weapon
                .as_ref()
                .is_none_or(|m| damage.weapon.is_some_and(|w| m.test(w)))
            && self.dealt.is_none_or(|least| damage.dealt >= least)
            && self.blocked.is_none_or(|b| b == damage.blocked)
    }
}

/// Как перемещался игрок.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    /// Падал и остановился.
    Fall,
    /// Подброшен взрывом и начал падать.
    Blast,
    /// Висит под левитацией.
    Levitation,
    /// Вернулся из Незера.
    NetherTravel,
}

/// Путь от точки до точки.
#[derive(Clone, Copy, Debug)]
pub struct Trip<'a> {
    pub motion: Motion,
    pub from: [f64; 3],
    pub to: [f64; 3],
    /// Вид того, чей взрыв подбросил.
    pub cause: Option<&'a str>,
}

/// Условие на путь: перепад, расстояние по горизонтали, высоты концов и виновник.
#[derive(Debug)]
pub struct MoveMatch {
    motion: Motion,
    vertical: f64,
    horizontal: f64,
    from_above: f64,
    to_below: f64,
    cause: Option<String>,
}

impl MoveMatch {
    pub fn test(&self, trip: &Trip) -> bool {
        let [dx, dy, dz] = [0, 1, 2].map(|i| trip.to[i] - trip.from[i]);
        self.motion == trip.motion
            && dy.abs() >= self.vertical
            && dx.hypot(dz) >= self.horizontal
            && trip.from[1] >= self.from_above
            && trip.to[1] <= self.to_below
            && self.cause.as_deref().is_none_or(|c| Some(c) == trip.cause)
    }

    /// Разбирает условия триггера; `None`, когда в них есть незнакомое.
    pub(super) fn read(motion: Motion, conditions: &Value) -> Option<Self> {
        let mut found = Self {
            motion,
            vertical: 0.0,
            horizontal: 0.0,
            from_above: f64::NEG_INFINITY,
            to_below: f64::INFINITY,
            cause: None,
        };
        for (key, value) in conditions.as_object()? {
            match key.as_str() {
                "distance" => {
                    for (axis, range) in value.as_object()? {
                        let least = only(range, "min")?.as_f64()?;
                        match axis.as_str() {
                            "y" => found.vertical = least,
                            "horizontal" => found.horizontal = least,
                            _ => return None,
                        }
                    }
                }
                "start_position" => {
                    let height = only(only(value, "position")?, "y")?;
                    found.from_above = only(height, "min")?.as_f64()?;
                }
                "player" => {
                    let location = only(entity(value)?, "minecraft:location")?;
                    let height = only(only(location, "position")?, "y")?;
                    found.to_below = only(height, "max")?.as_f64()?;
                }
                "cause" => {
                    let kind = only(entity(value)?, "minecraft:entity_type")?;
                    found.cause = Some(full_id(kind.as_str()?));
                }
                _ => return None,
            }
        }
        Some(found)
    }
}

/// Единственное поле `key` объекта.
pub(super) fn only<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    let fields = value.as_object()?;
    fields.get(key).filter(|_| fields.len() == 1)
}

/// Условия на существо из списка из одного `entity_properties`.
pub(super) fn entity(list: &Value) -> Option<&Value> {
    let [one] = list.as_array()?.as_slice() else {
        return None;
    };
    one.get("predicate")
}

impl Loader<'_> {
    /// Имена записей реестра по имени или метке.
    fn names(&self, registry: &str, value: &str) -> Result<Vec<String>, String> {
        let Some(tag) = value.strip_prefix('#') else {
            return Ok(vec![full_id(value)]);
        };
        let ids = self
            .registries
            .tag(registry, &full_id(tag))
            .ok_or_else(|| format!("нет метки {tag}"))?;
        let all = self.registries.entries(registry);
        Ok(all
            .filter(|e| ids.contains(&e.1))
            .map(|e| e.0.to_string())
            .collect())
    }

    /// Условие на урон; `None`, когда в нем есть незнакомое.
    pub(super) fn damage(&self, value: &Value) -> Result<Option<DamageMatch>, String> {
        let mut found = DamageMatch::default();
        Ok(self.read_damage(value, &mut found)?.then_some(found))
    }

    fn read_damage(&self, value: &Value, found: &mut DamageMatch) -> Result<bool, String> {
        let Some(fields) = value.as_object() else {
            return Ok(false);
        };
        for (key, value) in fields {
            match key.as_str() {
                "type" => {
                    if !self.read_damage(value, found)? {
                        return Ok(false);
                    }
                }
                "tags" => {
                    for tag in value.as_array().into_iter().flatten() {
                        let (Some(id), Some(expected)) =
                            (tag["id"].as_str(), tag["expected"].as_bool())
                        else {
                            return Ok(false);
                        };
                        let names = self.names("damage_type", &format!("#{id}"))?;
                        found.tags.push((names, expected));
                    }
                }
                "direct_entity" => {
                    for (key, value) in value.as_object().into_iter().flatten() {
                        match key.as_str() {
                            "minecraft:entity_type" => {
                                let Some(kind) = value.as_str() else {
                                    return Ok(false);
                                };
                                found.direct = self.names("entity_type", kind)?;
                            }
                            "minecraft:equipment" => {
                                let Some(hand) = only(value, "mainhand") else {
                                    return Ok(false);
                                };
                                found.weapon = Some(self.matched(hand)?);
                            }
                            _ => return Ok(false),
                        }
                    }
                }
                "dealt" => {
                    let Some(least) = only(value, "min").and_then(Value::as_f64) else {
                        return Ok(false);
                    };
                    found.dealt = Some(least as f32);
                }
                "blocked" => found.blocked = value.as_bool(),
                _ => return Ok(false),
            }
        }
        Ok(true)
    }
}
