//! Разборщики доводов (`net.minecraft.commands.arguments`): имена, селекторы, точки, время,
//! блоки. Каждый читает довод с того места, где стоит читатель.

use super::item_input::{self, ItemInput, Problem};
use column_worldgen::nbt::Tag;
use column_protocol::text::Text;
use column_worldgen::features::level::Heightmap;
use column_worldgen::features::level::BlockData;

use super::board::Holder;
use super::nbt_path;
use super::particle::{self, Particle};
use super::reader::Reader;
use super::selector;
use super::{
    BlockFilter, BlockInput, Coord, Coords, ItemFilter, Message, NOWHERE, ParseError, Selector,
    Value,
};
use crate::game::survival::MODES;
use crate::scoreboard;

type Parsed<T> = Result<T, ParseError>;

/// Вид довода в дереве команд с настройками.
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Greedy,
    /// `ResourceKeyArgument`: имя записи реестра, которого у клиента может не быть.
    ResourceKey {
        registry: &'static str,
    },
    /// `StringArgumentType.word`.
    Word,
    /// `StringArgumentType.string`: слово или строка в кавычках.
    Phrase,
    IntRange,
    /// `Vec2Argument`: точка по горизонтали.
    Vec2,
    /// `ColumnPosArgument`: столбец клеток.
    ColumnPos,
    Double {
        min: f64,
        max: f64,
    },
    Message,
    Entity {
        single: bool,
        players: bool,
    },
    GameProfile,
    Time {
        min: i32,
    },
    Float {
        min: f32,
        max: f32,
    },
    Resource {
        registry: String,
    },
    /// Запись реестра или `#тег`.
    ResourceOrTag {
        registry: String,
    },
    /// То же без проверки: есть ли такие, решает команда.
    ResourceOrTagKey {
        registry: String,
    },
    /// `DimensionArgument`: имя измерения, есть ли такое, решает команда.
    Dimension,
    /// `ScoreHolderArgument`: участники табло.
    ScoreHolder {
        multiple: bool,
    },
    /// Имя цели табло: есть ли такая, решает команда.
    Objective,
    Criteria,
    /// Действие `scoreboard players operation`.
    Operation,
    /// Место показа табло.
    Slot,
    /// Имя команды игроков.
    Team,
    TeamColor,
    /// `HexColorArgument`: цвет из трех или шести шестнадцатеричных цифр.
    HexColor,
    /// Стиль компонента в записи SNBT.
    Style,
    Location,
    Vec3,
    /// `Vec3Argument` без поправки на середину клетки: разброс.
    Offset,
    /// `ParticleArgument`.
    Particle,
    /// `SlotArgument`: одно место инвентаря.
    ItemSlot,
    /// Модификатор предмета: имя или запись на месте.
    LootModifier,
    /// Таблица добычи по имени.
    LootTable,
    BlockPos,
    Rotation,
    Anchor,
    /// Составной тег в записи SNBT.
    Nbt,
    /// Текстовый компонент в записи SNBT.
    Component,
    BlockState,
    BlockPredicate,
    ItemStack,
    ItemPredicate,
    GameMode,
    Bool,
    /// Путь внутри NBT.
    NbtPath,
    /// Любой тег в записи SNBT.
    NbtTag,
    /// Оси из букв `x`, `y`, `z`.
    Swizzle,
    Heightmap,
    /// Имя места или набора мест инвентаря.
    Slots,
    /// Промежуток дробных.
    FloatRange,
    /// Предикат из набора данных или записанный на месте.
    LootPredicate,
    /// Функция или `#тег` функций.
    Function,
    /// `IntegerArgumentType` с границами.
    Int {
        min: i32,
        max: i32,
    },
}

/// Что нужно разборщикам кроме самой строки.
pub struct Context<'a> {
    pub data: &'a BlockData,
    /// Селекторы `@` разрешены с уровнем прав 2.
    pub selectors: bool,
    /// Имена записей реестров для `resource`.
    pub resources: &'a dyn Fn(&str, &str) -> bool,
}

