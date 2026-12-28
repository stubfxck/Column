//! Дерево команд в порядке регистрации ванили (`Commands`). По нему идут разбор строки по
//! правилам Brigadier, пакет для подсказок клиента и строки `/help`.

mod board;
mod data;
mod entity;
mod execute;
mod function;
mod server;
mod world;

use column_protocol::clientbound::play::{self, CommandNode};
use column_protocol::wire::Writer;

use super::ParseError;
use super::args::{self, Context, Kind};
use super::reader::Reader;
use crate::game::health::DIFFICULTIES;
use crate::rules::{self, RULES};

/// Где ваниль велит клиенту спрашивать подсказки (`.suggests` в ее командах): чей подсказчик и
/// пути узлов.
const SUGGESTED: [(&str, &[&str]); 3] = [
    ("minecraft:ask_server", &ASKED),
    ("minecraft:summonable_entities", &["summon entity", "execute summon entity"]),
    ("minecraft:available_sounds", &["playsound sound", "stopsound targets * sound", SOURCES]),
];

const SOURCES: &str = "stopsound targets master|music|record|weather|block|hostile|neutral|player\
                       |ambient|voice|ui sound";

const ASKED: [&str; 47] = [
    "advancement grant|revoke targets only advancement criterion",
    "attribute target attribute modifier remove id",
    "attribute target attribute modifier value get id",
    "bossbar remove|set|get id",
    "data merge|get|remove storage target",
    "data modify entity target targetPath insert index from|string storage source",
    "data modify entity target targetPath prepend|append|set|merge from|string storage source",
    "data modify block targetPos targetPath insert index from|string storage source",
    "data modify block targetPos targetPath prepend|append|set|merge from|string storage source",
    "data modify storage target",
    "data modify storage target targetPath insert index from|string storage source",
    "data modify storage target targetPath prepend|append|set|merge from|string storage source",
    "datapack enable|disable name",
    "datapack enable name after|before existing",
    "deop|op|pardon targets",
    "pardon-ip target",
    "execute if|unless score target",
    "execute if|unless score target targetObjective =|<|<=|>|>= source",
    "execute if|unless function name",
    "execute if|unless stopwatch id",
    "execute if|unless data storage source",
    "execute store result|success score targets",
    "execute store result|success bossbar id",
    "execute store result|success storage target",
    "function name",
    "function name with storage source",
    "random value|roll range sequence",
    "random reset sequence",
    "schedule function function",
    "schedule clear function",
    "scoreboard players list|get target",
    "scoreboard players set|add|remove|reset|enable|operation targets",
    "scoreboard players enable targets objective",
    "scoreboard players display name|numberformat targets",
    "scoreboard players operation targets targetObjective operation source",
    "stopwatch query|restart|remove id",
    "tag targets remove name",
    "team join team members",
    "team leave members",
    "tick rate rate",
    "tick step|sprint time",
    "time set timemarker",
    "time query timeline",
    "time of clock set timemarker",
    "time of clock query timeline",
    "trigger objective",
    "whitelist add|remove targets",
];

/// Кто может пользоваться узлом (`Commands.LEVEL_*`).
const EVERYONE: u8 = 0;
const GAMEMASTERS: u8 = 2;
const ADMINS: u8 = 3;
const OWNERS: u8 = 4;

#[derive(Debug, Clone)]
struct Spec {
    name: &'static str,
    kind: Option<Kind>,
    children: Vec<Spec>,
    executable: bool,
    level: u8,
    redirect: Option<&'static str>,
    /// Чьи подсказки просит клиент, если не те, что знает сам.
    suggests: Option<&'static str>,
}

fn literal(name: &'static str) -> Spec {
    Spec {
        name,
        kind: None,
        children: Vec::new(),
        executable: false,
        level: EVERYONE,
        redirect: None,
        suggests: None,
    }
}

fn argument(name: &'static str, kind: Kind) -> Spec {
    Spec {
        kind: Some(kind),
        ..literal(name)
    }
}

impl Spec {
    fn runs(mut self) -> Self {
        self.executable = true;
        self
    }

    fn requires(mut self, level: u8) -> Self {
        self.level = level;
        self
    }

    fn then(mut self, child: Spec) -> Self {
        self.children.push(child);
        self
    }

    fn redirect(mut self, to: &'static str) -> Self {
        self.redirect = Some(to);
        self
    }
}

const PLAYERS: Kind = Kind::Entity {
    single: false,
    players: true,
};
const PLAYER: Kind = Kind::Entity {
    single: true,
    players: true,
};
const ENTITY: Kind = Kind::Entity {
    single: true,
    players: false,
};
const ENTITIES: Kind = Kind::Entity {
    single: false,
    players: false,
};

fn resource(registry: &str) -> Kind {
    Kind::Resource {
        registry: registry.into(),
    }
}

