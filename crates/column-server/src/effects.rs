//! Эффекты живых (`MobEffectInstance`, `MobEffects`): как складываются повторные, тикают и что
//! меняют в атрибутах. Про игроков и пакеты знает `game::effects`.

use crate::registries::Registries;
use column_worldgen::data::DataDir;
use column_worldgen::fxhash::FxHashMap;
use column_worldgen::nbt::Tag;
use serde_json::Value;

/// Длительность бесконечного эффекта.
pub const INFINITE: i32 = -1;

/// Наложенный эффект. За более сильным коротким прячется слабый длинный.
#[derive(Clone, Debug, PartialEq)]
pub struct Instance {
    /// Номер в реестре `mob_effect`.
    pub effect: i32,
    pub duration: i32,
    pub amplifier: i32,
    pub ambient: bool,
    pub visible: bool,
    pub icon: bool,
    pub hidden: Option<Box<Instance>>,
}

impl Instance {
    pub fn new(effect: i32, duration: i32, amplifier: i32) -> Self {
        Self {
            effect,
            duration,
            amplifier: amplifier.clamp(0, 255),
            ambient: false,
            visible: true,
            icon: true,
            hidden: None,
        }
    }

    /// Все свое, кроме спрятанного.
    fn shallow(&self) -> Self {
        Self {
            hidden: None,
            ..*self
        }
    }

    fn shorter_than(&self, other: &Self) -> bool {
        self.duration != INFINITE && (self.duration < other.duration || other.duration == INFINITE)
    }

    pub fn alive(&self) -> bool {
        self.duration == INFINITE || self.duration > 0
    }

    /// `MobEffectInstance.update`: тот же эффект наложен снова; `true`, если видимое изменилось.
    pub fn update(&mut self, new: &Self) -> bool {
        let mut changed = false;
        if new.amplifier > self.amplifier {
            if new.shorter_than(self) {
                let mut behind = self.shallow();
                behind.hidden = self.hidden.take();
                self.hidden = Some(Box::new(behind));
            }
            self.amplifier = new.amplifier;
            self.duration = new.duration;
            changed = true;
        } else if self.shorter_than(new) {
            if new.amplifier == self.amplifier {
                self.duration = new.duration;
                changed = true;
            } else if let Some(hidden) = &mut self.hidden {
                hidden.update(new);
            } else {
                self.hidden = Some(Box::new(new.shallow()));
            }
        }
        if !new.ambient && self.ambient || changed {
            self.ambient = new.ambient;
            changed = true;
        }
        if new.visible != self.visible {
            self.visible = new.visible;
            changed = true;
        }
        if new.icon != self.icon {
            self.icon = new.icon;
            changed = true;
        }
        changed
    }

    fn count_down(&mut self) {
        if let Some(hidden) = &mut self.hidden {
            hidden.count_down();
        }
        if self.duration != INFINITE && self.duration != 0 {
            self.duration = self.duration.wrapping_sub(1);
        }
    }

    /// Прошел тик; `true`, если вышел наружу спрятанный эффект.
    pub fn pass(&mut self) -> bool {
        self.count_down();
        if self.duration != 0 {
            return false;
        }
        let Some(behind) = self.hidden.take() else {
            return false;
        };
        *self = *behind;
        true
    }

    /// Запись в NBT игрока; вложенный эффект пишется без имени.
    pub fn save(&self, name: Option<&str>) -> Tag {
        let mut fields = Vec::new();
        if let Some(name) = name {
            fields.push(("id".to_string(), Tag::String(name.into())));
        }
        if self.amplifier != 0 {
            fields.push(("amplifier".into(), Tag::Byte(self.amplifier as u8 as i8)));
        }
        if self.duration != 0 {
            fields.push(("duration".into(), Tag::Int(self.duration)));
        }
        if self.ambient {
            fields.push(("ambient".into(), Tag::Byte(1)));
        }
        if !self.visible {
            fields.push(("show_particles".into(), Tag::Byte(0)));
        }
        fields.push(("show_icon".into(), Tag::Byte(self.icon.into())));
        if let Some(hidden) = &self.hidden {
            fields.push(("hidden_effect".into(), hidden.save(None)));
        }
        Tag::Compound(fields)
    }

    pub fn load(effect: i32, tag: &Tag) -> Self {
        let flag = |key: &str| tag.get(key).and_then(Tag::as_int).map(|v| v != 0);
        let number = |key: &str| tag.get(key).and_then(Tag::as_int).unwrap_or(0);
        let visible = flag("show_particles").unwrap_or(true);
        Self {
            effect,
            duration: number("duration"),
            amplifier: i32::from(number("amplifier") as u8),
            ambient: flag("ambient").unwrap_or(false),
            visible,
            icon: flag("show_icon").unwrap_or(visible),
            hidden: tag
                .get("hidden_effect")
                .map(|t| Box::new(Self::load(effect, t))),
        }
    }
}