pub fn parse(kind: &Kind, r: &mut Reader, context: &Context) -> Parsed<Value> {
    Ok(match kind {
        Kind::Greedy => Value::Text(r.rest().to_string()),
        Kind::Word => Value::Text(r.unquoted().to_string()),
        Kind::Phrase => Value::Text(r.string()?),
        Kind::IntRange => {
            let start = r.cursor();
            let range = selector::ordered(selector::range::<i32>(r, "int")?, start)?;
            Value::Range(range.min, range.max)
        }
        &Kind::Double { min, max } => Value::Double(double(r, min, max)?),
        Kind::Message => Value::Message(message(r, context)?),
        &Kind::Entity { single, players } => Value::Selector(entity(r, context, single, players)?),
        Kind::GameProfile => Value::Selector(game_profile(r, context)?),
        &Kind::Time { min } => Value::Int(ticks(r, min)?),
        &Kind::Float { min, max } => Value::Float(float(r, min, max)?),
        // есть ли такая запись, выясняется при выполнении
        Kind::ResourceKey { .. } => Value::Text(r.identifier()?),
        Kind::Resource { registry } => {
            let name = r.identifier()?;
            if !(context.resources)(registry, &name) {
                let args = vec![name.into(), registry.clone().into()];
                return Err(ParseError::with(
                    "argument.resource.not_found",
                    args,
                    r.cursor(),
                ));
            }
            Value::Text(name)
        }
        Kind::ResourceOrTag { registry } => {
            let tag = r.peek() == Some('#');
            if tag {
                r.skip();
            }
            let name = r.identifier()?;
            let (known, key) = if tag {
                let known = (context.resources)(&format!("#{registry}"), &name);
                (known, "argument.resource_tag.not_found")
            } else {
                let known = (context.resources)(registry, &name);
                (known, "argument.resource.not_found")
            };
            if !known {
                let args = vec![name.into(), registry.clone().into()];
                return Err(ParseError::with(key, args, r.cursor()));
            }
            Value::Text(if tag { format!("#{name}") } else { name })
        }
        Kind::Dimension | Kind::Location => Value::Text(r.identifier()?),
        Kind::ResourceOrTagKey { .. } => {
            let tag = r.peek() == Some('#');
            if tag {
                r.skip();
            }
            let name = r.identifier()?;
            Value::Text(if tag { format!("#{name}") } else { name })
        }
        &Kind::ScoreHolder { multiple } => Value::Holder(score_holder(r, context, multiple)?),
        Kind::Objective | Kind::Team => Value::Text(r.unquoted().to_string()),
        Kind::Criteria => {
            let start = r.cursor();
            let name = r.word();
            let found = scoreboard::criteria_name(name, context.resources);
            let Some(found) = found else {
                let args = vec![name.to_string().into()];
                return Err(ParseError::with("argument.criteria.invalid", args, start));
            };
            Value::Criteria(found)
        }
        Kind::Operation => {
            if !r.can_read() {
                return Err(r.error("arguments.operation.invalid"));
            }
            let name = r.word();
            if !OPERATIONS.contains(&name) {
                // ошибка без места, как у ванили
                return Err(ParseError::new("arguments.operation.invalid", NOWHERE));
            }
            Value::Operation(name.to_string())
        }
        Kind::Slot => {
            let key = "argument.scoreboardDisplaySlot.invalid";
            Value::Slot(listed(r, &scoreboard::SLOTS, key)?)
        }
        Kind::HexColor => Value::Int(hex_color(r)?),
        Kind::TeamColor => {
            Value::Color(listed(r, &scoreboard::COLORS, "argument.color.invalid")?)
        }
        Kind::Style => {
            let start = r.cursor();
            let tag = super::snbt::any(r)?;
            if !super::component::style(&tag) {
                let shown = Text::literal(&r.text()[start..r.cursor()]);
                let key = "argument.style.invalid";
                return Err(ParseError::with(key, vec![shown], start));
            }
            Value::Nbt(tag)
        }
        Kind::Bool => Value::Bool(boolean(r)?),
        &Kind::Int { min, max } => Value::Int(integer(r, min, max)?),
        Kind::Vec3 => Value::Coords(position(r)?),
        Kind::Offset => Value::Coords(match r.peek() {
            Some('^') => local(r)?,
            _ => Coords::World(three(r, |r, _, _| coordinate(r, false))?),
        }),
        Kind::Particle => Value::Particle(particle(r, context)?),
        Kind::Vec2 => Value::Coords(flat(r, |r| coordinate(r, true))?),
        Kind::ColumnPos => Value::Coords(flat(r, integer_coordinate)?),
        Kind::BlockPos => Value::Coords(block_pos(r)?),
        Kind::Rotation => {
            let (yaw, pitch) = rotation(r)?;
            Value::Rotation(yaw, pitch)
        }
        Kind::Anchor => {
            let start = r.cursor();
            match r.unquoted() {
                "eyes" => Value::Anchor(true),
                "feet" => Value::Anchor(false),
                other => {
                    let args = vec![other.into()];
                    return Err(ParseError::with("argument.anchor.invalid", args, start));
                }
            }
        }
        Kind::BlockState => Value::Block(block_input(r, context.data)?),
        Kind::Nbt => Value::Nbt(super::snbt::compound(r)?),
        Kind::NbtTag => Value::Nbt(super::snbt::any(r)?),
        Kind::NbtPath => Value::Path(nbt_path::parse(r)?),
        Kind::Swizzle => {
            let mut axes = [false; 3];
            while let Some(c) = r.peek().filter(|&c| c != ' ') {
                r.skip();
                let axis = "xyz".find(c).filter(|&axis| !axes[axis]);
                let Some(axis) = axis else {
                    return Err(r.error("arguments.swizzle.invalid"));
                };
                axes[axis] = true;
            }
            Value::Swizzle(axes)
        }
        Kind::Heightmap => {
            let name = r.unquoted();
            let map = match name {
                "world_surface" => Heightmap::WorldSurface,
                "ocean_floor" => Heightmap::OceanFloor,
                "motion_blocking" => Heightmap::MotionBlocking,
                "motion_blocking_no_leaves" => Heightmap::MotionBlockingNoLeaves,
                other => {
                    let args = vec![other.to_string().into()];
                    let at = r.cursor();
                    return Err(ParseError::with("argument.enum.invalid", args, at));
                }
            };
            Value::Heightmap(map)
        }
        Kind::Slots => {
            let rest = r.remaining();
            let name = rest.split(' ').next().unwrap_or(rest);
            for _ in name.chars() {
                r.skip();
            }
            let Some(slots) = slot_range(name) else {
                let args = vec![name.to_string().into()];
                return Err(ParseError::with("slot.unknown", args, r.cursor()));
            };
            Value::Slots(slots)
        }
        Kind::FloatRange => {
            let start = r.cursor();
            let range = selector::ordered(selector::range::<f64>(r, "double")?, start)?;
            Value::Seconds(range.min, range.max)
        }
        Kind::ItemSlot => {
            let name = r.remaining().split(' ').next().unwrap_or_default().to_string();
            for _ in name.chars() {
                r.skip();
            }
            match slot_range(&name).as_deref() {
                Some(&[slot]) => Value::Int(slot as i32),
                Some(_) => {
                    let key = "slot.only_single_allowed";
                    return Err(ParseError::with(key, vec![name.into()], r.cursor()));
                }
                None => {
                    return Err(ParseError::with("slot.unknown", vec![name.into()], r.cursor()));
                }
            }
        }
        Kind::LootModifier => missing_resource(r, "minecraft:item_modifier")?,
        Kind::LootTable => {
            let token = r.remaining().split(' ').next().unwrap_or_default();
            // таблицы, записанные на месте, пока не понимаются
            if token.starts_with('{') || token.is_empty() {
                missing_resource(r, "minecraft:loot_table")?;
            }
            let name = r.identifier()?;
            if !(context.resources)("minecraft:loot_table", &name) {
                let args = vec![name.into(), "minecraft:loot_table".into()];
                let key = "argument.resource_or_id.no_such_element";
                return Err(ParseError::with(key, args, r.cursor()));
            }
            Value::Text(name)
        }
        Kind::LootPredicate => missing_resource(r, "minecraft:predicate")?,
        Kind::Function => {
            let tag = r.peek() == Some('#');
            if tag {
                r.skip();
            }
            let name = r.identifier()?;
            Value::Function(if tag { format!("#{name}") } else { name })
        }
        Kind::Component => {
            let start = r.cursor();
            let tag = super::snbt::any(r)?;
            let parses = |text: &str| super::selector_from(text, context).is_some();
            if !super::component::valid(&tag) || !super::component::selectors_parse(&tag, &parses) {
                // у ванили здесь текст кодека Java, нам хватает самого непонятого значения
                let shown = Text::literal(&r.text()[start..r.cursor()]);
                let key = "argument.component.invalid";
                return Err(ParseError::with(key, vec![shown], start));
            }
            Value::Nbt(tag)
        }
        Kind::BlockPredicate => Value::Filter(block_filter(r, context.data)?),
        Kind::ItemStack => {
            let start = r.cursor();
            let name = item_name(r, context, start)?;
            let components = item_components(r, context)?;
            Value::Item(ItemInput { name, components })
        }
        Kind::ItemPredicate => Value::ItemFilter(item_filter(r, context)?),
        Kind::GameMode => {
            let name = r.unquoted();
            let Some(mode) = MODES.iter().position(|&m| m == name) else {
                let args = vec![name.into()];
                let at = r.cursor();
                return Err(ParseError::with("argument.gamemode.invalid", args, at));
            };
            Value::GameMode(mode as u8)
        }
    })
}