/// Ветки `time`, общие для часов измерения и `of <часы>`.
fn clock_nodes() -> [Spec; 6] {
    let timeline = argument("timeline", resource("minecraft:timeline"))
        .runs()
        .then(literal("repetition").runs());
    [
        literal("set")
            .then(argument("time", Kind::Time { min: 0 }).runs())
            .then(argument("timemarker", Kind::Location).runs()),
        literal("add").then(argument("time", Kind::Time { min: i32::MIN }).runs()),
        literal("pause").runs(),
        literal("resume").runs(),
        literal("rate").then(
            argument(
                "rate",
                Kind::Float {
                    min: 1.0e-5,
                    max: 1000.0,
                },
            )
            .runs(),
        ),
        literal("query").then(literal("time").runs()).then(timeline),
    ]
}

fn time() -> Spec {
    let mut time = literal("time").requires(GAMEMASTERS);
    time.children = clock_nodes().into();
    if let Some(query) = time.children.last_mut() {
        query.children.push(literal("gametime").runs());
    }
    let mut clock = argument("clock", resource("minecraft:world_clock"));
    clock.children = clock_nodes().into();
    time.then(literal("of").then(clock))
}

fn spawnpoint() -> Spec {
    let pos = argument("pos", Kind::BlockPos)
        .runs()
        .then(argument("rotation", Kind::Rotation).runs());
    literal("spawnpoint")
        .requires(GAMEMASTERS)
        .runs()
        .then(argument("targets", PLAYERS).runs().then(pos))
}

fn tag() -> Spec {
    let name = || argument("name", Kind::Word).runs();
    literal("tag").requires(GAMEMASTERS).then(
        argument("targets", ENTITIES)
            .then(literal("add").then(name()))
            .then(literal("remove").then(name()))
            .then(literal("list").runs()),
    )
}

fn title() -> Spec {
    let text = |part: &'static str| literal(part).then(argument("title", Kind::Component).runs());
    let time = |name| argument(name, Kind::Time { min: 0 });
    let times =
        literal("times").then(time("fadeIn").then(time("stay").then(time("fadeOut").runs())));
    literal("title").requires(GAMEMASTERS).then(
        argument("targets", PLAYERS)
            .then(literal("clear").runs())
            .then(literal("reset").runs())
            .then(text("title"))
            .then(text("subtitle"))
            .then(text("actionbar"))
            .then(times),
    )
}

fn particle() -> Spec {
    let viewers = || argument("viewers", PLAYERS).runs();
    let mode = |name| literal(name).runs().then(viewers());
    let count = argument(
        "count",
        Kind::Int {
            min: 0,
            max: i32::MAX,
        },
    )
    .runs()
    .then(mode("force"))
    .then(mode("normal"));
    let speed = Kind::Float {
        min: 0.0,
        max: f32::MAX,
    };
    let delta = argument("delta", Kind::Offset).then(argument("speed", speed).then(count));
    let pos = argument("pos", Kind::Vec3).runs().then(delta);
    literal("particle")
        .requires(GAMEMASTERS)
        .then(argument("name", Kind::Particle).runs().then(pos))
}

fn playsound() -> Spec {
    let float = |name, max| argument(name, Kind::Float { min: 0.0, max }).runs();
    let mut sound = argument("sound", Kind::Location).runs();
    sound.children = super::SOUND_SOURCES
        .map(|source| {
            let pitch = float("pitch", 2.0).then(float("minVolume", 1.0));
            let volume = float("volume", f32::MAX).then(pitch);
            let pos = argument("pos", Kind::Vec3).runs().then(volume);
            literal(source)
                .runs()
                .then(argument("targets", PLAYERS).runs().then(pos))
        })
        .into();
    literal("playsound").requires(GAMEMASTERS).then(sound)
}

fn stopsound() -> Spec {
    let sound = || argument("sound", Kind::Location).runs();
    let mut targets = argument("targets", PLAYERS)
        .runs()
        .then(literal("*").then(sound()));
    targets
        .children
        .extend(super::SOUND_SOURCES.map(|source| literal(source).runs().then(sound())));
    literal("stopsound").requires(GAMEMASTERS).then(targets)
}

fn fill() -> Spec {
    let modes = || {
        [
            literal("outline").runs(),
            literal("hollow").runs(),
            literal("destroy").runs(),
            literal("strict").runs(),
        ]
    };
    let mut filter = argument("filter", Kind::BlockPredicate).runs();
    filter.children = modes().into();
    let mut block = argument("block", Kind::BlockState).runs();
    block.children = modes().into();
    let block = block
        .then(literal("replace").runs().then(filter))
        .then(literal("keep").runs());
    literal("fill")
        .requires(GAMEMASTERS)
        .then(argument("from", Kind::BlockPos).then(argument("to", Kind::BlockPos).then(block)))
}

fn summon() -> Spec {
    let nbt = argument("nbt", Kind::Nbt).runs();
    let pos = argument("pos", Kind::Vec3).runs().then(nbt);
    let entity = argument("entity", resource("minecraft:entity_type"))
        .runs()
        .then(pos);
    literal("summon").requires(GAMEMASTERS).then(entity)
}