/// Что эффект делает сам по себе каждые сколько-то тиков.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Work {
    /// Только атрибуты или правила, по которым его ищут.
    #[default]
    None,
    Regeneration,
    Poison,
    Wither,
    Hunger,
    Saturation,
    InstantHealth,
    InstantDamage,
    Absorption,
}

impl Work {
    fn of(name: &str) -> Self {
        match name {
            "minecraft:regeneration" => Self::Regeneration,
            "minecraft:poison" => Self::Poison,
            "minecraft:wither" => Self::Wither,
            "minecraft:hunger" => Self::Hunger,
            "minecraft:saturation" => Self::Saturation,
            "minecraft:instant_health" => Self::InstantHealth,
            "minecraft:instant_damage" => Self::InstantDamage,
            "minecraft:absorption" => Self::Absorption,
            _ => Self::None,
        }
    }

    /// Действует разом, а не длится.
    pub fn instant(self) -> bool {
        matches!(
            self,
            Self::Saturation | Self::InstantHealth | Self::InstantDamage
        )
    }

    /// `shouldApplyEffectTickThisTick`: сдвиг берется по модулю 32, как в Java.
    pub fn due(self, ticks: i32, amplifier: i32) -> bool {
        let every = |base: i32| {
            let interval = base.wrapping_shr(amplifier as u32);
            interval <= 0 || ticks % interval == 0
        };
        match self {
            Self::None => false,
            Self::Regeneration => every(50),
            Self::Poison => every(25),
            Self::Wither => every(40),
            Self::Hunger | Self::Absorption => true,
            Self::Saturation | Self::InstantHealth | Self::InstantDamage => ticks >= 1,
        }
    }
}

/// Как складываются добавки к атрибуту.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Add,
    MultipliedBase,
    MultipliedTotal,
}

#[derive(Clone, Debug)]
pub struct Modifier {
    /// Имя добавки: по нему клиент заменяет прежнюю.
    pub key: String,
    pub attribute: i32,
    pub amount: f64,
    pub operation: Operation,
}

/// Заданное командой `/attribute`: свои основы и постоянные добавки. Переживает смерть.
#[derive(Clone, Debug, Default)]
pub struct Commanded {
    pub bases: std::collections::BTreeMap<i32, f64>,
    pub modifiers: Vec<Modifier>,
}

/// Атрибут игрока: сколько без добавок и в каких пределах.
#[derive(Clone, Copy, Debug)]
pub struct Attribute {
    pub base: f64,
    pub min: f64,
    pub max: f64,
    pub synced: bool,
}

/// `AttributeInstance.calculateValue`.
pub fn value(attribute: &Attribute, modifiers: &[(Operation, f64)]) -> f64 {
    let of = |wanted| modifiers.iter().filter(move |m| m.0 == wanted).map(|m| m.1);
    let base = of(Operation::Add).fold(attribute.base, |sum, amount| sum + amount);
    let total = of(Operation::MultipliedBase).fold(base, |sum, amount| sum + base * amount);
    let total = of(Operation::MultipliedTotal).fold(total, |all, amount| all * (1.0 + amount));
    total.clamp(attribute.min, attribute.max)
}

/// Чем эффект пылит: частица и ее цвет, если она цветная.
#[derive(Clone, Copy, Debug)]
pub struct Particle {
    pub kind: i32,
    pub color: Option<i32>,
}

#[derive(Clone, Debug)]
pub struct Effect {
    pub name: String,
    pub work: Work,
    pub particle: Particle,
    /// Цвет самого эффекта: им красятся брызги зелья.
    pub tint: Option<i32>,
    pub modifiers: Vec<Modifier>,
}

/// Все, что известно об эффектах и зельях (`derived/effects.txt`).
pub struct Effects {
    effects: FxHashMap<i32, Effect>,
    ids: FxHashMap<String, i32>,
    /// Эффекты зелья по его номеру в реестре.
    potions: FxHashMap<i32, Vec<Instance>>,
    attributes: FxHashMap<i32, (String, Attribute)>,
}