/// Номера мест по имени (`SlotRanges`).
fn slot_range(name: &str) -> Option<Vec<u32>> {
    const NUMBERED: [(&str, u32, u32); 7] = [
        ("container.", 0, 54),
        ("hotbar.", 0, 9),
        ("inventory.", 9, 27),
        ("enderchest.", 200, 27),
        ("mob.inventory.", 300, 8),
        ("horse.", 500, 15),
        ("player.crafting.", 500, 4),
    ];
    for (prefix, first, count) in NUMBERED {
        let Some(rest) = name.strip_prefix(prefix) else {
            continue;
        };
        if rest == "*" {
            return Some((first..first + count).collect());
        }
        return (0..count)
            .find(|i| i.to_string() == rest)
            .map(|i| vec![first + i]);
    }
    let slots: &[u32] = match name {
        "contents" => &[0],
        "weapon" | "weapon.mainhand" => &[98],
        "weapon.offhand" => &[99],
        "weapon.*" => &[98, 99],
        "armor.head" => &[103],
        "armor.chest" => &[102],
        "armor.legs" => &[101],
        "armor.feet" => &[100],
        "armor.body" => &[105],
        "armor.*" => &[103, 102, 101, 100, 105],
        "saddle" => &[106],
        "horse.chest" | "player.cursor" => &[499],
        _ => return None,
    };
    Some(slots.to_vec())
}

/// Действия `OperationArgument`.
pub const OPERATIONS: [&str; 9] = ["=", "+=", "-=", "*=", "/=", "%=", "<", ">", "><"];