fn teleport() -> Spec {
    let facing = literal("facing")
        .then(
            literal("entity").then(
                argument("facingEntity", ENTITY)
                    .runs()
                    .then(argument("facingAnchor", Kind::Anchor).runs()),
            ),
        )
        .then(argument("facingLocation", Kind::Vec3).runs());
    let location = argument("location", Kind::Vec3)
        .runs()
        .then(argument("rotation", Kind::Rotation).runs())
        .then(facing);
    literal("teleport")
        .requires(GAMEMASTERS)
        .then(argument("location", Kind::Vec3).runs())
        .then(argument("destination", ENTITY).runs())
        .then(
            argument("targets", ENTITIES)
                .then(location)
                .then(argument("destination", ENTITY).runs()),
        )
}

fn waypoint() -> Spec {
    let color = literal("color")
        .then(argument("color", Kind::TeamColor).runs())
        .then(literal("hex").then(argument("color", Kind::HexColor).runs()))
        .then(literal("reset").runs());
    let style = literal("style")
        .then(literal("reset").runs())
        .then(literal("set").then(argument("style", Kind::Location).runs()));
    let target = argument("waypoint", ENTITY).then(color).then(style);
    literal("waypoint")
        .requires(GAMEMASTERS)
        .then(literal("list").runs())
        .then(literal("modify").then(target))
}

fn weather() -> Spec {
    let mut weather = literal("weather").requires(GAMEMASTERS);
    for sky in ["clear", "rain", "thunder"] {
        let duration = argument("duration", Kind::Time { min: 1 }).runs();
        weather = weather.then(literal(sky).runs().then(duration));
    }
    weather
}

/// Команды, которые сервер умеет, в порядке регистрации ванили.
/// Каждое правило есть под коротким именем и под именем с пространством имен.
fn gamerule() -> Spec {
    let mut command = literal("gamerule").requires(GAMEMASTERS);
    for info in RULES {
        let kind = match info.kind {
            rules::Kind::Flag => Kind::Bool,
            rules::Kind::Number { min, max } => Kind::Int { min, max },
        };
        for name in [info.name, info.id] {
            let value = argument("value", kind.clone()).runs();
            command = command.then(literal(name).runs().then(value));
        }
    }
    command
}

fn advancement() -> Spec {
    let target = || {
        argument(
            "advancement",
            Kind::ResourceKey {
                registry: "minecraft:advancement",
            },
        )
        .runs()
    };
    let action = |name| {
        let only = target().then(argument("criterion", Kind::Greedy).runs());
        let targets = argument("targets", PLAYERS)
            .then(literal("only").then(only))
            .then(literal("from").then(target()))
            .then(literal("until").then(target()))
            .then(literal("through").then(target()))
            .then(literal("everything").runs());
        literal(name).then(targets)
    };
    literal("advancement")
        .requires(GAMEMASTERS)
        .then(action("grant"))
        .then(action("revoke"))
}

fn recipe() -> Spec {
    let action = |name| {
        let one = argument(
            "recipe",
            Kind::ResourceKey {
                registry: "minecraft:recipe",
            },
        )
        .runs();
        let targets = argument("targets", PLAYERS)
            .then(one)
            .then(literal("*").runs());
        literal(name).then(targets)
    };
    literal("recipe")
        .requires(GAMEMASTERS)
        .then(action("give"))
        .then(action("take"))
}

fn difficulty() -> Spec {
    let mut command = literal("difficulty").requires(GAMEMASTERS).runs();
    for name in DIFFICULTIES {
        command = command.then(literal(name).runs());
    }
    command
}

fn experience() -> Spec {
    let amount = |min| {
        argument("amount", Kind::Int { min, max: i32::MAX })
            .runs()
            .then(literal("points").runs())
            .then(literal("levels").runs())
    };
    let query = argument("target", PLAYER)
        .then(literal("points").runs())
        .then(literal("levels").runs());
    literal("experience")
        .requires(GAMEMASTERS)
        .then(literal("add").then(argument("target", PLAYERS).then(amount(i32::MIN))))
        .then(literal("set").then(argument("target", PLAYERS).then(amount(0))))
        .then(literal("query").then(query))
}

fn give() -> Spec {
    let count = argument(
        "count",
        Kind::Int {
            min: 1,
            max: i32::MAX,
        },
    );
    let item = argument("item", Kind::ItemStack).runs().then(count.runs());
    literal("give")
        .requires(GAMEMASTERS)
        .then(argument("targets", PLAYERS).then(item))
}

fn clear() -> Spec {
    let count = argument(
        "maxCount",
        Kind::Int {
            min: 0,
            max: i32::MAX,
        },
    );
    let item = argument("item", Kind::ItemPredicate)
        .runs()
        .then(count.runs());
    literal("clear")
        .requires(GAMEMASTERS)
        .runs()
        .then(argument("targets", PLAYERS).runs().then(item))
}

