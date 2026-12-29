//! Команды сервера: разбор строки как у ванили (`Commands`) и дерево для подсказок клиента.
//! Разбор ничего не делает с миром, исполнение в `game/commands.rs`.

pub mod args;
pub mod board;
pub mod component;
pub mod data;
pub mod entity;
pub mod execute;
pub mod function;
pub mod item_input;
mod line;
pub mod nbt_path;
pub mod particle;
pub mod pretty;
mod reader;
pub mod selector;
pub mod server;
mod snbt;
pub mod tree;
pub mod world;

#[cfg(test)]
mod tests;

use column_protocol::text::{Content, Text};
use column_worldgen::blocks::StateId;
use column_worldgen::features::level::Heightmap;
use column_worldgen::jmath::{mth_cos, mth_sin};
use column_worldgen::nbt::Tag;

use crate::game::health::DIFFICULTIES;
use crate::rules::{RULES, Rule};
use args::Context;
use tree::{Step, Tree};

/// Часы мира, которыми управляет `/time`.
pub const CLOCKS: [&str; 2] = ["minecraft:overworld", "minecraft:the_end"];

/// Дорожки звука (`SoundSource`) по номерам.
pub const SOUND_SOURCES: [&str; 11] = [
    "master", "music", "record", "weather", "block", "hostile", "neutral", "player", "ambient",
    "voice", "ui",
];

/// Действие `/tag`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagAction {
    Add(String),
    Remove(String),
    List,
}

/// Действие `/title`; компоненты как пришли в доводе.
#[derive(Debug, Clone, PartialEq)]
pub enum TitleAction {
    Clear,
    Reset,
    /// Появление, показ и угасание в тиках.
    Times(i32, i32, i32),
    Title(Tag),
    Subtitle(Tag),
    Actionbar(Tag),
}

/// Значение довода.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Text(String),
    Message(Message),
    Selector(Selector),
    Int(i32),
    Float(f32),
    Double(f64),
    /// Промежуток целых с любым открытым концом.
    Range(Option<i32>, Option<i32>),
    Coords(Coords),
    /// `yaw pitch`.
    Rotation(Coord, Coord),
    /// `true` у глаз, `false` у ног.
    Anchor(bool),
    GameMode(u8),
    Bool(bool),
    Block(BlockInput),
    Particle(particle::Particle),
    Filter(BlockFilter),
    Item(item_input::ItemInput),
    ItemFilter(ItemFilter),
    Nbt(Tag),
    Holder(board::Holder),
    Criteria(String),
    Operation(String),
    /// Номер места показа.
    Slot(usize),
    /// Номер цвета команды.
    Color(usize),
    Path(nbt_path::Path),
    /// Оси `x`, `y`, `z`.
    Swizzle([bool; 3]),
    Heightmap(Heightmap),
    /// Номера мест в инвентаре.
    Slots(Vec<u32>),
    /// Промежуток дробных.
    Seconds(Option<f64>, Option<f64>),
    /// Имя функции или тега функций с `#`.
    Function(String),
}

/// Куда `/loot` отдает добычу.
#[derive(Debug, Clone, PartialEq)]
pub enum LootTarget {
    Entities {
        targets: Selector,
        slot: u32,
        count: Option<i32>,
    },
    Block {
        pos: Coords,
        slot: u32,
        count: Option<i32>,
    },
    Insert(Coords),
    Give(Selector),
    Spawn(Coords),
}

/// Откуда `/loot` берет добычу.
#[derive(Debug, Clone, PartialEq)]
pub enum LootSource {
    Table(String),
    Fish {
        table: String,
        pos: Coords,
        tool: LootTool,
    },
    Kill(Selector),
    Mine {
        pos: Coords,
        tool: LootTool,
    },
}

/// Чем ломают блок или ловят рыбу.
#[derive(Debug, Clone, PartialEq)]
pub enum LootTool {
    Bare,
    Item(String),
    Mainhand,
    Offhand,
}

/// Куда `/item` кладет.
#[derive(Debug, Clone, PartialEq)]
pub enum ItemPlace {
    Block(Coords),
    Entities(Selector),
}

/// Что `/item` кладет.
#[derive(Debug, Clone, PartialEq)]
pub enum ItemSource {
    Item(item_input::ItemInput, i32),
    Block(Coords, u32),
    Entity(Selector, u32),
}