/// Одно из перечисленных слов, в ответе его номер.
fn hex_color(r: &mut Reader) -> Parsed<i32> {
    let start = r.cursor();
    let text = r.unquoted().to_string();
    let digits: Option<Vec<i32>> = text
        .chars()
        .map(|c| c.to_digit(16).map(|d| d as i32))
        .collect();
    let color = match digits.as_deref() {
        // каждая цифра удваивается
        Some(&[r, g, b]) => Some((r << 16 | g << 8 | b) * 17),
        Some(all @ [_, _, _, _, _, _]) => Some(all.iter().fold(0, |sum, d| sum << 4 | d)),
        _ => None,
    };
    color.ok_or_else(|| {
        let args = vec![Text::literal(&r.text()[start..r.cursor()])];
        ParseError::with("argument.hexcolor.invalid", args, r.cursor())
    })
}

fn listed(r: &mut Reader, names: &[&str], key: &str) -> Parsed<usize> {
    let name = r.unquoted();
    let found = names.iter().position(|&n| n == name);
    found.ok_or_else(|| {
        let args = vec![name.to_string().into()];
        ParseError::with(key, args, r.cursor())
    })
}

/// Селектор, `*` или имя до пробела.
fn score_holder(r: &mut Reader, context: &Context, multiple: bool) -> Parsed<Holder> {
    if r.peek() == Some('@') {
        let found = named(r, context)?;
        if !multiple && found.many {
            return Err(r.error("argument.entity.toomany"));
        }
        return Ok(Holder::Selected(found.selector));
    }
    Ok(match r.word() {
        "*" => Holder::All,
        name => Holder::Name(name.to_string()),
    })
}

/// `UUID.fromString`: пять шестнадцатеричных частей, лишние старшие цифры отбрасываются.
pub fn java_uuid(text: &str) -> Option<u128> {
    let parts: Vec<&str> = text.split('-').collect();
    if text.len() > 36 || parts.len() != 5 {
        return None;
    }
    let mut out = 0u128;
    for (part, bits) in parts.iter().zip([32, 16, 16, 16, 48]) {
        let value = u64::from_str_radix(part, 16).ok()?;
        out = out << bits | u128::from(value) & ((1u128 << bits) - 1);
    }
    Some(out)
}

/// Что выбирает селектор по своей природе (`EntitySelectorParser`).
struct Selected {
    selector: Selector,
    many: bool,
    /// Может захватить не только игроков.
    entities: bool,
}

/// Селектор после `@`.
fn at_selector(r: &mut Reader, context: &Context) -> Parsed<Selected> {
    if !r.can_read() {
        return Err(r.error("argument.entity.selector.missing"));
    }
    let start = r.cursor();
    let kind = r.peek().expect("есть что читать");
    r.skip();
    let (base, many, entities) = match kind {
        'a' => (Selector::Players, true, false),
        'e' => (Selector::Entities, true, true),
        'n' => (Selector::NearestEntity, false, true),
        'p' => (Selector::Nearest, false, false),
        'r' => (Selector::Random, false, false),
        's' => (Selector::Source, false, true),
        other => {
            let args = vec![format!("@{other}").into()];
            return Err(ParseError::with(
                "argument.entity.selector.unknown",
                args,
                start,
            ));
        }
    };
    if r.peek() != Some('[') {
        return Ok(Selected {
            selector: base,
            many,
            entities,
        });
    }
    let query = selector::options(r, context, base)?;
    Ok(Selected {
        many: query.limit.unwrap_or(query.default_limit()) > 1,
        entities: entities && !query.narrows_to_players(),
        selector: Selector::Query(Box::new(query)),
    })
}

/// `EntitySelectorParser.parse`: селектор, UUID или имя.
fn named(r: &mut Reader, context: &Context) -> Parsed<Selected> {
    if r.peek() == Some('@') {
        if !context.selectors {
            return Err(r.error("argument.entity.selector.not_allowed"));
        }
        r.skip();
        return at_selector(r, context);
    }
    let start = r.cursor();
    let name = r.string()?;
    if let Some(uuid) = java_uuid(&name) {
        return Ok(Selected {
            selector: Selector::Uuid(uuid),
            many: false,
            entities: true,
        });
    }
    if name.is_empty() || name.encode_utf16().count() > 16 {
        return Err(ParseError::new("argument.entity.invalid", start));
    }
    Ok(Selected {
        selector: Selector::Name(name),
        many: false,
        entities: false,
    })
}

fn entity(r: &mut Reader, context: &Context, single: bool, players: bool) -> Parsed<Selector> {
    let found = named(r, context)?;
    // ваниль переставляет указатель в начало строки
    if found.many && single {
        let key = if players {
            "argument.player.toomany"
        } else {
            "argument.entity.toomany"
        };
        return Err(ParseError::new(key, 0));
    }
    if found.entities && players && !found.selector.is_self() {
        return Err(ParseError::new("argument.player.entities", 0));
    }
    Ok(found.selector)
}