fn effect() -> Spec {
    let target = || argument("targets", ENTITIES);
    let effect = || argument("effect", resource("minecraft:mob_effect")).runs();
    // `amplifier` и `hideParticles` идут и за числом секунд, и за `infinite`
    let amplifier = || {
        let hide = argument("hideParticles", Kind::Bool).runs();
        argument("amplifier", Kind::Int { min: 0, max: 255 })
            .runs()
            .then(hide)
    };
    let seconds = argument(
        "seconds",
        Kind::Int {
            min: 1,
            max: 1_000_000,
        },
    )
    .runs()
    .then(amplifier());
    let infinite = literal("infinite").runs().then(amplifier());
    let given = effect().then(seconds).then(infinite);
    literal("effect")
        .requires(GAMEMASTERS)
        .then(literal("clear").runs().then(target().runs().then(effect())))
        .then(literal("give").then(target().then(given)))
}

fn ban_ip() -> Spec {
    let reason = argument("reason", Kind::Message).runs();
    literal("ban-ip")
        .requires(ADMINS)
        .then(argument("target", Kind::Word).runs().then(reason))
}

fn banlist() -> Spec {
    literal("banlist")
        .requires(ADMINS)
        .runs()
        .then(literal("ips").runs())
        .then(literal("players").runs())
}

fn ban() -> Spec {
    let reason = argument("reason", Kind::Message).runs();
    literal("ban")
        .requires(ADMINS)
        .then(argument("targets", Kind::GameProfile).runs().then(reason))
}

fn whitelist() -> Spec {
    let targets = || argument("targets", Kind::GameProfile).runs();
    literal("whitelist")
        .requires(ADMINS)
        .then(literal("on").runs())
        .then(literal("off").runs())
        .then(literal("list").runs())
        .then(literal("add").then(targets()))
        .then(literal("remove").then(targets()))
        .then(literal("reload").runs())
}

fn commands() -> Vec<Spec> {
    let message = |name| argument(name, Kind::Message).runs();
    let player = |name| argument(name, PLAYERS);
    let profile = |name: &'static str, level| {
        literal(name)
            .requires(level)
            .then(argument("targets", Kind::GameProfile).runs())
    };
    let set_block = {
        let mut block = argument("block", Kind::BlockState).runs();
        block.children = ["destroy", "keep", "replace", "strict"]
            .map(|mode| literal(mode).runs())
            .into();
        literal("setblock")
            .requires(GAMEMASTERS)
            .then(argument("pos", Kind::BlockPos).then(block))
    };
    vec![
        advancement(),
        entity::attribute(),
        execute::execute(),
        board::bossbar(),
        clear(),
        world::clone_blocks(),
        entity::damage(),
        data::data(),
        function::datapack(),
        literal("defaultgamemode")
            .requires(GAMEMASTERS)
            .then(argument("gamemode", Kind::GameMode).runs()),
        difficulty(),
        effect(),
        literal("me").then(message("action")),
        entity::enchant(),
        experience(),
        literal("xp").requires(GAMEMASTERS).redirect("experience"),
        fill(),
        world::fillbiome(),
        world::forceload(),
        function::function(),
        literal("gamemode").requires(GAMEMASTERS).then(
            argument("gamemode", Kind::GameMode)
                .runs()
                .then(argument("target", PLAYERS).runs()),
        ),
        gamerule(),
        give(),
        literal("help")
            .runs()
            .then(argument("command", Kind::Greedy).runs()),
        entity::item(),
        literal("kick")
            .requires(ADMINS)
            .then(player("targets").runs().then(message("reason"))),
        literal("kill")
            .requires(GAMEMASTERS)
            .runs()
            .then(argument("targets", ENTITIES).runs()),
        literal("list").runs().then(literal("uuids").runs()),
        world::locate(),
        entity::loot(),
        literal("msg").then(player("targets").then(message("message"))),
        literal("tell").redirect("msg"),
        literal("w").redirect("msg"),
        entity::swing(),
        particle(),
        playsound(),
        server::random(),
        function::reload(),
        recipe(),
        function::back(),
        entity::rotate(),
        literal("say")
            .requires(GAMEMASTERS)
            .then(message("message")),
        function::schedule(),
        board::scoreboard(),
        literal("seed").requires(GAMEMASTERS).runs(),
        server::version(),
        set_block,
        spawnpoint(),
        literal("setworldspawn").requires(GAMEMASTERS).runs().then(
            argument("pos", Kind::BlockPos)
                .runs()
                .then(argument("rotation", Kind::Rotation).runs()),
        ),
        entity::spectate(),
        world::spreadplayers(),
        stopsound(),
        server::stopwatch(),
        summon(),
        tag(),
        board::team(),
        board::teammsg(),
        literal("tm").redirect("teammsg"),
        teleport(),
        literal("tp").requires(GAMEMASTERS).redirect("teleport"),
        literal("tellraw")
            .requires(GAMEMASTERS)
            .then(argument("targets", PLAYERS).then(argument("message", Kind::Component).runs())),
        world::tick(),
        time(),
        title(),
        board::trigger(),
        waypoint(),
        weather(),
        world::worldborder(),
        ban_ip(),
        banlist(),
        ban(),
        profile("deop", ADMINS),
        profile("op", ADMINS),
        profile("pardon", ADMINS),
        literal("pardon-ip")
            .requires(ADMINS)
            .then(argument("target", Kind::Word).runs()),
        literal("save-all")
            .requires(OWNERS)
            .runs()
            .then(literal("flush").runs()),
        literal("save-off").requires(OWNERS).runs(),
        literal("save-on").requires(OWNERS).runs(),
        server::set_idle_timeout(),
        literal("stop").requires(OWNERS).runs(),
        server::transfer(),
        whitelist(),
    ]
}