/// Что сделать с атрибутом.
#[derive(Debug, Clone, PartialEq)]
pub enum AttributeAction {
    Get {
        scale: f64,
    },
    BaseGet {
        scale: f64,
    },
    BaseSet(f64),
    BaseReset,
    Add {
        id: String,
        amount: f64,
        /// 0 прибавка, 1 доля основы, 2 доля итога.
        operation: u8,
    },
    Remove(String),
    ModifierGet {
        id: String,
        scale: f64,
    },
}

/// Действие `/whitelist`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Whitelist {
    On,
    Off,
    List,
    Reload,
    Add(Selector),
    Remove(Selector),
}

/// Что убирает `/clear`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemFilter {
    Any,
    Item(String),
    Tag(String),
}

/// Сообщение и места в нем, где стоят селекторы: они заменяются именами при отправке.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub text: String,
    /// Начало, конец и селектор.
    pub parts: Vec<(usize, usize, Selector)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XpAction {
    Add { amount: i32, levels: bool },
    Set { amount: i32, levels: bool },
    Query { levels: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub enum WaypointAction {
    List,
    /// Без цвета значок берет цвет команды игрока.
    Color(Selector, Option<WaypointColor>),
    /// Без стиля возвращается обычный.
    Style(Selector, Option<String>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WaypointColor {
    /// Номер цвета команды.
    Team(usize),
    Hex(i32),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    DefaultGameMode(u8),
    /// `/advancement`: выдать или забрать.
    Advancement {
        targets: Selector,
        grant: bool,
        mode: AdvancementMode,
        /// Нет только у `everything`.
        name: Option<String>,
        criterion: Option<String>,
    },
    /// `/recipe`; без имени это все рецепты.
    Recipe {
        targets: Selector,
        give: bool,
        recipe: Option<String>,
    },
    /// Включить или выключить сохранение по расписанию.
    AutoSave(bool),
    SpawnPoint {
        targets: Option<Selector>,
        pos: Option<Coords>,
        rotation: Option<(Coord, Coord)>,
    },
    Tags(Selector, TagAction),
    TellRaw(Selector, Tag),
    Title(Selector, TitleAction),
    PlaySound {
        sound: String,
        source: u8,
        targets: Option<Selector>,
        pos: Option<Coords>,
        volume: f32,
        pitch: f32,
        min_volume: f32,
    },
    Attribute {
        target: Selector,
        attribute: String,
        action: AttributeAction,
    },
    Loot {
        target: LootTarget,
        source: LootSource,
    },
    Item {
        target: ItemPlace,
        slot: u32,
        from: ItemSource,
    },
    Particle {
        particle: particle::Particle,
        pos: Option<Coords>,
        delta: Option<Coords>,
        speed: f32,
        count: i32,
        force: bool,
        viewers: Option<Selector>,
    },
    /// Кому, какую дорожку и какой звук.
    StopSound(Selector, Option<u8>, Option<String>),
    Help(Option<String>),
    List {
        uuids: bool,
    },
    Seed,
    Me(Message),
    Say(Message),
    Msg(Selector, Message),
    Teleport(Teleport),
    /// Часы из `of <часы>` или часы измерения того, кто вызвал.
    Time {
        clock: Option<usize>,
        action: TimeAction,
    },
    Weather(Sky, Option<i32>),
    Waypoint(WaypointAction),
    /// Вид, место (иначе у вызвавшего) и начальные поля.
    Summon(String, Option<Coords>, Option<Tag>),
    /// Номер режима и кому его сменить; без них себе.
    GameMode(u8, Option<Selector>),
    /// Без целей погибает вызвавший.
    Kill(Option<Selector>),
    Kick(Selector, Option<Message>),
    Stop,
    SaveAll,
    Experience(Selector, XpAction),
    /// Кому, что, на сколько секунд (`-1` навсегда), усиление и видны ли частицы.
    Effect(Selector, String, Option<i32>, i32, bool),
    /// Без целей очищается вызвавший, без эффекта снимаются все.
    EffectClear(Option<Selector>, Option<String>),
    Give(Selector, item_input::ItemInput, i32),
    /// Без целей очищается вызвавший, без предела убирается все.
    Clear(Option<Selector>, ItemFilter, Option<i32>),
    /// Без значения правило только называется.
    GameRule(Rule, Option<i32>),
    /// Без номера сложность только называется.
    Difficulty(Option<u8>),
    Op(Selector),
    Deop(Selector),
    Ban(Selector, Option<Message>),
    /// Адрес или имя игрока в сети.
    BanIp(String, Option<Message>),
    Pardon(Selector),
    PardonIp(String),
    BanList {
        players: bool,
        addresses: bool,
    },
    Whitelist(Whitelist),
    SetBlock {
        pos: Coords,
        block: BlockInput,
        mode: SetMode,
        strict: bool,
    },
    Fill {
        from: Coords,
        to: Coords,
        block: BlockInput,
        mode: FillMode,
        filter: Option<BlockFilter>,
        strict: bool,
    },
    /// Точка и `yaw pitch`.
    SetWorldSpawn(Option<Coords>, Option<(Coord, Coord)>),
    Entity(entity::EntityCommand),
    Server(server::ServerCommand),
    World(world::WorldCommand),
    Board(board::BoardCommand),
    Execute(execute::Chain),
    Data(data::DataCommand),
    Function(function::FunctionCommand),
    Return(function::Return),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Teleport {
    ToEntity {
        targets: Option<Selector>,
        destination: Selector,
    },
    ToPos {
        targets: Option<Selector>,
        location: Coords,
        /// `yaw pitch`.
        rotation: Option<(Coord, Coord)>,
        facing: Option<Facing>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Facing {
    Pos(Coords),
    /// Ноги или глаза сущности.
    Entity {
        target: Selector,
        eyes: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum TimeAction {
    Set(i32),
    Marker(String),
    Add(i32),
    QueryGametime,
    QueryTime,
    /// Время или число повторов по расписанию.
    QueryTimeline {
        timeline: String,
        repetition: bool,
    },
    Pause,
    Resume,
    Rate(f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sky {
    Clear,
    Rain,
    Thunder,
}

/// Кого называют: имя, UUID или селектор.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selector {
    Name(String),
    Uuid(u128),
    /// `@s`
    Source,
    /// `@p`
    Nearest,
    /// `@n`: мертвых не берет.
    NearestEntity,
    /// `@a`
    Players,
    /// `@r`
    Random,
    /// `@e`: пока из сущностей есть только игроки.
    Entities,
    /// Селектор с настройками в `[...]`.
    Query(Box<selector::Query>),
}

impl Selector {
    /// `@s`, с настройками или без.
    pub fn is_self(&self) -> bool {
        match self {
            Self::Query(query) => query.base == Self::Source,
            other => *other == Self::Source,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Coord {
    pub value: f64,
    pub relative: bool,
}

impl Coord {
    pub fn resolve(self, base: f64) -> f64 {
        if self.relative {
            base + self.value
        } else {
            self.value
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Coords {
    World([Coord; 3]),
    /// `^влево ^вверх ^вперед` относительно взгляда.
    Local([f64; 3]),
}

impl Coords {
    /// Точка для того, кто стоит в `origin` и смотрит по `(yaw, pitch)`.
    pub fn resolve(&self, origin: [f64; 3], (yaw, pitch): (f32, f32)) -> [f64; 3] {
        match self {
            Self::World(c) => std::array::from_fn(|i| c[i].resolve(origin[i])),
            // `Vec3.applyLocalCoordinatesToRotation`: углы и произведения в одинарной точности,
            // синус из таблицы, как у ванили
            Self::Local([left, up, forward]) => {
                let radians = std::f32::consts::PI / 180.0;
                let turn = |angle: f32| {
                    let angle = f64::from(angle * radians);
                    (mth_sin(angle), mth_cos(angle))
                };
                let (ys, yc) = turn(yaw + 90.0);
                let (xs, xc) = turn(-pitch);
                let (us, uc) = turn(-pitch + 90.0);
                let ahead = [yc * xc, xs, ys * xc].map(f64::from);
                let above = [yc * uc, us, ys * uc].map(f64::from);
                let side = [
                    -(ahead[1] * above[2] - ahead[2] * above[1]),
                    -(ahead[2] * above[0] - ahead[0] * above[2]),
                    -(ahead[0] * above[1] - ahead[1] * above[0]),
                ];
                std::array::from_fn(|i| {
                    ahead[i] * forward + above[i] * up + side[i] * left + origin[i]
                })
            }
        }
    }
}

/// Блок команды и свойства, названные явно: они не меняются по соседям.
#[derive(Debug, Clone, PartialEq)]
pub struct BlockInput {
    pub state: StateId,
    pub defined: Vec<(String, String)>,
    /// `{...}` после блока: данные его блока-сущности.
    pub data: Option<Tag>,
}

// числа приходят из разбора строки, NaN среди них не бывает
impl Eq for BlockInput {}

/// Что заменяет `fill ... replace <фильтр>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockFilter {
    /// Блок по номеру или тег.
    pub block: Option<u32>,
    pub tag: Option<String>,
    pub properties: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetMode {
    Replace,
    Keep,
    Destroy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillMode {
    Replace,
    Keep,
    Destroy,
    Hollow,
    Outline,
}

/// Место ошибки, у которой его нет.
pub const NOWHERE: usize = usize::MAX;

/// Ошибка разбора: что сказать и где в строке споткнулись.
#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    pub message: Text,
    pub cursor: usize,
}

impl ParseError {
    pub fn new(key: &str, cursor: usize) -> Self {
        Self::with(key, Vec::new(), cursor)
    }

    pub fn with(key: &str, args: Vec<Text>, cursor: usize) -> Self {
        Self {
            message: Text::translate(key, args),
            cursor,
        }
    }

    pub fn is_unknown_selector(&self) -> bool {
        matches!(&self.message.content, Content::Translate(key, _)
            if key == "argument.entity.selector.unknown" || key == "argument.entity.selector.missing")
    }

    fn too_long(&self) -> bool {
        matches!(&self.message.content, Content::Translate(key, _)
            if key == "argument.message.too_long")
    }

    /// Две строки, как у ванили: сама ошибка и место, где разбор остановился.
    pub fn report(&self, input: &str) -> Vec<Text> {
        let message = self.message.clone().colored("red");
        // слишком длинное сообщение называется без места
        if self.too_long() || self.cursor == NOWHERE {
            return vec![message];
        }
        let cursor = self.cursor.min(input.len());
        let mut from = cursor.saturating_sub(10);
        while !input.is_char_boundary(from) {
            from -= 1;
        }
        let mut line = Text::literal("").colored("gray");
        if cursor > 10 {
            line = line.append("...".into());
        }
        line = line.append(input[from..cursor].into());
        let rest = &input[cursor..];
        if !rest.is_empty() {
            line = line.append(Text::literal(rest).colored("red").underlined());
        }
        let here = Text::translate("command.context.here", Vec::new());
        vec![message, line.append(here.colored("red").italic())]
    }
}

/// Разбирает команду без начальной черты для того, чей уровень прав `context.level`.
pub fn parse(
    tree: &Tree,
    input: &str,
    level: u8,
    context: &Context,
) -> Result<Command, ParseError> {
    let path = tree.parse(input, level, context)?;
    Ok(build(tree, &path))
}

/// Довод узла `name`.
fn find<'a>(path: &'a [Step], name: &str) -> Option<&'a Value> {
    path.iter()
        .rev()
        .find(|s| s.name == name)
        .and_then(|s| s.value.as_ref())
}

fn has(path: &[Step], word: &str) -> bool {
    path.iter().any(|s| s.name == word && s.value.is_none())
}

fn selector(path: &[Step], name: &str) -> Option<Selector> {
    match find(path, name) {
        Some(Value::Selector(s)) => Some(s.clone()),
        _ => None,
    }
}

fn message(path: &[Step], name: &str) -> Option<Message> {
    match find(path, name) {
        Some(Value::Message(m)) => Some(m.clone()),
        _ => None,
    }
}

fn coords(path: &[Step], name: &str) -> Option<Coords> {
    match find(path, name) {
        Some(Value::Coords(c)) => Some(c.clone()),
        _ => None,
    }
}

fn rotation(path: &[Step]) -> Option<(Coord, Coord)> {
    match find(path, "rotation") {
        Some(&Value::Rotation(yaw, pitch)) => Some((yaw, pitch)),
        _ => None,
    }
}

fn number(path: &[Step], name: &str) -> Option<i32> {
    match find(path, name) {
        Some(&Value::Int(v)) => Some(v),
        _ => None,
    }
}

fn text(path: &[Step], name: &str) -> Option<String> {
    match find(path, name) {
        Some(Value::Text(t)) => Some(t.clone()),
        _ => None,
    }
}

fn component(path: &[Step], name: &str) -> Option<Tag> {
    match find(path, name) {
        Some(Value::Nbt(tag)) => Some(tag.clone()),
        _ => None,
    }
}

/// Дорожка звука, названная в команде.
fn sound_source(path: &[Step]) -> Option<u8> {
    let at = SOUND_SOURCES.iter().position(|name| has(path, name))?;
    Some(at as u8)
}

/// Селектор из строки целиком, как в компоненте текста.
pub fn selector_from(input: &str, context: &Context) -> Option<Selector> {
    let kind = args::Kind::Entity {
        single: false,
        players: false,
    };
    let mut reader = reader::Reader::new(input);
    let value = args::parse(&kind, &mut reader, context).ok()?;
    match value {
        Value::Selector(selector) if reader.rest().is_empty() => Some(selector),
        _ => None,
    }
}

/// Что вместе с названным достижением затрагивает `/advancement`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdvancementMode {
    Only,
    /// С потомками.
    From,
    /// С предками.
    Until,
    Through,
    Everything,
}

/// Команда по пройденным узлам. Дерево гарантирует, что нужные доводы на месте.
fn build(tree: &Tree, path: &[Step]) -> Command {
    const ARGUMENT: &str = "довод есть в дереве";
    let name = tree.command_name(path);
    let targets = || selector(path, "targets").expect(ARGUMENT);
    match name {
        "help" => Command::Help(text(path, "command")),
        "advancement" => Command::Advancement {
            targets: targets(),
            grant: has(path, "grant"),
            mode: [
                ("only", AdvancementMode::Only),
                ("from", AdvancementMode::From),
                ("until", AdvancementMode::Until),
                ("through", AdvancementMode::Through),
            ]
            .into_iter()
            .find(|m| has(path, m.0))
            .map_or(AdvancementMode::Everything, |m| m.1),
            name: text(path, "advancement"),
            criterion: text(path, "criterion"),
        },
        "recipe" => Command::Recipe {
            targets: targets(),
            give: has(path, "give"),
            recipe: text(path, "recipe"),
        },
        "list" => Command::List {
            uuids: has(path, "uuids"),
        },
        "seed" => Command::Seed,
        "stop" => Command::Stop,
        "gamerule" => {
            // имя правила стоит вторым, с пространством имен или без него
            let asked = path[1].name;
            let rule = RULES
                .iter()
                .find(|info| info.name == asked || info.id == asked)
                .expect(ARGUMENT)
                .rule;
            let value = match find(path, "value") {
                Some(&Value::Bool(on)) => Some(i32::from(on)),
                Some(&Value::Int(v)) => Some(v),
                _ => None,
            };
            Command::GameRule(rule, value)
        }
        "difficulty" => {
            let level = DIFFICULTIES.iter().position(|d| has(path, d));
            Command::Difficulty(level.map(|d| d as u8))
        }
        "give" => {
            let Some(Value::Item(item)) = find(path, "item") else {
                unreachable!("{ARGUMENT}");
            };
            Command::Give(targets(), item.clone(), number(path, "count").unwrap_or(1))
        }
        "clear" => {
            let filter = match find(path, "item") {
                Some(Value::ItemFilter(filter)) => filter.clone(),
                _ => ItemFilter::Any,
            };
            Command::Clear(selector(path, "targets"), filter, number(path, "maxCount"))
        }
        "effect" if has(path, "give") => {
            let seconds = if has(path, "infinite") {
                Some(-1)
            } else {
                number(path, "seconds")
            };
            let hide = matches!(find(path, "hideParticles"), Some(Value::Bool(true)));
            let effect = text(path, "effect").expect(ARGUMENT);
            let amplifier = number(path, "amplifier").unwrap_or(0);
            Command::Effect(targets(), effect, seconds, amplifier, !hide)
        }
        "effect" => Command::EffectClear(selector(path, "targets"), text(path, "effect")),
        "experience" | "xp" => {
            let levels = has(path, "levels");
            let amount = number(path, "amount");
            let action = if has(path, "query") {
                XpAction::Query { levels }
            } else if has(path, "set") {
                let amount = amount.expect(ARGUMENT);
                XpAction::Set { amount, levels }
            } else {
                let amount = amount.expect(ARGUMENT);
                XpAction::Add { amount, levels }
            };
            Command::Experience(selector(path, "target").expect(ARGUMENT), action)
        }
        "save-all" => Command::SaveAll,
        "save-off" => Command::AutoSave(false),
        "save-on" => Command::AutoSave(true),
        "defaultgamemode" => {
            let Some(&Value::GameMode(mode)) = find(path, "gamemode") else {
                unreachable!("{ARGUMENT}");
            };
            Command::DefaultGameMode(mode)
        }
        "spawnpoint" => Command::SpawnPoint {
            targets: selector(path, "targets"),
            pos: coords(path, "pos"),
            rotation: rotation(path),
        },
        "tag" => {
            let action = if has(path, "add") {
                TagAction::Add(text(path, "name").expect(ARGUMENT))
            } else if has(path, "remove") {
                TagAction::Remove(text(path, "name").expect(ARGUMENT))
            } else {
                TagAction::List
            };
            Command::Tags(targets(), action)
        }
        "tellraw" => Command::TellRaw(targets(), component(path, "message").expect(ARGUMENT)),
        "title" => {
            let shown = || component(path, "title").expect(ARGUMENT);
            let ticks = |name| number(path, name).expect(ARGUMENT);
            let action = if has(path, "clear") {
                TitleAction::Clear
            } else if has(path, "reset") {
                TitleAction::Reset
            } else if has(path, "times") {
                TitleAction::Times(ticks("fadeIn"), ticks("stay"), ticks("fadeOut"))
            } else if has(path, "actionbar") {
                TitleAction::Actionbar(shown())
            } else if has(path, "subtitle") {
                TitleAction::Subtitle(shown())
            } else {
                TitleAction::Title(shown())
            };
            Command::Title(targets(), action)
        }
        "playsound" => {
            let level = |name, default| match find(path, name) {
                Some(&Value::Float(v)) => v,
                _ => default,
            };
            Command::PlaySound {
                sound: text(path, "sound").expect(ARGUMENT),
                source: sound_source(path).unwrap_or(0),
                targets: selector(path, "targets"),
                pos: coords(path, "pos"),
                volume: level("volume", 1.0),
                pitch: level("pitch", 1.0),
                min_volume: level("minVolume", 0.0),
            }
        }
        "attribute" => attribute_command(path),
        "item" => item_command(path),
        "loot" => loot_command(path),
        "particle" => {
            let Some(Value::Particle(particle)) = find(path, "name") else {
                unreachable!("{ARGUMENT}");
            };
            Command::Particle {
                particle: particle.clone(),
                pos: coords(path, "pos"),
                delta: coords(path, "delta"),
                speed: match find(path, "speed") {
                    Some(&Value::Float(v)) => v,
                    _ => 0.0,
                },
                count: number(path, "count").unwrap_or(0),
                force: has(path, "force"),
                viewers: selector(path, "viewers"),
            }
        }
        "stopsound" => Command::StopSound(targets(), sound_source(path), text(path, "sound")),
        "me" => Command::Me(message(path, "action").expect(ARGUMENT)),
        "say" => Command::Say(message(path, "message").expect(ARGUMENT)),
        "msg" => Command::Msg(targets(), message(path, "message").expect(ARGUMENT)),
        "kick" => Command::Kick(targets(), message(path, "reason")),
        "op" => Command::Op(targets()),
        "deop" => Command::Deop(targets()),
        "ban" => Command::Ban(targets(), message(path, "reason")),
        "ban-ip" => Command::BanIp(
            text(path, "target").expect(ARGUMENT),
            message(path, "reason"),
        ),
        "pardon" => Command::Pardon(targets()),
        "pardon-ip" => Command::PardonIp(text(path, "target").expect(ARGUMENT)),
        "banlist" => Command::BanList {
            players: !has(path, "ips"),
            addresses: !has(path, "players"),
        },
        "whitelist" => Command::Whitelist(if has(path, "add") {
            Whitelist::Add(targets())
        } else if has(path, "remove") {
            Whitelist::Remove(targets())
        } else if has(path, "on") {
            Whitelist::On
        } else if has(path, "off") {
            Whitelist::Off
        } else if has(path, "reload") {
            Whitelist::Reload
        } else {
            Whitelist::List
        }),
        "teleport" => Command::Teleport(teleport(path)),
        "time" => time(path),
        "waypoint" => Command::Waypoint(waypoint(path)),
        "weather" => {
            let sky = if has(path, "clear") {
                Sky::Clear
            } else if has(path, "rain") {
                Sky::Rain
            } else {
                Sky::Thunder
            };
            Command::Weather(sky, number(path, "duration"))
        }
        "setworldspawn" => Command::SetWorldSpawn(coords(path, "pos"), rotation(path)),
        "kill" => Command::Kill(selector(path, "targets")),
        "summon" => {
            let Some(Value::Text(kind)) = find(path, "entity") else {
                unreachable!("{ARGUMENT}");
            };
            let nbt = match find(path, "nbt") {
                Some(Value::Nbt(tag)) => Some(tag.clone()),
                _ => None,
            };
            Command::Summon(kind.clone(), coords(path, "pos"), nbt)
        }
        "gamemode" => {
            let Some(&Value::GameMode(mode)) = find(path, "gamemode") else {
                unreachable!("{ARGUMENT}");
            };
            Command::GameMode(mode, selector(path, "target"))
        }
        "setblock" => {
            let mode = if has(path, "destroy") {
                SetMode::Destroy
            } else if has(path, "keep") {
                SetMode::Keep
            } else {
                SetMode::Replace
            };
            let Some(Value::Block(block)) = find(path, "block") else {
                unreachable!("{ARGUMENT}");
            };
            Command::SetBlock {
                pos: coords(path, "pos").expect(ARGUMENT),
                block: block.clone(),
                mode,
                strict: has(path, "strict"),
            }
        }
        "fill" => {
            let mode = if has(path, "destroy") {
                FillMode::Destroy
            } else if has(path, "hollow") {
                FillMode::Hollow
            } else if has(path, "outline") {
                FillMode::Outline
            } else if has(path, "keep") {
                FillMode::Keep
            } else {
                FillMode::Replace
            };
            let Some(Value::Block(block)) = find(path, "block") else {
                unreachable!("{ARGUMENT}");
            };
            let filter = match find(path, "filter") {
                Some(Value::Filter(f)) => Some(f.clone()),
                _ => None,
            };
            Command::Fill {
                from: coords(path, "from").expect(ARGUMENT),
                to: coords(path, "to").expect(ARGUMENT),
                block: block.clone(),
                mode,
                filter,
                strict: has(path, "strict"),
            }
        }
        "damage" | "enchant" | "swing" | "rotate" | "spectate" => entity::build(name, path),
        "clone" | "fillbiome" | "forceload" | "spreadplayers" | "locate" | "tick" | "worldborder" => {
            world::build(name, path)
        }
        "scoreboard" | "team" | "teammsg" | "tm" | "trigger" | "bossbar" => {
            Command::Board(board::build(name, path))
        }
        "version" | "setidletimeout" | "transfer" | "random" | "stopwatch" => {
            server::build(name, path)
        }
        "execute" => Command::Execute(execute::build(tree, path)),
        "data" => Command::Data(data::build(path)),
        "function" => Command::Function(function::function(path)),
        "schedule" => Command::Function(function::schedule(path)),
        "datapack" => Command::Function(function::datapack(path)),
        "reload" => Command::Function(function::FunctionCommand::Reload),
        "return" => Command::Return(function::back(tree, path)),
        _ => unreachable!("команда {name} есть в дереве"),
    }
}

fn loot_command(path: &[Step]) -> Command {
    const ARGUMENT: &str = "довод есть в дереве";
    let count = number(path, "count");
    let slot = || number(path, "slot").expect(ARGUMENT) as u32;
    let target = if has(path, "replace") {
        match selector(path, "entities") {
            Some(targets) => LootTarget::Entities {
                targets,
                slot: slot(),
                count,
            },
            None => LootTarget::Block {
                pos: coords(path, "targetPos").expect(ARGUMENT),
                slot: slot(),
                count,
            },
        }
    } else if has(path, "insert") {
        LootTarget::Insert(coords(path, "targetPos").expect(ARGUMENT))
    } else if has(path, "give") {
        LootTarget::Give(selector(path, "players").expect(ARGUMENT))
    } else {
        LootTarget::Spawn(coords(path, "targetPos").expect(ARGUMENT))
    };
    let tool = || {
        if has(path, "mainhand") {
            LootTool::Mainhand
        } else if has(path, "offhand") {
            LootTool::Offhand
        } else {
            match find(path, "tool") {
                Some(Value::Item(item)) => LootTool::Item(item.name.clone()),
                _ => LootTool::Bare,
            }
        }
    };
    let table = find(path, "loot_table").map(|v| match v {
        Value::Text(name) => name.clone(),
        _ => unreachable!("{ARGUMENT}"),
    });
    let source = if has(path, "fish") {
        LootSource::Fish {
            table: table.expect(ARGUMENT),
            pos: coords(path, "pos").expect(ARGUMENT),
            tool: tool(),
        }
    } else if let Some(table) = table {
        LootSource::Table(table)
    } else if has(path, "kill") {
        LootSource::Kill(selector(path, "target").expect(ARGUMENT))
    } else {
        LootSource::Mine {
            pos: coords(path, "pos").expect(ARGUMENT),
            tool: tool(),
        }
    };
    Command::Loot { target, source }
}

fn item_command(path: &[Step]) -> Command {
    const ARGUMENT: &str = "довод есть в дереве";
    let slot = |name| number(path, name).expect(ARGUMENT) as u32;
    // `modify` и модификаторы после `from` не разбираются: модификаторов нет
    let target = match coords(path, "pos") {
        Some(pos) => ItemPlace::Block(pos),
        None => ItemPlace::Entities(selector(path, "targets").expect(ARGUMENT)),
    };
    let from = if has(path, "with") {
        let Some(Value::Item(name)) = find(path, "item") else {
            unreachable!("{ARGUMENT}");
        };
        ItemSource::Item(name.clone(), number(path, "count").unwrap_or(1))
    } else {
        match selector(path, "source") {
            Some(source) => ItemSource::Entity(source, slot("sourceSlot")),
            None => ItemSource::Block(coords(path, "source").expect(ARGUMENT), slot("sourceSlot")),
        }
    };
    Command::Item {
        target,
        slot: slot("slot"),
        from,
    }
}

fn attribute_command(path: &[Step]) -> Command {
    const ARGUMENT: &str = "довод есть в дереве";
    let id = || text(path, "id").expect(ARGUMENT);
    let scale = match find(path, "scale") {
        Some(&Value::Double(v)) => v,
        _ => 1.0,
    };
    let value = || match find(path, "value") {
        Some(&Value::Double(v)) => v,
        _ => unreachable!("{ARGUMENT}"),
    };
    let action = if has(path, "modifier") {
        if has(path, "add") {
            let operation = if has(path, "add_multiplied_base") {
                1
            } else if has(path, "add_multiplied_total") {
                2
            } else {
                0
            };
            AttributeAction::Add {
                id: id(),
                amount: value(),
                operation,
            }
        } else if has(path, "remove") {
            AttributeAction::Remove(id())
        } else {
            AttributeAction::ModifierGet { id: id(), scale }
        }
    } else if has(path, "set") {
        AttributeAction::BaseSet(value())
    } else if has(path, "reset") {
        AttributeAction::BaseReset
    } else if has(path, "base") {
        AttributeAction::BaseGet { scale }
    } else {
        AttributeAction::Get { scale }
    };
    Command::Attribute {
        target: selector(path, "target").expect(ARGUMENT),
        attribute: text(path, "attribute").expect(ARGUMENT),
        action,
    }
}

fn teleport(path: &[Step]) -> Teleport {
    // ветка с `targets` телепортирует названных, без нее того, кто вызвал
    let targets = selector(path, "targets");
    if let Some(destination) = selector(path, "destination") {
        return Teleport::ToEntity {
            targets,
            destination,
        };
    }
    let rotation = rotation(path);
    let facing = selector(path, "facingEntity")
        .map(|target| Facing::Entity {
            target,
            eyes: matches!(find(path, "facingAnchor"), Some(Value::Anchor(true))),
        })
        .or_else(|| coords(path, "facingLocation").map(Facing::Pos));
    Teleport::ToPos {
        targets,
        location: coords(path, "location").expect("точка есть в дереве"),
        rotation,
        facing,
    }
}

fn waypoint(path: &[Step]) -> WaypointAction {
    if has(path, "list") {
        return WaypointAction::List;
    }
    let target = selector(path, "waypoint").expect("довод есть в дереве");
    if has(path, "style") {
        return WaypointAction::Style(target, text(path, "style"));
    }
    let color = match find(path, "color") {
        Some(&Value::Color(named)) => Some(WaypointColor::Team(named)),
        Some(&Value::Int(rgb)) => Some(WaypointColor::Hex(rgb)),
        _ => None,
    };
    WaypointAction::Color(target, color)
}

fn time(path: &[Step]) -> Command {
    let clock = text(path, "clock").and_then(|name| CLOCKS.iter().position(|&c| c == name));
    let action = if has(path, "set") {
        match text(path, "timemarker") {
            Some(marker) => TimeAction::Marker(marker),
            None => TimeAction::Set(number(path, "time").unwrap_or(0)),
        }
    } else if has(path, "add") {
        TimeAction::Add(number(path, "time").unwrap_or(0))
    } else if has(path, "pause") {
        TimeAction::Pause
    } else if has(path, "resume") {
        TimeAction::Resume
    } else if let Some(&Value::Float(rate)) = find(path, "rate") {
        TimeAction::Rate(rate)
    } else if has(path, "gametime") {
        TimeAction::QueryGametime
    } else if let Some(timeline) = text(path, "timeline") {
        TimeAction::QueryTimeline {
            timeline,
            repetition: has(path, "repetition"),
        }
    } else {
        TimeAction::QueryTime
    };
    Command::Time { clock, action }
}