/// `GameProfileArgument`: селектор игроков или имя до пробела.
fn game_profile(r: &mut Reader, context: &Context) -> Parsed<Selector> {
    if r.peek() != Some('@') {
        return Ok(Selector::Name(r.word().to_string()));
    }
    let found = named(r, context)?;
    if found.entities {
        return Err(r.error("argument.player.entities"));
    }
    Ok(found.selector)
}

/// `MessageArgument`: весь остаток, селекторы в нем потом заменяются именами.
fn message(r: &mut Reader, context: &Context) -> Parsed<Message> {
    let start = r.cursor();
    let text = &r.text()[start..];
    let length = text.encode_utf16().count();
    if length > 256 {
        let args = vec![length.to_string().into(), "256".into()];
        return Err(ParseError::with("argument.message.too_long", args, start));
    }
    let mut parts = Vec::new();
    while context.selectors && r.can_read() {
        if r.peek() != Some('@') {
            r.skip();
            continue;
        }
        let at = r.cursor();
        r.skip();
        match at_selector(r, context) {
            Ok(found) => parts.push((at - start, r.cursor() - start, found.selector)),
            // незнакомая `@x` остается текстом
            Err(e) if e.is_unknown_selector() => r.rewind(at + 1),
            Err(e) => return Err(e),
        }
    }
    r.rest();
    Ok(Message {
        text: text.to_string(),
        parts,
    })
}

/// `TimeArgument`: число с единицей `d`, `s` или `t`.
fn ticks(r: &mut Reader, least: i32) -> Parsed<i32> {
    let value = r.float()?;
    let unit = match r.unquoted() {
        "d" => 24_000.0f32,
        "s" => 20.0,
        "t" | "" => 1.0,
        _ => return Err(r.error("argument.time.invalid_unit")),
    };
    // `Math.round(float)`
    let ticks = (value * unit + 0.5).floor() as i32;
    if ticks < least {
        let args = vec![least.to_string().into(), ticks.to_string().into()];
        let key = "argument.time.tick_count_too_low";
        return Err(ParseError::with(key, args, r.cursor()));
    }
    Ok(ticks)
}

/// `StringReader.readBoolean`.
fn boolean(r: &mut Reader) -> Parsed<bool> {
    let start = r.cursor();
    match r.string()?.as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        "" => Err(r.error("parsing.bool.expected")),
        other => Err(ParseError::with(
            "parsing.bool.invalid",
            vec![other.to_string().into()],
            start,
        )),
    }
}

/// `IntegerArgumentType` с границами.
fn integer(r: &mut Reader, min: i32, max: i32) -> Parsed<i32> {
    let start = r.cursor();
    let value = r.int()?;
    let out = |key: &str, limit: i32| {
        let args: Vec<Text> = vec![limit.to_string().into(), value.to_string().into()];
        Err(ParseError::with(key, args, start))
    };
    if value < min {
        return out("argument.integer.low", min);
    }
    if value > max {
        return out("argument.integer.big", max);
    }
    Ok(value)
}

/// `DoubleArgumentType` с границами.
fn double(r: &mut Reader, min: f64, max: f64) -> Parsed<f64> {
    let start = r.cursor();
    let value = r.double()?;
    let out = |key: &str, limit: f64| {
        let args: Vec<Text> = vec![limit.to_string().into(), value.to_string().into()];
        Err(ParseError::with(key, args, start))
    };
    if value < min {
        return out("argument.double.low", min);
    }
    if value > max {
        return out("argument.double.big", max);
    }
    Ok(value)
}

/// `FloatArgumentType` с границами.
fn float(r: &mut Reader, min: f32, max: f32) -> Parsed<f32> {
    let start = r.cursor();
    let value = r.float()?;
    let out = |key: &str, limit: f32| {
        let args: Vec<Text> = vec![java_float(limit).into(), java_float(value).into()];
        Err(ParseError::with(key, args, start))
    };
    if value < min {
        return out("argument.float.low", min);
    }
    if value > max {
        return out("argument.float.big", max);
    }
    Ok(value)
}

/// `Float.toString` для чисел обычного размера.
pub fn java_float(value: f32) -> String {
    if value != 0.0 && !(1.0e-3..1.0e7).contains(&value.abs()) {
        let text = format!("{value:e}").replace('e', "E");
        return match text.split_once('E') {
            Some((mantissa, power)) if !mantissa.contains('.') => format!("{mantissa}.0E{power}"),
            _ => text,
        };
    }
    let text = value.to_string();
    if text.contains('.') {
        text
    } else {
        text + ".0"
    }
}

fn is_relative(r: &mut Reader) -> bool {
    let relative = r.peek() == Some('~');
    if relative {
        r.skip();
    }
    relative
}

fn separated(r: &Reader) -> bool {
    r.peek().is_none_or(|c| c == ' ')
}