#[derive(Debug)]
struct Node {
    name: &'static str,
    kind: Option<Kind>,
    children: Vec<usize>,
    executable: bool,
    level: u8,
    redirect: Option<usize>,
    suggests: Option<&'static str>,
}

impl Node {
    fn usage_text(&self) -> String {
        match self.kind {
            Some(_) => format!("<{}>", self.name),
            None => self.name.to_string(),
        }
    }
}

/// Значение довода.
pub use super::Value;

/// Пройденный узел и значение, если это довод.
#[derive(Debug, Clone)]
pub struct Step {
    pub name: &'static str,
    pub value: Option<Value>,
    node: usize,
    /// Где в строке лежит слово узла.
    start: usize,
    end: usize,
}

/// Место, где набирают: узел, чьи продолжения подсказывать, начало слова и разобранное до него.
pub struct Cursor {
    pub node: usize,
    pub start: usize,
    pub path: Vec<Step>,
}

/// Итог обхода дерева.
struct Walk {
    path: Vec<Step>,
    cursor: usize,
    errors: Vec<ParseError>,
}

#[derive(Debug)]
pub struct Tree {
    /// Корень первым.
    nodes: Vec<Node>,
}

impl Tree {
    pub fn new() -> Self {
        let root = Node {
            name: "",
            kind: None,
            children: Vec::new(),
            executable: false,
            level: EVERYONE,
            redirect: None,
            suggests: None,
        };
        let mut tree = Self { nodes: vec![root] };
        let specs = commands();
        let mut jumps = Vec::new();
        let top: Vec<usize> = specs.iter().map(|s| tree.add(s, &mut jumps)).collect();
        // переход ведет в корень или в команду по имени
        for (node, to) in jumps {
            let target = specs.iter().position(|s| s.name == to);
            tree.nodes[node].redirect = if to.is_empty() {
                Some(0)
            } else {
                target.map(|i| top[i])
            };
        }
        tree.nodes[0].children = top;
        for (provider, paths) in SUGGESTED {
            for path in paths {
                tree.mark(0, path, provider);
            }
        }
        tree
    }

    /// Ставит подсказчика всем узлам по пути; шаг пути может перечислять варианты через `|`.
    fn mark(&mut self, node: usize, path: &str, provider: &'static str) {
        let (step, rest) = match path.split_once(' ') {
            Some((step, rest)) => (step, Some(rest)),
            None => (path, None),
        };
        for child in self.nodes[node].children.clone() {
            if !step.split('|').any(|name| name == self.nodes[child].name) {
                continue;
            }
            match rest {
                Some(rest) => self.mark(child, rest, provider),
                None => self.nodes[child].suggests = Some(provider),
            }
        }
    }

