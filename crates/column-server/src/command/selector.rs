//! Настройки селекторов в квадратных скобках (`EntitySelectorOptions`).

use super::args::Context;
use super::reader::Reader;
use super::{ParseError, Selector};
use crate::game::survival::MODES;
use column_worldgen::nbt::Tag;

type Parsed<T> = Result<T, ParseError>;

/// Границы вида `2..5`, `..5`, `3..` или одно число.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Range<T> {
    pub min: Option<T>,
    pub max: Option<T>,
}

impl<T: PartialOrd + Copy> Range<T> {
    pub fn holds(&self, value: T) -> bool {
        self.min.is_none_or(|min| value >= min) && self.max.is_none_or(|max| value <= max)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    Arbitrary,
    Nearest,
    Furthest,
    Random,
}

/// Что назвали в `type`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeFilter {
    Player,
    Other(String),
    Tag(String),
}

/// Список значений настройки с отрицаниями: `(значение, отрицается ли)`.
pub type Choices<T> = Vec<(T, bool)>;

/// Селектор с настройками.
#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    /// Что выбирается без настроек.
    pub base: Selector,
    pub names: Choices<String>,
    pub distance: Option<Range<f64>>,
    pub level: Option<Range<i32>>,
    /// `x`, `y`, `z`: откуда считать, если не от вызвавшего.
    pub origin: [Option<f64>; 3],
    /// `dx`, `dy`, `dz`: стороны ящика от этой точки.
    pub size: [Option<f64>; 3],
    pub pitch: Option<Range<f32>>,
    pub yaw: Option<Range<f32>>,
    pub limit: Option<usize>,
    pub sort: Option<Sort>,
    pub modes: Choices<u8>,
    pub types: Choices<TypeFilter>,
    pub tags: Choices<String>,
    pub teams: Choices<String>,
    /// `scores={цель=границы}`; `None`, пока настройку не назвали.
    pub scores: Option<Vec<(String, Range<i32>)>>,
    /// `nbt={...}`: все из образца есть в записи сущности.
    pub nbt: Choices<Tag>,
}

// числа приходят из разбора строки, NaN среди них не бывает
impl Eq for Query {}

impl Query {
    fn new(base: Selector) -> Self {
        Self {
            base,
            names: Vec::new(),
            distance: None,
            level: None,
            origin: [None; 3],
            size: [None; 3],
            pitch: None,
            yaw: None,
            limit: None,
            sort: None,
            modes: Vec::new(),
            types: Vec::new(),
            tags: Vec::new(),
            teams: Vec::new(),
            scores: None,
            nbt: Vec::new(),
        }
    }

    /// Сколько выбирается без `limit`.
    pub fn default_limit(&self) -> usize {
        match self.base {
            Selector::Players | Selector::Entities => usize::MAX,
            _ => 1,
        }
    }

    pub fn default_sort(&self) -> Sort {
        match self.base {
            Selector::Nearest => Sort::Nearest,
            Selector::Random => Sort::Random,
            _ => Sort::Arbitrary,
        }
    }

    /// Ищет только в измерении вызвавшего.
    pub fn world_limited(&self) -> bool {
        self.distance.is_some()
            || self.origin.iter().any(Option::is_some)
            || self.size.iter().any(Option::is_some)
    }

    /// Могут ли под настройки попасть не только игроки.
    pub fn narrows_to_players(&self) -> bool {
        self.level.is_some()
            || !self.modes.is_empty()
            || self
                .types
                .iter()
                .any(|(kind, not)| *kind == TypeFilter::Player && !not)
    }

    /// Можно ли задать настройку еще раз (и вообще задать).
    fn applicable(&self, key: &str) -> bool {
        // положительное значение бывает одно и только без отрицаний, отрицаний сколько угодно
        fn open<T>(list: &Choices<T>) -> bool {
            list.iter().all(|e| e.1)
        }
        let source = self.base == Selector::Source;
        match key {
            "name" => open(&self.names),
            "distance" => self.distance.is_none(),
            "level" => self.level.is_none(),
            "x" => self.origin[0].is_none(),
            "y" => self.origin[1].is_none(),
            "z" => self.origin[2].is_none(),
            "dx" => self.size[0].is_none(),
            "dy" => self.size[1].is_none(),
            "dz" => self.size[2].is_none(),
            "x_rotation" => self.pitch.is_none(),
            "y_rotation" => self.yaw.is_none(),
            "limit" => !source && self.limit.is_none(),
            "sort" => !source && self.sort.is_none(),
            "gamemode" => open(&self.modes),
            "team" => open(&self.teams),
            "scores" => self.scores.is_none(),
            // `@a`, `@p` и `@r` уже выбрали вид сущности
            "type" => {
                !matches!(self.base, Selector::Players | Selector::Random) && open(&self.types)
            }
            _ => true,
        }
    }
}