/// `WorldCoordinate.parseDouble`: целое число без точки по горизонтали это середина блока.
fn coordinate(r: &mut Reader, center: bool) -> Parsed<Coord> {
    if r.peek() == Some('^') {
        return Err(r.error("argument.pos.mixed"));
    }
    if !r.can_read() {
        return Err(r.error("argument.pos.missing.double"));
    }
    let relative = is_relative(r);
    let start = r.cursor();
    let mut value = if separated(r) { 0.0 } else { r.double()? };
    let written = &r.text()[start..r.cursor()];
    if center && !relative && !written.contains('.') {
        value += 0.5;
    }
    Ok(Coord { value, relative })
}

fn integer_coordinate(r: &mut Reader) -> Parsed<Coord> {
    if r.peek() == Some('^') {
        return Err(r.error("argument.pos.mixed"));
    }
    if !r.can_read() {
        return Err(r.error("argument.pos.missing.int"));
    }
    let relative = is_relative(r);
    let value = if separated(r) {
        0.0
    } else if relative {
        r.double()?
    } else {
        f64::from(r.int()?)
    };
    Ok(Coord { value, relative })
}

/// Три довода через пробел.
fn three<T: Copy + Default>(
    r: &mut Reader,
    mut one: impl FnMut(&mut Reader, usize, usize) -> Parsed<T>,
) -> Parsed<[T; 3]> {
    let start = r.cursor();
    let mut out = [T::default(); 3];
    for (i, slot) in out.iter_mut().enumerate() {
        if i > 0 {
            if r.peek() != Some(' ') {
                return Err(ParseError::new("argument.pos3d.incomplete", start));
            }
            r.skip();
        }
        *slot = one(r, i, start)?;
    }
    Ok(out)
}

/// `^влево ^вверх ^вперед`.
fn local(r: &mut Reader) -> Parsed<Coords> {
    let values = three(r, |r, _, start| {
        if !r.can_read() {
            return Err(r.error("argument.pos.missing.double"));
        }
        if r.peek() != Some('^') {
            return Err(ParseError::new("argument.pos.mixed", start));
        }
        r.skip();
        if separated(r) { Ok(0.0) } else { r.double() }
    })?;
    Ok(Coords::Local(values))
}

/// Две координаты по горизонтали; высота берется от того, кто набрал.
fn flat(r: &mut Reader, one: impl Fn(&mut Reader) -> Parsed<Coord>) -> Parsed<Coords> {
    let start = r.cursor();
    if !r.can_read() {
        return Err(ParseError::new("argument.pos2d.incomplete", start));
    }
    let x = one(r)?;
    if r.peek() != Some(' ') {
        return Err(ParseError::new("argument.pos2d.incomplete", start));
    }
    r.skip();
    let z = one(r)?;
    let here = Coord {
        value: 0.0,
        relative: true,
    };
    Ok(Coords::World([x, here, z]))
}

/// `Vec3Argument`: точка с дробными координатами.
fn position(r: &mut Reader) -> Parsed<Coords> {
    if r.peek() == Some('^') {
        return local(r);
    }
    let values = three(r, |r, i, _| coordinate(r, i != 1))?;
    Ok(Coords::World(values))
}

/// Запись реестра из наборов данных по имени или на месте: своих таких у сервера нет, поэтому
/// разбор всегда кончается отказом.
fn missing_resource(r: &mut Reader, registry: &str) -> Parsed<Value> {
    // разбор SNBT пропускает пробелы перед значением
    whitespace(r);
    let start = r.cursor();
    let token = r.remaining().split(' ').next().unwrap_or_default();
    let part = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "_.-".contains(c);
    let id = token.split_once(':').unwrap_or(("", token));
    let is_name = !token.is_empty()
        && id.0.chars().all(part)
        && id.1.chars().all(|c| part(c) || c == '/');
    // все, что не имя, это запись на месте; они пока не понимаются
    if !is_name {
        super::snbt::any(r)?;
        let shown = Text::literal(&r.text()[start..r.cursor()]);
        let key = "argument.resource_or_id.failed_to_parse";
        return Err(ParseError::with(key, vec![shown], start));
    }
    let name = r.identifier()?;
    let args = vec![name.into(), registry.into()];
    let key = "argument.resource_or_id.no_such_element";
    Err(ParseError::with(key, args, r.cursor()))
}

/// `ParticleArgument`: имя и настройки в фигурных скобках.
fn particle(r: &mut Reader, context: &Context) -> Parsed<Particle> {
    let name = r.identifier()?;
    if !(context.resources)("minecraft:particle_type", &name) {
        let args = vec![name.into()];
        return Err(ParseError::with("particle.notFound", args, r.cursor()));
    }
    let options = match r.peek() {
        Some('{') => Some(super::snbt::compound(r)?),
        _ => None,
    };
    let particle = Particle { name, options };
    // номера предметов нужны только при отправке, здесь важно, что такие есть
    let item = |name: &str| (context.resources)("minecraft:item", name).then_some(0);
    let ids = particle::Ids {
        blocks: context.data,
        item: &item,
    };
    if particle::encode(&particle, &ids).is_none() {
        let args = vec![particle.name.clone().into()];
        return Err(ParseError::with("particle.invalidOptions", args, r.cursor()));
    }
    Ok(particle)
}