    fn add(&mut self, spec: &Spec, jumps: &mut Vec<(usize, &'static str)>) -> usize {
        let index = self.nodes.len();
        self.nodes.push(Node {
            name: spec.name,
            kind: spec.kind.clone(),
            children: Vec::new(),
            executable: spec.executable,
            level: spec.level,
            redirect: None,
            suggests: spec.suggests,
        });
        if let Some(to) = spec.redirect {
            jumps.push((index, to));
        }
        let children = spec.children.iter().map(|c| self.add(c, jumps)).collect();
        self.nodes[index].children = children;
        index
    }

    fn usable(&self, node: usize, level: u8) -> impl Iterator<Item = usize> {
        self.nodes[node]
            .children
            .iter()
            .copied()
            .filter(move |&c| self.nodes[c].level <= level)
    }

    /// Дерево для игрока с уровнем прав `level`; `parser` дает номер разборщика по имени.
    pub fn packet(&self, level: u8, parser: &dyn Fn(&str) -> i32) -> Vec<u8> {
        // узлы нумеруются в порядке обхода в ширину, как у ванили
        let mut order = vec![0];
        let mut number = vec![None; self.nodes.len()];
        number[0] = Some(0i32);
        let mut at = 0;
        while at < order.len() {
            let node = order[at];
            at += 1;
            for next in self.usable(node, level).chain(self.nodes[node].redirect) {
                if number[next].is_none() {
                    number[next] = Some(order.len() as i32);
                    order.push(next);
                }
            }
        }
        let id = |node: usize| number[node].expect("узел в списке");
        let nodes: Vec<CommandNode> = order
            .iter()
            .map(|&index| {
                let node = &self.nodes[index];
                let kind = match (index, &node.kind) {
                    (0, _) => 0,
                    (_, None) => 1,
                    (_, Some(_)) => 2,
                };
                let flags = kind
                    | if node.executable { 4 } else { 0 }
                    | if node.redirect.is_some() { 8 } else { 0 }
                    | if node.suggests.is_some() { 16 } else { 0 }
                    | if node.level > 0 { 32 } else { 0 };
                CommandNode {
                    flags,
                    children: self.usable(index, level).map(id).collect(),
                    redirect: node.redirect.map(id),
                    name: (index != 0).then(|| node.name.to_string()),
                    parser: node.kind.as_ref().map(|k| {
                        let (name, properties) = wire(k);
                        (parser(name), properties)
                    }),
                    suggestions: node.suggests.map(str::to_string),
                }
            })
            .collect();
        play::commands(&nodes, 0)
    }

    /// Проходит строку по дереву (`CommandDispatcher.parseNodes`).
    fn walk(&self, node: usize, r: &Reader, path: &[Step], level: u8, context: &Context) -> Walk {
        let mut word = r.clone();
        let word = word.word();
        let literal = self.nodes[node].children.iter().copied().find(|&c| {
            let child = &self.nodes[c];
            child.kind.is_none() && child.name == word
        });
        let relevant: Vec<usize> = match literal {
            Some(literal) => vec![literal],
            None => self.nodes[node]
                .children
                .iter()
                .copied()
                .filter(|&c| self.nodes[c].kind.is_some())
                .collect(),
        };
        let mut errors = Vec::new();
        let mut found: Vec<Walk> = Vec::new();
        for child in relevant {
            let info = &self.nodes[child];
            if info.level > level {
                continue;
            }
            let mut reader = r.clone();
            let value = match &info.kind {
                None => {
                    reader.word();
                    Ok(None)
                }
                Some(kind) => args::parse(kind, &mut reader, context).map(Some),
            };
            let value = value.and_then(|value| match reader.peek() {
                None | Some(' ') => Ok(value),
                Some(_) => Err(reader.error("command.expected.separator")),
            });
            let value = match value {
                Ok(value) => value,
                Err(e) => {
                    errors.push(e);
                    continue;
                }
            };
            let mut path = path.to_vec();
            path.push(Step {
                name: info.name,
                value,
                node: child,
                start: r.cursor(),
                end: reader.cursor(),
            });
            let remaining = reader.text().len() - reader.cursor();
            if remaining >= if info.redirect.is_none() { 2 } else { 1 } {
                reader.skip();
                match info.redirect {
                    Some(to) => return self.walk(to, &reader, &path, level, context),
                    None => found.push(self.walk(child, &reader, &path, level, context)),
                }
            } else {
                found.push(Walk {
                    path,
                    cursor: reader.cursor(),
                    errors: Vec::new(),
                });
            }
        }
        let end = r.text().len();
        // сначала дочитавшие до конца, потом без ошибок, из равных первый
        found
            .into_iter()
            .min_by_key(|w| (w.cursor < end, !w.errors.is_empty()))
            .unwrap_or_else(|| Walk {
                path: path.to_vec(),
                cursor: r.cursor(),
                errors,
            })
    }

    /// Что дописывают в конце строки (`CommandContextBuilder.findSuggestionContext`).
    pub fn cursor(&self, input: &str, level: u8, context: &Context) -> Cursor {
        let walk = self.walk(0, &Reader::new(input), &[], level, context);
        let mut path = walk.path;
        let (start, kept) = match path.last() {
            Some(last) if last.end == input.len() => (last.start, path.len() - 1),
            Some(last) => (last.end + 1, path.len()),
            None => (0, 0),
        };
        path.truncate(kept);
        let last = path.last().map_or(0, |s| s.node);
        Cursor {
            node: self.nodes[last].redirect.unwrap_or(last),
            start: start.min(input.len()),
            path,
        }
    }

    /// Продолжения узла: имя, слово ли это и чей у него подсказчик.
    pub fn continuations(
        &self,
        node: usize,
        level: u8,
    ) -> impl Iterator<Item = (&'static str, bool, Option<&'static str>)> {
        self.usable(node, level).map(|child| {
            let child = &self.nodes[child];
            (child.name, child.kind.is_none(), child.suggests)
        })
    }

    /// Самая внутренняя команда пути: после `execute run` идет уже другая.
    pub fn innermost(&self, path: &[Step]) -> &'static str {
        let top = &self.nodes[0].children;
        let found = path.iter().rev().find(|s| top.contains(&s.node));
        found.map_or("", |s| {
            let node = &self.nodes[s.node];
            node.redirect.map_or(node.name, |to| self.nodes[to].name)
        })
    }

    /// Узлы команды с разобранными доводами.
    pub fn parse(
        &self,
        input: &str,
        level: u8,
        context: &Context,
    ) -> Result<Vec<Step>, ParseError> {
        let walk = self.walk(0, &Reader::new(input), &[], level, context);
        if walk.cursor < input.len() {
            if let [error] = walk.errors.as_slice() {
                return Err(error.clone());
            }
            let key = if walk.path.is_empty() {
                "command.unknown.command"
            } else {
                "command.unknown.argument"
            };
            return Err(ParseError::new(key, walk.cursor));
        }
        let executable = walk
            .path
            .last()
            .is_some_and(|s| self.nodes[s.node].executable);
        if !executable {
            return Err(ParseError::new("command.unknown.command", walk.cursor));
        }
        Ok(walk.path)
    }