const KEYS: [&str; 19] = [
    "name",
    "distance",
    "level",
    "x",
    "y",
    "z",
    "dx",
    "dy",
    "dz",
    "x_rotation",
    "y_rotation",
    "limit",
    "sort",
    "gamemode",
    "team",
    "scores",
    "type",
    "tag",
    "nbt",
];

/// `!` перед значением.
fn inverted(r: &mut Reader) -> bool {
    r.skip_spaces();
    let not = r.peek() == Some('!');
    if not {
        r.skip();
        r.skip_spaces();
    }
    not
}

/// `MinMaxBounds.Bounds.fromReader`: число, две точки, число; хоть одно из них есть.
pub(super) fn range<T: std::str::FromStr + PartialOrd + Copy>(r: &mut Reader, kind: &str) -> Parsed<Range<T>> {
    let start = r.cursor();
    if !r.can_read() {
        return Err(r.error("argument.range.empty"));
    }
    let number = |r: &mut Reader| -> Parsed<Option<T>> {
        let from = r.cursor();
        while let Some(c) = r.peek() {
            let dot = c == '.' && !r.remaining().starts_with("..");
            if !(c.is_ascii_digit() || c == '-' || dot) {
                break;
            }
            r.skip();
        }
        let text = &r.text()[from..r.cursor()];
        if text.is_empty() {
            return Ok(None);
        }
        let parsed = text.parse().map_err(|_| {
            let key = format!("parsing.{kind}.invalid");
            ParseError::with(&key, vec![text.to_string().into()], start)
        })?;
        Ok(Some(parsed))
    };
    let min = number(r)?;
    let max = if r.remaining().starts_with("..") {
        r.skip();
        r.skip();
        number(r)?
    } else {
        min
    };
    if min.is_none() && max.is_none() {
        return Err(ParseError::new("argument.range.empty", start));
    }
    Ok(Range { min, max })
}

pub(super) fn ordered<T: PartialOrd + Copy>(range: Range<T>, at: usize) -> Parsed<Range<T>> {
    if let (Some(min), Some(max)) = (range.min, range.max)
        && min > max
    {
        return Err(ParseError::new("argument.range.swapped", at));
    }
    Ok(range)
}

/// Значение настройки `key`.
fn value(r: &mut Reader, context: &Context, key: &str, query: &mut Query) -> Parsed<()> {
    let start = r.cursor();
    let fail = |name: &str, args: Vec<String>| {
        let args = args.into_iter().map(Into::into).collect();
        ParseError::with(name, args, start)
    };
    let choice = |r: &mut Reader, list: &Choices<String>| -> Parsed<(bool, usize)> {
        let not = inverted(r);
        // после отрицаний положительное значение уже не годится
        if !not && !list.is_empty() {
            let args = vec![key.to_string().into()];
            let at = start;
            return Err(ParseError::with(
                "argument.entity.options.inapplicable",
                args,
                at,
            ));
        }
        Ok((not, r.cursor()))
    };
    match key {
        "name" => {
            let (not, _) = choice(r, &query.names)?;
            query.names.push((r.string()?, not));
        }
        "team" => {
            let (not, _) = choice(r, &query.teams)?;
            query.teams.push((r.unquoted().to_string(), not));
        }
        "scores" => query.scores = Some(scores(r)?),
        "tag" => {
            let not = inverted(r);
            query.tags.push((r.unquoted().to_string(), not));
        }
        "nbt" => {
            let not = inverted(r);
            query.nbt.push((super::snbt::compound(r)?, not));
        }
        "distance" => {
            let found = ordered(range::<f64>(r, "double")?, start)?;
            if found.min.is_some_and(|v| v < 0.0) || found.max.is_some_and(|v| v < 0.0) {
                return Err(fail(
                    "argument.entity.options.distance.negative",
                    Vec::new(),
                ));
            }
            query.distance = Some(found);
        }
        "level" => {
            let found = ordered(range::<i32>(r, "int")?, start)?;
            if found.min.is_some_and(|v| v < 0) || found.max.is_some_and(|v| v < 0) {
                return Err(fail("argument.entity.options.level.negative", Vec::new()));
            }
            query.level = Some(found);
        }
        "x" | "y" | "z" => {
            let axis = usize::from(key == "y") + 2 * usize::from(key == "z");
            query.origin[axis] = Some(r.double()?);
        }
        "dx" | "dy" | "dz" => {
            let axis = usize::from(key == "dy") + 2 * usize::from(key == "dz");
            query.size[axis] = Some(r.double()?);
        }
        // у углов начало больше конца значит дугу через 180
        "x_rotation" => query.pitch = Some(range::<f32>(r, "float")?),
        "y_rotation" => query.yaw = Some(range::<f32>(r, "float")?),
        "limit" => {
            let count = r.int()?;
            if count < 1 {
                return Err(fail("argument.entity.options.limit.toosmall", Vec::new()));
            }
            query.limit = Some(count as usize);
        }
        "sort" => {
            let name = r.unquoted();
            query.sort = Some(match name {
                "nearest" => Sort::Nearest,
                "furthest" => Sort::Furthest,
                "random" => Sort::Random,
                "arbitrary" => Sort::Arbitrary,
                _ => {
                    let args = vec![name.to_string()];
                    return Err(fail("argument.entity.options.sort.irreversible", args));
                }
            });
        }
        "gamemode" => {
            let not = inverted(r);
            if !not && !query.modes.is_empty() {
                let args = vec![key.to_string()];
                return Err(fail("argument.entity.options.inapplicable", args));
            }
            let name = r.unquoted();
            let Some(mode) = MODES.iter().position(|&m| m == name) else {
                let args = vec![name.to_string()];
                return Err(fail("argument.entity.options.mode.invalid", args));
            };
            query.modes.push((mode as u8, not));
        }
        "type" => {
            let not = inverted(r);
            if !not && !query.types.is_empty() {
                let args = vec![key.to_string()];
                return Err(fail("argument.entity.options.inapplicable", args));
            }
            let tag = r.peek() == Some('#');
            if tag {
                r.skip();
            }
            let name = r.identifier()?;
            let kind = if tag {
                TypeFilter::Tag(name)
            } else if !(context.resources)("entity_type", &name) {
                return Err(fail("argument.entity.options.type.invalid", vec![name]));
            } else if name == "minecraft:player" {
                TypeFilter::Player
            } else {
                TypeFilter::Other(name)
            };
            query.types.push((kind, not));
        }
        _ => unreachable!("имя настройки проверено"),
    }
    Ok(())
}