/// `BlockPosArgument`: клетка.
fn block_pos(r: &mut Reader) -> Parsed<Coords> {
    if r.peek() == Some('^') {
        return local(r);
    }
    let values = three(r, |r, _, _| integer_coordinate(r))?;
    Ok(Coords::World(values))
}

fn rotation(r: &mut Reader) -> Parsed<(Coord, Coord)> {
    let start = r.cursor();
    if !r.can_read() {
        return Err(ParseError::new("argument.rotation.incomplete", start));
    }
    let yaw = coordinate(r, false)?;
    if r.peek() != Some(' ') {
        return Err(ParseError::new("argument.rotation.incomplete", start));
    }
    r.skip();
    let pitch = coordinate(r, false)?;
    Ok((yaw, pitch))
}

fn whitespace(r: &mut Reader) {
    while r.peek().is_some_and(char::is_whitespace) {
        r.skip();
    }
}

fn block_index(r: &mut Reader, data: &BlockData) -> Parsed<u32> {
    let start = r.cursor();
    let name = r.identifier()?;
    data.reg.block_index(&name).ok_or_else(|| {
        ParseError::with(
            "argument.block.id.invalid",
            vec![name.clone().into()],
            start,
        )
    })
}

/// `BlockStateParser.readProperties`: свойства известного блока.
fn properties(r: &mut Reader, data: &BlockData, block: u32) -> Parsed<Vec<(String, String)>> {
    let mut out: Vec<(String, String)> = Vec::new();
    if r.peek() != Some('[') {
        return Ok(out);
    }
    r.skip();
    whitespace(r);
    let info = data.reg.block(block);
    let owner: Text = info.name.clone().into();
    while r.can_read() && r.peek() != Some(']') {
        whitespace(r);
        let start = r.cursor();
        let name = r.string()?;
        let Some(property) = info.properties.iter().find(|p| p.name == name) else {
            let args = vec![owner, name.into()];
            return Err(ParseError::with(
                "argument.block.property.unknown",
                args,
                start,
            ));
        };
        if out.iter().any(|(n, _)| *n == name) {
            let args = vec![name.into(), owner];
            let key = "argument.block.property.duplicate";
            return Err(ParseError::with(key, args, start));
        }
        whitespace(r);
        if r.peek() != Some('=') {
            let args = vec![name.into(), owner];
            let key = "argument.block.property.novalue";
            return Err(ParseError::with(key, args, r.cursor()));
        }
        r.skip();
        whitespace(r);
        let at = r.cursor();
        let value = r.string()?;
        if !property.values.contains(&value) {
            let args = vec![owner, value.into(), name.into()];
            return Err(ParseError::with(
                "argument.block.property.invalid",
                args,
                at,
            ));
        }
        out.push((name, value));
        whitespace(r);
        if r.can_read() {
            match r.peek() {
                Some(',') => r.skip(),
                Some(']') => break,
                _ => return Err(r.error("argument.block.property.unclosed")),
            }
        }
    }
    if !r.can_read() {
        return Err(r.error("argument.block.property.unclosed"));
    }
    r.skip();
    Ok(out)
}

/// `BlockStateParser.readVagueProperties`: свойства у тега, значения не сверяются.
fn vague_properties(r: &mut Reader, tag: &str) -> Parsed<Vec<(String, String)>> {
    let mut out: Vec<(String, String)> = Vec::new();
    if r.peek() != Some('[') {
        return Ok(out);
    }
    r.skip();
    whitespace(r);
    let mut value_at = None;
    while r.can_read() && r.peek() != Some(']') {
        whitespace(r);
        let start = r.cursor();
        let name = r.string()?;
        let args = || vec![name.clone().into(), tag.into()];
        if out.iter().any(|(n, _)| *n == name) {
            let key = "argument.block.property.duplicate";
            return Err(ParseError::with(key, args(), start));
        }
        whitespace(r);
        if r.peek() != Some('=') {
            let key = "argument.block.property.novalue";
            return Err(ParseError::with(key, args(), start));
        }
        r.skip();
        whitespace(r);
        value_at = Some(r.cursor());
        let value = r.string()?;
        out.push((name, value));
        whitespace(r);
        if r.can_read() {
            value_at = None;
            match r.peek() {
                Some(',') => r.skip(),
                Some(']') => break,
                _ => return Err(r.error("argument.block.property.unclosed")),
            }
        }
    }
    if !r.can_read() {
        let at = value_at.unwrap_or_else(|| r.cursor());
        return Err(ParseError::new("argument.block.property.unclosed", at));
    }
    r.skip();
    Ok(out)
}

fn no_nbt(r: &Reader) -> Parsed<()> {
    if r.peek() == Some('{') {
        return Err(ParseError {
            message: "Данные блоков в командах пока не поддерживаются".into(),
            cursor: r.cursor(),
        });
    }
    Ok(())
}