impl Effects {
    pub fn load(data: &DataDir, registries: &Registries) -> Result<Self, String> {
        let text = data.derived("effects")?;
        let id = |registry: &str, name: &str| registries.id(registry, name);
        let mut effects = FxHashMap::default();
        let mut potions: FxHashMap<i32, Vec<Instance>> = FxHashMap::default();
        let mut attributes = FxHashMap::default();
        for line in text.lines() {
            let broken = || format!("effects.txt: {line}");
            let number = |s: &str| s.parse::<f64>().map_err(|_| broken());
            let whole = |s: &str| s.parse::<i32>().map_err(|_| broken());
            match line.split(' ').collect::<Vec<_>>()[..] {
                ["attribute", name, base, min, max, synced] => {
                    let attribute = Attribute {
                        base: number(base)?,
                        min: number(min)?,
                        max: number(max)?,
                        synced: synced == "1",
                    };
                    attributes.insert(id("attribute", name)?, (name.to_string(), attribute));
                }
                ["effect", name, particle, color, ref rest @ ..] => {
                    let tint = rest.first().map(|t| whole(t)).transpose()?;
                    let effect = Effect {
                        name: name.to_string(),
                        work: Work::of(name),
                        particle: Particle {
                            kind: id("particle_type", particle)?,
                            color: (color != "-").then(|| whole(color)).transpose()?,
                        },
                        tint,
                        modifiers: Vec::new(),
                    };
                    let mut effect = effect;
                    effect.tint = effect.tint.or(effect.particle.color);
                    effects.insert(id("mob_effect", name)?, effect);
                }
                ["modifier", name, attribute, amount, operation, key] => {
                    let effect: &mut Effect = effects
                        .get_mut(&id("mob_effect", name)?)
                        .ok_or_else(broken)?;
                    effect.modifiers.push(Modifier {
                        key: key.to_string(),
                        attribute: id("attribute", attribute)?,
                        amount: number(amount)?,
                        operation: match operation {
                            "0" => Operation::Add,
                            "1" => Operation::MultipliedBase,
                            "2" => Operation::MultipliedTotal,
                            _ => return Err(broken()),
                        },
                    });
                }
                [
                    "potion",
                    name,
                    effect,
                    duration,
                    amplifier,
                    ambient,
                    visible,
                    icon,
                ] => {
                    let mut instance = Instance::new(
                        id("mob_effect", effect)?,
                        whole(duration)?,
                        whole(amplifier)?,
                    );
                    instance.ambient = ambient == "1";
                    instance.visible = visible == "1";
                    instance.icon = icon == "1";
                    potions
                        .entry(id("potion", name)?)
                        .or_default()
                        .push(instance);
                }
                _ => return Err(broken()),
            }
        }
        let ids = effects
            .iter()
            .map(|(&id, e)| (e.name.clone(), id))
            .collect();
        Ok(Self {
            ids,
            effects,
            potions,
            attributes,
        })
    }

    pub fn get(&self, effect: i32) -> Option<&Effect> {
        self.effects.get(&effect)
    }

    /// Номер эффекта по имени.
    pub fn id(&self, name: &str) -> Option<i32> {
        self.ids.get(name).copied()
    }

    /// Имя эффекта по номеру.
    pub fn name(&self, effect: i32) -> Option<String> {
        let found = self.ids.iter().find(|(_, id)| **id == effect);
        found.map(|(name, _)| name.clone())
    }

    pub fn potion(&self, potion: i32) -> &[Instance] {
        self.potions.get(&potion).map_or(&[], Vec::as_slice)
    }

    /// Номер атрибута по имени.
    pub fn attribute_id(&self, name: &str) -> Option<i32> {
        let mut all = self.attributes.iter();
        all.find(|(_, (n, _))| n == name).map(|(id, _)| *id)
    }

    pub fn attribute(&self, attribute: i32) -> Option<(&str, Attribute)> {
        self.attributes
            .get(&attribute)
            .map(|(name, a)| (name.as_str(), *a))
    }
}

/// Что делает съеденное или выпитое (`on_consume_effects`).
#[derive(Clone, Debug)]
pub enum Consume {
    /// Накладывает эффекты с такой вероятностью.
    Apply(Vec<Instance>, f32),
    Remove(Vec<i32>),
    ClearAll,
    /// Переносит в случайное место в пределах такого поперечника (плод хоруса).
    Teleport(f32),
}

/// Разбирает компонент `consumable` предмета; звуки сюда не входят.
pub fn consumes(components: &Value, registries: &Registries) -> Vec<Consume> {
    listed(
        &components["minecraft:consumable"]["on_consume_effects"],
        registries,
    )
}

/// Что делает предмет, спасающий от смерти (`death_protection`), если он такой.
pub fn protection(components: &Value, registries: &Registries) -> Option<Vec<Consume>> {
    let found = components.get("minecraft:death_protection")?;
    Some(listed(&found["death_effects"], registries))
}