    /// Имя команды по первому узлу: у переходов это цель.
    pub fn command_name(&self, path: &[Step]) -> &'static str {
        let first = &self.nodes[path[0].node];
        first.redirect.map_or(first.name, |to| self.nodes[to].name)
    }

    /// Дерево для уровня `level` строками, как их пишет эталон.
    #[cfg(test)]
    pub fn dump(&self, level: u8) -> Vec<String> {
        let mut out = Vec::new();
        for node in self.usable(0, level) {
            self.dump_node(node, self.nodes[node].name.to_string(), level, &mut out);
        }
        out
    }

    #[cfg(test)]
    fn dump_node(&self, index: usize, path: String, level: u8, out: &mut Vec<String>) {
        let node = &self.nodes[index];
        let kind = node.kind.as_ref().map_or("literal".into(), |kind| {
            let (name, properties) = wire(kind);
            let hex: String = properties.iter().map(|b| format!("{b:02x}")).collect();
            format!("{name}:{hex}")
        });
        let runs = if node.executable { "run" } else { "-" };
        let redirect = node.redirect.map_or("-", |to| self.nodes[to].name);
        let suggests = node.suggests.unwrap_or("-");
        let line = format!("tree\t{level}\t{path}\t{kind}\t{runs}\t{redirect}\t{suggests}");
        out.push(line);
        for child in self.usable(index, level) {
            let path = format!("{path} {}", self.nodes[child].name);
            self.dump_node(child, path, level, out);
        }
    }

    /// Строки `/help` без черты (`CommandDispatcher.getSmartUsage`).
    pub fn usage(&self, level: u8) -> Vec<String> {
        self.usage_of(0, level)
    }

    /// Строки `/help <команда>`: продолжения того места, докуда разобралась строка. `None`, если
    /// она не разобралась совсем.
    pub fn help(&self, command: &str, level: u8, context: &Context) -> Option<Vec<String>> {
        let walk = self.walk(0, &Reader::new(command), &[], level, context);
        // после перехода подсказывается сам переход, а не его цель
        let node = walk
            .path
            .iter()
            .map(|s| s.node)
            .find(|&n| self.nodes[n].redirect.is_some())
            .or_else(|| walk.path.last().map(|s| s.node))?;
        Some(
            self.usage_of(node, level)
                .into_iter()
                .map(|line| format!("{command} {line}"))
                .collect(),
        )
    }

    fn usage_of(&self, node: usize, level: u8) -> Vec<String> {
        let optional = self.nodes[node].executable;
        self.usable(node, level)
            .map(|c| self.smart(c, level, optional, false))
            .collect()
    }

    fn smart(&self, index: usize, level: u8, optional: bool, deep: bool) -> String {
        let node = &self.nodes[index];
        let own = if optional {
            format!("[{}]", node.usage_text())
        } else {
            node.usage_text()
        };
        if deep {
            return own;
        }
        if let Some(to) = node.redirect {
            return match to {
                0 => format!("{own} ..."),
                _ => format!("{own} -> {}", self.nodes[to].usage_text()),
            };
        }
        let child_optional = node.executable;
        let (open, close) = if child_optional {
            ('[', ']')
        } else {
            ('(', ')')
        };
        let children: Vec<usize> = self.usable(index, level).collect();
        if let [child] = children[..] {
            let usage = self.smart(child, level, child_optional, child_optional);
            return format!("{own} {usage}");
        }
        let mut distinct: Vec<String> = Vec::new();
        for &child in &children {
            let usage = self.smart(child, level, child_optional, true);
            if !distinct.contains(&usage) {
                distinct.push(usage);
            }
        }
        match distinct.as_slice() {
            [] => own,
            [one] if child_optional => format!("{own} [{one}]"),
            [one] => format!("{own} {one}"),
            _ => {
                let names: Vec<String> = children
                    .iter()
                    .map(|&c| self.nodes[c].usage_text())
                    .collect();
                format!("{own} {open}{}{close}", names.join("|"))
            }
        }
    }
}