fn block_input(r: &mut Reader, data: &BlockData) -> Parsed<BlockInput> {
    if r.peek() == Some('#') {
        return Err(r.error("argument.block.tag.disallowed"));
    }
    let block = block_index(r, data)?;
    let defined = properties(r, data, block)?;
    let nbt = match r.peek() {
        Some('{') => Some(super::snbt::compound(r)?),
        _ => None,
    };
    let mut state = data.reg.block(block).default_state;
    for (name, value) in &defined {
        state = data.reg.with_property(state, name, value).unwrap_or(state);
    }
    Ok(BlockInput {
        state,
        defined,
        data: nbt,
    })
}

fn item_name(r: &mut Reader, context: &Context, start: usize) -> Parsed<String> {
    let name = r.identifier()?;
    if !(context.resources)("item", &name) {
        let args = vec![name.into()];
        return Err(ParseError::with("argument.item.id.invalid", args, start));
    }
    Ok(name)
}

fn no_components(r: &Reader) -> Parsed<()> {
    if matches!(r.peek(), Some('[' | '{')) {
        return Err(ParseError {
            message: "Компоненты предметов в командах пока не поддерживаются".into(),
            cursor: r.cursor(),
        });
    }
    Ok(())
}

/// `[компонент=значение,!компонент]` после имени предмета (`ItemParser`).
fn item_components(r: &mut Reader, context: &Context) -> Parsed<Vec<(String, Option<Tag>)>> {
    if r.peek() != Some('[') {
        no_components(r)?;
        return Ok(Vec::new());
    }
    r.skip();
    let mut components: Vec<(String, Option<Tag>)> = Vec::new();
    loop {
        whitespace(r);
        if r.peek() == Some(']') {
            r.skip();
            return Ok(components);
        }
        let remove = r.peek() == Some('!');
        if remove {
            r.skip();
        }
        let start = r.cursor();
        let name = r.identifier()?;
        let name = if name.contains(':') {
            name
        } else {
            format!("minecraft:{name}")
        };
        let fail = |key: &str| {
            let args = vec![name.clone().into()];
            ParseError::with(key, args, start)
        };
        if !(context.resources)("data_component_type", &name) {
            return Err(fail("arguments.item.component.unknown"));
        }
        if components.iter().any(|c| c.0 == name) {
            return Err(fail("arguments.item.component.repeated"));
        }
        let value = if remove {
            None
        } else {
            whitespace(r);
            if r.peek() != Some('=') {
                return Err(fail("arguments.item.component.malformed"));
            }
            r.skip();
            whitespace(r);
            let tag = super::snbt::any(r)?;
            let known = |registry: &str, name: &str| (context.resources)(registry, name);
            let id = |registry: &str, name: &str| known(registry, name).then_some(0);
            match item_input::encode(&name, &tag, &id) {
                Ok(_) => Some(tag),
                Err(Problem::Malformed) => {
                    return Err(fail("arguments.item.component.malformed"));
                }
                Err(Problem::Unsupported) => {
                    return Err(ParseError {
                        message: format!("Компонент {name} в командах пока не поддерживается")
                            .into(),
                        cursor: start,
                    });
                }
            }
        };
        components.push((name, value));
        whitespace(r);
        match r.peek() {
            Some(',') => r.skip(),
            Some(']') => {}
            _ => return Err(ParseError::with("argument.component.invalid", Vec::new(), r.cursor())),
        }
    }
}

/// Имя в условии предмета: пустое здесь не имя, а неизвестную запись ваниль замечает после
/// чтения.
fn filter_name(r: &mut Reader, context: &Context, registry: &str, unknown: &str) -> Parsed<String> {
    let start = r.cursor();
    let name = r.identifier()?;
    if r.cursor() == start {
        return Err(r.error("argument.id.invalid"));
    }
    if !(context.resources)(registry, &name) {
        let args = vec![name.into()];
        return Err(ParseError::with(unknown, args, r.cursor()));
    }
    Ok(name)
}

/// Условие `/clear`: `*`, предмет или тег. Пробелы перед ним разбор ванили пропускает.
fn item_filter(r: &mut Reader, context: &Context) -> Parsed<ItemFilter> {
    whitespace(r);
    let filter = match r.peek() {
        Some('*') => {
            r.skip();
            ItemFilter::Any
        }
        Some('#') => {
            r.skip();
            let unknown = "arguments.item.tag.unknown";
            ItemFilter::Tag(filter_name(r, context, "#item", unknown)?)
        }
        _ => {
            let unknown = "argument.item.id.invalid";
            ItemFilter::Item(filter_name(r, context, "item", unknown)?)
        }
    };
    no_components(r)?;
    Ok(filter)
}

fn block_filter(r: &mut Reader, data: &BlockData) -> Parsed<BlockFilter> {
    let filter = if r.peek() == Some('#') {
        let start = r.cursor();
        r.skip();
        let name = r.identifier()?;
        if data.tag(&name).is_err() {
            let args = vec![name.into()];
            return Err(ParseError::with("arguments.block.tag.unknown", args, start));
        }
        BlockFilter {
            properties: vague_properties(r, &name)?,
            block: None,
            tag: Some(name),
        }
    } else {
        let block = block_index(r, data)?;
        BlockFilter {
            properties: properties(r, data, block)?,
            block: Some(block),
            tag: None,
        }
    };
    no_nbt(r)?;
    Ok(filter)
}