/// `{цель=границы,...}`.
fn scores(r: &mut Reader) -> Parsed<Vec<(String, Range<i32>)>> {
    let expect = |r: &mut Reader, symbol: char| -> Parsed<()> {
        if r.peek() != Some(symbol) {
            let args = vec![symbol.to_string().into()];
            return Err(ParseError::with("parsing.expected", args, r.cursor()));
        }
        r.skip();
        Ok(())
    };
    let mut wanted: Vec<(String, Range<i32>)> = Vec::new();
    expect(r, '{')?;
    r.skip_spaces();
    while r.can_read() && r.peek() != Some('}') {
        r.skip_spaces();
        let name = r.unquoted().to_string();
        r.skip_spaces();
        expect(r, '=')?;
        r.skip_spaces();
        let start = r.cursor();
        let value = ordered(range::<i32>(r, "int")?, start)?;
        // повтор цели заменяет прежние границы
        wanted.retain(|(known, _)| *known != name);
        wanted.push((name, value));
        r.skip_spaces();
        if r.peek() == Some(',') {
            r.skip();
        }
    }
    expect(r, '}')?;
    Ok(wanted)
}

/// Разбирает `[...]` после `@a` и прочих; указатель стоит на `[`.
pub fn options(r: &mut Reader, context: &Context, base: Selector) -> Parsed<Query> {
    let mut query = Query::new(base);
    r.skip();
    r.skip_spaces();
    while r.can_read() && r.peek() != Some(']') {
        r.skip_spaces();
        let start = r.cursor();
        let key = r.string()?;
        let named = |name: &str| ParseError::with(name, vec![key.clone().into()], start);
        if !KEYS.contains(&key.as_str()) {
            return Err(named("argument.entity.options.unknown"));
        }
        if !query.applicable(&key) {
            return Err(named("argument.entity.options.inapplicable"));
        }
        r.skip_spaces();
        if r.peek() != Some('=') {
            r.rewind(start);
            return Err(named("argument.entity.options.valueless"));
        }
        r.skip();
        r.skip_spaces();
        value(r, context, &key, &mut query)?;
        r.skip_spaces();
        match r.peek() {
            Some(',') => r.skip(),
            Some(']') | None => break,
            Some(_) => return Err(r.error("argument.entity.options.unterminated")),
        }
    }
    if r.peek() != Some(']') {
        return Err(r.error("argument.entity.options.unterminated"));
    }
    r.skip();
    Ok(query)
}