fn listed(list: &Value, registries: &Registries) -> Vec<Consume> {
    let id = |name: &Value| registries.id("mob_effect", name.as_str()?).ok();
    let one = |entry: &Value| {
        Some(match entry["type"].as_str()? {
            "minecraft:apply_effects" => {
                let effects = entry["effects"].as_array()?.iter().filter_map(|e| {
                    let number = |key: &str| e[key].as_i64().unwrap_or(0) as i32;
                    let mut instance =
                        Instance::new(id(&e["id"])?, number("duration"), number("amplifier"));
                    instance.ambient = e["ambient"].as_bool().unwrap_or(false);
                    instance.visible = e["show_particles"].as_bool().unwrap_or(true);
                    instance.icon = e["show_icon"].as_bool().unwrap_or(instance.visible);
                    Some(instance)
                });
                let chance = entry["probability"].as_f64().unwrap_or(1.0) as f32;
                Consume::Apply(effects.collect(), chance)
            }
            "minecraft:remove_effects" => {
                let gone = &entry["effects"];
                let many = gone.as_array().map(|a| a.iter().filter_map(id).collect());
                Consume::Remove(many.unwrap_or_else(|| id(gone).into_iter().collect()))
            }
            "minecraft:clear_all_effects" => Consume::ClearAll,
            "minecraft:teleport_randomly" => {
                Consume::Teleport(entry["diameter"].as_f64().unwrap_or(16.0) as f32)
            }
            _ => return None,
        })
    };
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(one)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_weak_long_effect_waits_behind_a_strong_short_one() {
        let mut held = Instance::new(1, 100, 0);
        assert!(held.update(&Instance::new(1, 2, 1)));
        assert_eq!((held.amplifier, held.duration), (1, 2));
        assert!(!held.pass());
        assert!(held.pass());
        assert_eq!((held.amplifier, held.duration), (0, 98));
    }

    fn state(held: Option<&Instance>) -> String {
        let mut out = String::new();
        let mut at = held;
        while let Some(i) = at {
            let flags = [i.ambient, i.visible, i.icon].map(u8::from);
            out += &format!(
                " {},{},{},{},{}",
                i.amplifier, i.duration, flags[0], flags[1], flags[2]
            );
            at = i.hidden.as_deref();
        }
        out
    }

    /// Эталон `ORACLE_ONLY=effects`: повторные наложения и тики.
    #[test]
    fn stacking_and_ticking_match_vanilla() {
        let golden = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/effects.txt");
        let golden = std::fs::read_to_string(golden).unwrap();
        let (mut name, mut held, mut age) = (String::new(), None::<Instance>, 0);
        let mut steps = 0;
        for line in golden.lines() {
            if let Some(next) = line.strip_prefix("case ") {
                (name, held, age) = (next.to_string(), None, 0);
                continue;
            }
            let (step, expected) = line.split_once(" :").unwrap();
            let words: Vec<&str> = step.split(' ').collect();
            let number = |at: usize| words[at].parse::<i32>().unwrap();
            let work = Work::of(&name);
            match words[0] {
                "add" => {
                    let mut added = Instance::new(0, number(2), number(1));
                    [added.ambient, added.visible, added.icon] =
                        [3, 4, 5].map(|at| number(at) == 1);
                    let changed = match &mut held {
                        Some(held) => held.update(&added),
                        None => {
                            held = Some(added);
                            true
                        }
                    };
                    assert_eq!(changed, number(6) == 1, "{name}: {line}");
                }
                _ => {
                    let mut dues = String::new();
                    for _ in 0..number(1) {
                        let Some(effect) = &mut held else {
                            break;
                        };
                        let count = if effect.duration == INFINITE {
                            age
                        } else {
                            effect.duration
                        };
                        dues.push(if work.due(count, effect.amplifier) {
                            '1'
                        } else {
                            '0'
                        });
                        effect.pass();
                        age += 1;
                        if !effect.alive() {
                            held = None;
                        }
                    }
                    assert_eq!(dues, words.get(2).copied().unwrap_or(""), "{name}: {line}");
                }
            }
            assert_eq!(state(held.as_ref()), expected, "{name}: {line}");
            steps += 1;
        }
        assert!(steps > 1000);
    }

    #[test]
    fn saved_effects_come_back() {
        let mut held = Instance::new(3, INFINITE, 2);
        held.ambient = true;
        held.hidden = Some(Box::new(Instance::new(3, 40, 1)));
        assert_eq!(Instance::load(3, &held.save(Some("minecraft:haste"))), held);
    }

    #[test]
    fn shifts_wrap_like_java() {
        // 50 >> 32 в Java это снова 50
        assert!(Work::Regeneration.due(50, 32));
        assert!(!Work::Regeneration.due(49, 32));
        assert!(Work::Regeneration.due(7, 6));
    }
}