/// Имя разборщика довода в реестре и его настройки, как они идут в пакете.
fn wire(kind: &Kind) -> (&'static str, Vec<u8>) {
    let mut w = Writer::default();
    let name = match kind {
        Kind::Greedy => {
            // `StringType.GREEDY_PHRASE`
            w.varint(2);
            "brigadier:string"
        }
        Kind::Phrase => {
            // `StringType.QUOTABLE_PHRASE`
            w.varint(1);
            "brigadier:string"
        }
        Kind::IntRange => "minecraft:int_range",
        &Kind::Double { min, max } => {
            let (low, high) = (min != -f64::MAX, max != f64::MAX);
            w.u8(u8::from(low) | u8::from(high) << 1);
            if low {
                w.f64(min);
            }
            if high {
                w.f64(max);
            }
            "brigadier:double"
        }
        Kind::Word => {
            // `StringType.SINGLE_WORD`
            w.varint(0);
            "brigadier:string"
        }
        Kind::Message => "minecraft:message",
        &Kind::Entity { single, players } => {
            w.u8(u8::from(single) | u8::from(players) << 1);
            "minecraft:entity"
        }
        Kind::GameProfile => "minecraft:game_profile",
        Kind::ItemStack => "minecraft:item_stack",
        Kind::ItemPredicate => "minecraft:item_predicate",
        &Kind::Time { min } => {
            w.i32(min);
            "minecraft:time"
        }
        &Kind::Float { min, max } => {
            let (low, high) = (min != -f32::MAX, max != f32::MAX);
            w.u8(u8::from(low) | u8::from(high) << 1);
            if low {
                w.f32(min);
            }
            if high {
                w.f32(max);
            }
            "brigadier:float"
        }
        Kind::Resource { registry } => {
            w.string(registry);
            "minecraft:resource"
        }
        Kind::ResourceKey { registry } => {
            w.string(registry);
            "minecraft:resource_key"
        }
        Kind::ResourceOrTag { registry } => {
            w.string(registry);
            "minecraft:resource_or_tag"
        }
        Kind::ResourceOrTagKey { registry } => {
            w.string(registry);
            "minecraft:resource_or_tag_key"
        }
        Kind::Dimension => "minecraft:dimension",
        &Kind::ScoreHolder { multiple } => {
            w.u8(u8::from(multiple));
            "minecraft:score_holder"
        }
        Kind::Objective => "minecraft:objective",
        Kind::Criteria => "minecraft:objective_criteria",
        Kind::Operation => "minecraft:operation",
        Kind::Slot => "minecraft:scoreboard_slot",
        Kind::Team => "minecraft:team",
        Kind::TeamColor => "minecraft:team_color",
        Kind::HexColor => "minecraft:hex_color",
        Kind::Style => "minecraft:style",
        Kind::Location => "minecraft:resource_location",
        Kind::Vec3 | Kind::Offset => "minecraft:vec3",
        Kind::Particle => "minecraft:particle",
        Kind::ItemSlot => "minecraft:item_slot",
        Kind::LootModifier => "minecraft:loot_modifier",
        Kind::LootTable => "minecraft:loot_table",
        Kind::Vec2 => "minecraft:vec2",
        Kind::ColumnPos => "minecraft:column_pos",
        Kind::BlockPos => "minecraft:block_pos",
        Kind::Rotation => "minecraft:rotation",
        Kind::Anchor => "minecraft:entity_anchor",
        Kind::Nbt => "minecraft:nbt_compound_tag",
        Kind::NbtTag => "minecraft:nbt_tag",
        Kind::NbtPath => "minecraft:nbt_path",
        Kind::Swizzle => "minecraft:swizzle",
        Kind::Heightmap => "minecraft:heightmap",
        Kind::Slots => "minecraft:item_slots",
        Kind::FloatRange => "minecraft:float_range",
        Kind::LootPredicate => "minecraft:loot_predicate",
        Kind::Function => "minecraft:function",
        Kind::Component => "minecraft:component",
        Kind::BlockState => "minecraft:block_state",
        Kind::BlockPredicate => "minecraft:block_predicate",
        Kind::GameMode => "minecraft:gamemode",
        Kind::Bool => "brigadier:bool",
        &Kind::Int { min, max } => {
            let (low, high) = (min != i32::MIN, max != i32::MAX);
            w.u8(u8::from(low) | u8::from(high) << 1);
            if low {
                w.i32(min);
            }
            if high {
                w.i32(max);
            }
            "brigadier:integer"
        }
    };
    (name, w.into_vec())
}

/// Все имена разборщиков, которые встречаются в дереве.
pub const PARSERS: [&str; 50] = [
    "minecraft:hex_color",
    "minecraft:loot_table",
    "minecraft:item_slot",
    "minecraft:loot_modifier",
    "minecraft:particle",
    "minecraft:resource_key",
    "minecraft:nbt_tag",
    "minecraft:nbt_path",
    "minecraft:swizzle",
    "minecraft:heightmap",
    "minecraft:item_slots",
    "minecraft:float_range",
    "minecraft:loot_predicate",
    "minecraft:function",
    "minecraft:score_holder",
    "minecraft:objective",
    "minecraft:objective_criteria",
    "minecraft:operation",
    "minecraft:scoreboard_slot",
    "minecraft:team",
    "minecraft:team_color",
    "minecraft:style",
    "minecraft:dimension",
    "minecraft:resource_or_tag",
    "minecraft:resource_or_tag_key",
    "minecraft:vec2",
    "minecraft:column_pos",
    "brigadier:double",
    "minecraft:int_range",
    "minecraft:component",
    "brigadier:string",
    "brigadier:float",
    "minecraft:message",
    "minecraft:entity",
    "minecraft:game_profile",
    "minecraft:time",
    "minecraft:resource",
    "minecraft:resource_location",
    "minecraft:vec3",
    "minecraft:block_pos",
    "minecraft:rotation",
    "minecraft:entity_anchor",
    "minecraft:block_state",
    "minecraft:block_predicate",
    "minecraft:item_stack",
    "minecraft:item_predicate",
    "minecraft:gamemode",
    "brigadier:bool",
    "brigadier:integer",
    "minecraft:nbt_compound_tag",
];
