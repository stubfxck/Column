use crate::fireworks::{Explosion, Fireworks};
use super::*;
use crate::brewing::Stand;
use crate::campfire::Campfire;
use crate::furnace::Furnace;
use crate::language::Language;
use crate::menu::{Cut, Drag, Input, Layout, Menu, Weave};

struct Vanilla {
    items: Items,
    loot: Loot,
    recipes: Recipes,
    registries: Registries,
    language: Language,
}

impl Vanilla {
    fn load() -> Option<Self> {
        let data = DataDir::vanilla()?;
        let registries = Registries::load(&data).unwrap();
        let items = Items::load(&data, &registries).unwrap();
        let loot = Loot::load(&data, &registries, &items).unwrap();
        let recipes = Recipes::load(&data, &items, &registries).unwrap();
        let language = Language::load(&data);
        Some(Self {
            language,
            items,
            loot,
            recipes,
            registries,
        })
    }

    fn kind(&self, name: &str) -> i32 {
        self.registries.id("data_component_type", name).unwrap()
    }

    /// `-` или `имя,число[,отличия]` как в эталоне.
    fn stack(&self, text: &str) -> Option<Stack> {
        if text == "-" {
            return None;
        }
        let mut parts = text.split(',');
        let item = self.items.id(&full_id(parts.next()?)).unwrap();
        let mut stack = Stack::new(item, parts.next()?.parse().unwrap());
        let mut enchantments = Vec::new();
        let mut kept = Vec::new();
        let mut effects = Vec::new();
        for extra in parts {
            let (mark, value) = extra.split_at(1);
            match mark {
                "d" => self.items.set_damage(&mut stack, value.parse().unwrap()),
                "x" => self.items.set_explosion(&mut stack, &explosion(value)),
                "f" => {
                    let (flight, stars) = value.split_once(':').unwrap();
                    let stars = stars.split(';').filter(|s| !s.is_empty());
                    let fireworks = Fireworks {
                        flight: flight.parse().unwrap(),
                        explosions: stars.map(explosion).collect(),
                    };
                    self.items.set_fireworks(&mut stack, &fireworks);
                }
                "c" => {
                    let color: i32 = value.parse().unwrap();
                    set_component(
                        &mut stack,
                        self.kind("minecraft:dyed_color"),
                        "minecraft:dyed_color",
                        color.to_be_bytes().to_vec(),
                        Tag::Int(color),
                    );
                }
                "n" => {
                    let name = value.replace('~', " ");
                    let name = if name.is_empty() { "a" } else { &name };
                    self.items.set_custom_name(&mut stack, Some(name));
                }
                "r" => self
                    .items
                    .set_repair_cost(&mut stack, value.parse().unwrap()),
                "k" => {
                    let (name, level) = value.split_once(':').unwrap();
                    kept.push((full_id(name), level.parse::<i32>().unwrap()));
                }
                "s" => {
                    let (name, ticks) = value.split_once(':').unwrap();
                    effects.push((full_id(name), ticks.parse::<i32>().unwrap()));
                }
                "e" => {
                    let (name, level) = value.split_once(':').unwrap();
                    enchantments.push((full_id(name), level.parse::<i32>().unwrap()));
                }
                "b" => {
                    for layer in value.split(';') {
                        let (pattern, color) = layer.split_once(':').unwrap();
                        let pattern = self.registries.id("banner_pattern", &full_id(pattern));
                        let added =
                            self.items
                                .add_banner_layer(&mut stack, pattern.unwrap(), color);
                        added.unwrap();
                    }
                }
                "p" => {
                    let name = full_id(value);
                    let mut wire = Writer::new();
                    wire.bool(true);
                    wire.varint(self.registries.id("potion", &name).unwrap());
                    wire.bool(false);
                    wire.varint(0);
                    wire.bool(false);
                    set_component(
                        &mut stack,
                        self.kind("minecraft:potion_contents"),
                        "minecraft:potion_contents",
                        wire.into_vec(),
                        Tag::Compound(vec![("potion".to_string(), Tag::String(name))]),
                    );
                }
                "t" => {
                    let (material, pattern) = value.split_once(':').unwrap();
                    let (material, pattern) = (full_id(material), full_id(pattern));
                    let mut wire = Writer::new();
                    wire.varint(self.registries.id("trim_material", &material).unwrap() + 1);
                    wire.varint(self.registries.id("trim_pattern", &pattern).unwrap() + 1);
                    set_component(
                        &mut stack,
                        self.kind("minecraft:trim"),
                        "minecraft:trim",
                        wire.into_vec(),
                        Tag::Compound(vec![
                            ("material".to_string(), Tag::String(material)),
                            ("pattern".to_string(), Tag::String(pattern)),
                        ]),
                    );
                }
                _ => panic!("отличие {extra}"),
            }
        }
        if !effects.is_empty() {
            let mut wire = Writer::new();
            wire.varint(effects.len() as i32);
            for (name, ticks) in effects {
                wire.varint(self.registries.id("mob_effect", &name).unwrap());
                wire.varint(ticks);
            }
            set_component(
                &mut stack,
                self.kind("minecraft:suspicious_stew_effects"),
                "minecraft:suspicious_stew_effects",
                wire.into_vec(),
                Tag::List(Vec::new()),
            );
        }
        let lists = [
            ("minecraft:enchantments", enchantments),
            ("minecraft:stored_enchantments", kept),
        ];
        for (component, list) in lists {
            if list.is_empty() {
                continue;
            }
            let mut wire = Writer::new();
            wire.varint(list.len() as i32);
            let mut saved = Vec::new();
            for (name, level) in list {
                wire.varint(self.registries.id("enchantment", &name).unwrap());
                wire.varint(level);
                saved.push((name, Tag::Int(level)));
            }
            set_component(
                &mut stack,
                self.kind(component),
                component,
                wire.into_vec(),
                Tag::Compound(saved),
            );
        }
        Some(stack)
    }

    fn name_of(&self, registry: &str, id: i32) -> String {
        let found = self.registries.entries(registry).find(|e| e.1 == id);
        found
            .unwrap()
            .0
            .trim_start_matches("minecraft:")
            .to_string()
    }

    fn text(&self, stack: Option<&Stack>) -> String {
        let Some(stack) = stack else {
            return "-".into();
        };
        let mut extra = Vec::new();
        for (kind, value) in &stack.components.added {
            let mut r = Reader::new(value);
            let mut number = || r.varint().unwrap();
            match self.name_of("data_component_type", *kind).as_str() {
                "damage" => extra.push(format!("d{}", number())),
                "firework_explosion" => {
                    let burst = Explosion::read(&mut Reader::new(value)).unwrap();
                    extra.push(format!("x{}", written(&burst)));
                }
                "fireworks" => {
                    let fireworks = Fireworks::read(&mut Reader::new(value)).unwrap();
                    let stars: Vec<String> = fireworks.explosions.iter().map(written).collect();
                    extra.push(format!("f{}:{}", fireworks.flight, stars.join(";")));
                }
                "dyed_color" => {
                    let color = i32::from_be_bytes(value.as_slice().try_into().unwrap());
                    extra.push(format!("c{color}"));
                }
                "custom_name" => {
                    let name = self.items.custom_name(stack);
                    let name = name.as_ref().and_then(Tag::as_str).unwrap_or("?");
                    let name = if name == "a" { "" } else { name };
                    extra.push(format!("n{}", name.replace(' ', "~")));
                }
                "repair_cost" => extra.push(format!("r{}", number())),
                "trim" => {
                    let material = self.name_of("trim_material", number() - 1);
                    let pattern = self.name_of("trim_pattern", number() - 1);
                    extra.push(format!("t{material}:{pattern}"));
                }
                kind @ ("enchantments" | "stored_enchantments") => {
                    let mark = if kind == "enchantments" { 'e' } else { 'k' };
                    for _ in 0..number() {
                        let name = self.name_of("enchantment", number());
                        extra.push(format!("{mark}{name}:{}", number()));
                    }
                }
                "banner_patterns" => {
                    let layers: Vec<String> = (0..number())
                        .map(|_| {
                            let pattern = self.name_of("banner_pattern", number() - 1);
                            format!("{pattern}:{}", crate::block_data::DYES[number() as usize])
                        })
                        .collect();
                    extra.push(format!("b{}", layers.join(";")));
                }
                "potion_contents" => {
                    // только одно зелье: цвета, эффектов и имени в эталонах нет
                    let mut r = Reader::new(value);
                    assert!(r.bool().unwrap());
                    let name = self.name_of("potion", r.varint().unwrap());
                    assert_eq!(r.take(r.remaining()).unwrap(), [0, 0, 0]);
                    extra.push(format!("p{name}"));
                }
                "suspicious_stew_effects" => {
                    for _ in 0..number() {
                        let name = self.name_of("mob_effect", number());
                        extra.push(format!("s{name}:{}", number()));
                    }
                }
                other => extra.push(format!("?{other}")),
            }
        }
        for &kind in &stack.components.removed {
            extra.push(format!("!{}", self.name_of("data_component_type", kind)));
        }
        extra.sort();
        let mut text = format!(
            "{},{}",
            self.items.name(stack.item).trim_start_matches("minecraft:"),
            stack.count
        );
        for part in extra {
            text.push(',');
            text.push_str(&part);
        }
        text
    }

    fn cell<'a>(&self, entry: &'a str) -> (usize, &'a str) {
        let (at, value) = entry.split_once('=').unwrap();
        (at.parse().unwrap(), value)
    }
}

/// `форма.цвета.угасание.след.мерцание`, цвета через плюс.
fn explosion(text: &str) -> Explosion {
    let parts: Vec<&str> = text.split('.').collect();
    let colors = |list: &str| {
        let list = list.split('+').filter(|c| !c.is_empty());
        list.map(|c| c.parse().unwrap()).collect()
    };
    Explosion {
        shape: parts[0].parse().unwrap(),
        colors: colors(parts[1]),
        fade: colors(parts[2]),
        trail: parts[3] == "1",
        twinkle: parts[4] == "1",
    }
}

fn written(burst: &Explosion) -> String {
    let colors = |list: &[i32]| {
        let list: Vec<String> = list.iter().map(i32::to_string).collect();
        list.join("+")
    };
    format!(
        "{}.{}.{}.{}.{}",
        burst.shape,
        colors(&burst.colors),
        colors(&burst.fade),
        u8::from(burst.trail),
        u8::from(burst.twinkle)
    )
}

#[test]
fn grids_match_vanilla() {
    let Some(game) = Vanilla::load() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let golden = include_str!("../../tests/golden/crafting.txt");
    let mut failures = Vec::new();
    for line in golden.lines() {
        // `ширина | клетка=стопка ... | итог | остатки`
        let parts: Vec<&str> = line.split(" |").collect();
        let [width, cells, result, rest] = parts[..] else {
            panic!("строка эталона: {line}");
        };
        let width: usize = width.parse().unwrap();
        let mut grid = vec![None; width * width];
        for entry in cells.split_whitespace() {
            let (at, value) = game.cell(entry);
            grid[at] = game.stack(value);
        }
        let made = game.recipes.craft(&grid, width, &game.items, &game.loot);
        let got = game.text(made.as_ref());
        let left: Vec<String> = grid
            .iter()
            .enumerate()
            .filter_map(|(at, stack)| {
                let rest = game.recipes.remainder(stack.as_ref()?.item)?;
                made.as_ref()?;
                Some(format!("{at}={}", game.text(Some(&rest))))
            })
            .collect();
        let want_left: Vec<&str> = rest.split_whitespace().collect();
        if got != result.trim() || left != want_left {
            failures.push(format!("{line}\n  сервер: {got} {left:?}"));
        }
    }
    assert!(
        failures.is_empty(),
        "расхождений {}:\n{}",
        failures.len(),
        failures[..failures.len().min(8)].join("\n")
    );
}

#[test]
fn crafting_clicks_match_vanilla() {
    let Some(game) = Vanilla::load() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let golden = include_str!("../../tests/golden/craft_menus.txt");
    let rules = Rulebook {
        items: &game.items,
        loot: &game.loot,
        recipes: &game.recipes,
        shulker: false,
        language: &game.language,
        field: None,
        levels: 0,
        atlas: None,
        unlocked: None,
    };
    let mut failures = Vec::new();
    for line in golden.lines() {
        // `случай инвентарь творчество ячейка | слоты o= c= | щелчок кнопка тип: изменения ; ...`
        let parts: Vec<&str> = line.split(" |").collect();
        let [head, start, clicks] = parts[..] else {
            panic!("строка эталона: {line}");
        };
        let head: Vec<usize> = head.split(' ').map(|s| s.parse().unwrap()).collect();
        let [case, own, creative, selected] = head[..] else {
            panic!("строка эталона: {line}");
        };
        let layout = if own == 1 {
            Layout::Inventory
        } else {
            Layout::Table
        };
        let mut slots = vec![None; 46];
        let (mut offhand, mut carried) = (None, None);
        // состояние строками: так с ним и сравнивается эталон
        let mut want = vec!["-".to_string(); 46];
        let (mut want_offhand, mut want_carried) = ("-".to_string(), "-".to_string());
        for entry in start.split_whitespace() {
            let (key, value) = entry.split_once('=').unwrap();
            match key {
                "o" => (offhand, want_offhand) = (game.stack(value), value.to_string()),
                "c" => (carried, want_carried) = (game.stack(value), value.to_string()),
                _ => {
                    let at: usize = key.parse().unwrap();
                    (slots[at], want[at]) = (game.stack(value), value.to_string());
                }
            }
        }
        let mut drag = Drag::default();
        for (step, click) in clicks.split(" ;").filter(|s| !s.is_empty()).enumerate() {
            let (what, changes) = click.split_once(':').unwrap();
            let what: Vec<i32> = what.trim().split(' ').map(|s| s.parse().unwrap()).collect();
            let mut menu = Menu {
                market: None,
                slots: &mut slots,
                layout,
                offhand: &mut offhand,
                carried: &mut carried,
                drag: &mut drag,
                selected,
                creative: creative == 1,
                rules: &rules,
                dropped: Vec::new(),
                crafted: false,
                made: Vec::new(),
            };
            menu.click(what[0], what[1], Input::from_id(what[2]).unwrap());
            let dropped: Vec<String> = menu.dropped.iter().map(|s| game.text(Some(s))).collect();
            let mut want_dropped = Vec::new();
            for entry in changes.split_whitespace() {
                let (key, value) = entry.split_once('=').unwrap();
                match key {
                    "o" => want_offhand = value.to_string(),
                    "c" => want_carried = value.to_string(),
                    "d" => want_dropped.push(value.to_string()),
                    _ => want[key.parse::<usize>().unwrap()] = value.to_string(),
                }
            }
            let got: Vec<String> = slots.iter().map(|s| game.text(s.as_ref())).collect();
            let got_offhand = game.text(offhand.as_ref());
            let got_carried = game.text(carried.as_ref());
            if got != want
                || got_carried != want_carried
                || layout == Layout::Table && got_offhand != want_offhand
                || dropped != want_dropped
            {
                let diff: Vec<String> = (0..46)
                    .filter(|&i| got[i] != want[i])
                    .map(|i| format!("  слот {i}: ваниль {}, сервер {}", want[i], got[i]))
                    .collect();
                failures.push(format!(
                    "случай {case} инвентарь {own} творчество {creative} щелчок {step} \
                     {what:?}\n{}\n  рука {want_carried} / {got_carried}, выброшено \
                     {want_dropped:?} / {dropped:?}",
                    diff.join("\n")
                ));
                break;
            }
        }
    }
    assert!(
        failures.is_empty(),
        "расхождений {}:\n{}",
        failures.len(),
        failures[..failures.len().min(8)].join("\n")
    );
}

#[derive(Clone, Copy, PartialEq)]
enum Station {
    Cutter,
    Smithing,
    Grindstone,
    Anvil,
    Loom,
    Brewing,
}

impl Station {
    fn golden(self) -> &'static str {
        match self {
            Self::Cutter => include_str!("../../tests/golden/stonecutter_menus.txt"),
            Self::Smithing => include_str!("../../tests/golden/smithing_menus.txt"),
            Self::Grindstone => include_str!("../../tests/golden/grindstone_menus.txt"),
            Self::Anvil => include_str!("../../tests/golden/anvil_menus.txt"),
            Self::Loom => include_str!("../../tests/golden/loom_menus.txt"),
            Self::Brewing => include_str!("../../tests/golden/brewing_menus.txt"),
        }
    }

    fn size(self) -> usize {
        match self {
            Self::Cutter => 38,
            Self::Smithing | Self::Loom => 40,
            Self::Grindstone | Self::Anvil => 39,
            Self::Brewing => 41,
        }
    }
}

/// Стойка в виде эталона: слоты, время, топливо.
fn stand_slots(game: &Vanilla, stand: &Stand) -> String {
    let mut out: Vec<String> = stand.items.iter().map(|s| game.text(s.as_ref())).collect();
    out.push(stand.time.to_string());
    out.push(stand.fuel.to_string());
    out.join(" ")
}

#[test]
fn brewing_ticks_match_vanilla() {
    let Some(game) = Vanilla::load() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let golden = include_str!("../../tests/golden/brewing_ticks.txt");
    let mut failures = Vec::new();
    for (case, line) in golden.lines().enumerate() {
        // `слоты время топливо | действие : состояние ; ...`
        let (start, steps) = line.split_once(" |").unwrap();
        let fields: Vec<&str> = start.split_whitespace().collect();
        let mut stand = Stand::default();
        for slot in 0..5 {
            stand.items[slot] = game.stack(fields[slot]);
        }
        stand.time = fields[5].parse().unwrap();
        stand.fuel = fields[6].parse().unwrap();
        if stand.time > 0 {
            stand.brewing = stand.items[3].as_ref().map(|s| s.item);
        }
        // вид блока меняется только тиком
        let mut shown = [false; 3];
        for (step, entry) in steps.split(" ;").filter(|s| !s.is_empty()).enumerate() {
            let (action, want) = entry.split_once(" : ").unwrap();
            let action: Vec<&str> = action.split_whitespace().collect();
            let (mut events, mut dropped) = (0, Vec::new());
            match action[..] {
                ["t", ticks] => {
                    for _ in 0..ticks.parse::<u32>().unwrap() {
                        let remainder = |item| game.recipes.remainder(item);
                        let ticked = stand.tick(&game.items, &game.recipes.brewing, remainder);
                        events += i32::from(ticked.brewed);
                        dropped.extend(ticked.dropped);
                        shown = stand.bottles();
                    }
                }
                ["s", slot, stack] => {
                    stand.items[slot.parse::<usize>().unwrap()] = game.stack(stack);
                }
                _ => panic!("действие {action:?}"),
            }
            let bits: String = shown.iter().map(|&b| if b { '1' } else { '0' }).collect();
            let mut got = format!("{} {bits} {events}", stand_slots(&game, &stand));
            for stack in &dropped {
                got.push(' ');
                got.push_str(&game.text(Some(stack)));
            }
            if got != want.trim() {
                failures.push(format!(
                    "случай {case} |{start} шаг {step} {action:?}\n  ваниль {want}\n  сервер {got}"
                ));
                break;
            }
        }
    }
    assert!(
        failures.is_empty(),
        "расхождений {}:\n{}",
        failures.len(),
        failures[..failures.len().min(8)].join("\n")
    );
}

#[test]
fn station_clicks_match_vanilla() {
    let Some(game) = Vanilla::load() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let mut failures = Vec::new();
    let stations = [
        Station::Cutter,
        Station::Smithing,
        Station::Grindstone,
        Station::Anvil,
        Station::Loom,
        Station::Brewing,
    ];
    for station in stations {
        for line in station.golden().lines() {
            replay_station(&game, station, line, &mut failures);
        }
    }
    assert!(
        failures.is_empty(),
        "расхождений {}:\n{}",
        failures.len(),
        failures[..failures.len().min(8)].join("\n")
    );
}

fn station_rules<'a>(game: &'a Vanilla, field: Option<&'a str>, levels: i32) -> Rulebook<'a> {
    Rulebook {
        items: &game.items,
        loot: &game.loot,
        recipes: &game.recipes,
        shulker: false,
        language: &game.language,
        field,
        levels,
        atlas: None,
        unlocked: None,
    }
}

fn replay_station(game: &Vanilla, station: Station, line: &str, failures: &mut Vec<String>) {
    // `случай творчество ячейка полоска [уровни] | слоты o= c= | щелчок кнопка тип: изменения ; ...`
    let parts: Vec<&str> = line.split(" |").collect();
    let [head, start, clicks] = parts[..] else {
        panic!("строка эталона: {line}");
    };
    let head: Vec<i32> = head.split(' ').map(|s| s.parse().unwrap()).collect();
    let [case, creative, selected, mut number] = head[..4] else {
        panic!("строка эталона: {line}");
    };
    let creative = creative == 1;
    let mut levels = head.get(4).copied().unwrap_or(0);
    let mut want_levels = levels;
    let size = station.size();
    let mut slots = vec![None; size];
    let (mut offhand, mut carried) = (None, None);
    let mut want = vec!["-".to_string(); size];
    let (mut want_offhand, mut want_carried) = ("-".to_string(), "-".to_string());
    for entry in start.split_whitespace() {
        let (key, value) = entry.split_once('=').unwrap();
        match key {
            "o" => (offhand, want_offhand) = (game.stack(value), value.to_string()),
            "c" => (carried, want_carried) = (game.stack(value), value.to_string()),
            _ => {
                let at: usize = key.parse().unwrap();
                (slots[at], want[at]) = (game.stack(value), value.to_string());
            }
        }
    }
    let mut field: Option<String> = None;
    let mut layout = match station {
        Station::Smithing => Layout::Smithing,
        Station::Brewing => Layout::Brewing,
        Station::Cutter => Layout::Stonecutter(Cut {
            item: slots[0].as_ref().map(|s: &Stack| s.item),
            selected: number,
        }),
        Station::Grindstone => {
            let made = station_rules(game, None, 0).grind(slots[0].as_ref(), slots[1].as_ref());
            if game.text(made.as_ref()) != want[2] {
                failures.push(format!(
                    "точило {case}: начальный итог ваниль {}, сервер {}",
                    want[2],
                    game.text(made.as_ref())
                ));
                return;
            }
            Layout::Grindstone
        }
        Station::Loom => {
            let both = slots[0].is_some() && slots[1].is_some();
            let item = slots[2].as_ref().map(|s: &Stack| s.item);
            Layout::Loom(Weave {
                selected: number,
                list: both.then_some(item),
            })
        }
        Station::Anvil => {
            let (made, forge) = station_rules(game, None, levels).forge(&slots[..2], creative);
            if game.text(made.as_ref()) != want[2] || forge.cost != number {
                failures.push(format!(
                    "наковальня {case}: слоты {} + {}, ваниль {} за {number}, сервер {} за {}",
                    want[0],
                    want[1],
                    want[2],
                    game.text(made.as_ref()),
                    forge.cost
                ));
                return;
            }
            Layout::Anvil(forge)
        }
    };
    let mut drag = Drag::default();
    for (step, click) in clicks.split(" ;").filter(|s| !s.is_empty()).enumerate() {
        let (what, changes) = click.split_once(':').unwrap();
        let what: Vec<i32> = what.trim().split(' ').map(|s| s.parse().unwrap()).collect();
        let mut typed = String::new();
        let mut want_dropped = Vec::new();
        for entry in changes.split_whitespace() {
            let (key, value) = entry.split_once('=').unwrap();
            match key {
                "o" => want_offhand = value.to_string(),
                "c" => want_carried = value.to_string(),
                "d" => want_dropped.push(value.to_string()),
                "p" => number = value.parse().unwrap(),
                "l" => want_levels = value.parse().unwrap(),
                "m" => typed = value.replace('~', " "),
                _ => want[key.parse::<usize>().unwrap()] = value.to_string(),
            }
        }
        let mut dropped = Vec::new();
        if what[2] == 10 {
            if let Some(name) = crate::stations::field_name(&typed)
                && field.as_deref() != Some(name.as_str())
            {
                field = Some(name);
                let (made, forge) =
                    station_rules(game, field.as_deref(), levels).forge(&slots[..2], creative);
                slots[2] = made;
                layout = Layout::Anvil(forge);
            }
        } else {
            let paid = match layout {
                Layout::Anvil(forge) => forge.cost,
                _ => 0,
            };
            let book = station_rules(game, field.as_deref(), levels);
            let mut menu = Menu {
                market: None,
                slots: &mut slots,
                layout,
                offhand: &mut offhand,
                carried: &mut carried,
                drag: &mut drag,
                selected: selected as usize,
                creative,
                rules: &book,
                dropped: Vec::new(),
                crafted: false,
                made: Vec::new(),
            };
            if what[2] == 9 {
                menu.button(what[1]);
            } else {
                menu.click(what[0], what[1], Input::from_id(what[2]).unwrap());
            }
            layout = menu.layout;
            dropped = menu.dropped.iter().map(|s| game.text(Some(s))).collect();
            if menu.crafted && !creative {
                levels = (levels - paid).max(0);
            }
        }
        let got: Vec<String> = slots.iter().map(|s| game.text(s.as_ref())).collect();
        let got_offhand = game.text(offhand.as_ref());
        let got_carried = game.text(carried.as_ref());
        let got_number = match layout {
            Layout::Stonecutter(cut) => cut.selected,
            Layout::Anvil(forge) => forge.cost,
            Layout::Grindstone | Layout::Brewing => 0,
            Layout::Loom(weave) => weave.selected,
            _ => {
                let full = slots[..3].iter().all(Option::is_some);
                i32::from(full && slots[3].is_none())
            }
        };
        if got != want
            || got_carried != want_carried
            || got_offhand != want_offhand
            || got_number != number
            || levels != want_levels
            || dropped != want_dropped
        {
            let diff: Vec<String> = (0..size)
                .filter(|&i| got[i] != want[i])
                .map(|i| format!("  слот {i}: ваниль {}, сервер {}", want[i], got[i]))
                .collect();
            let name = station.golden().len();
            failures.push(format!(
                "эталон {name}, случай {case}, щелчок {step} {what:?} {typed:?}:\n{}\n  курсор \
                 {want_carried} / {got_carried}, полоска {number} / {got_number}, \
                 уровни {want_levels} / {levels}, выброшено {want_dropped:?} / {dropped:?}",
                diff.join("\n")
            ));
            return;
        }
    }
}

/// Слоты и счетчики печи строкой эталона.
fn furnace_state(game: &Vanilla, furnace: &Furnace, lit: bool) -> String {
    let mut out: Vec<String> = furnace
        .items
        .iter()
        .map(|s| game.text(s.as_ref()))
        .collect();
    out.extend(
        [
            furnace.cooking,
            furnace.total,
            furnace.lit,
            furnace.lit_total,
        ]
        .map(|n| n.to_string()),
    );
    out.push(i32::from(lit).to_string());
    let mut used: Vec<String> = furnace
        .used
        .iter()
        .map(|(name, count)| format!("{}:{count}", name.trim_start_matches("minecraft:")))
        .collect();
    used.sort();
    out.extend(used);
    out.join(" ")
}

#[test]
fn campfire_ticks_match_vanilla() {
    let Some(game) = Vanilla::load() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let golden = include_str!("../../tests/golden/campfire_ticks.txt");
    let mut failures = Vec::new();
    for line in golden.lines() {
        // `действие : четыре места, их счетчики и упавшее ; ...`
        let mut fire = Campfire::default();
        for (step, entry) in line.split(" ;").filter(|s| !s.is_empty()).enumerate() {
            let (action, want) = entry.split_once(" : ").unwrap();
            let action: Vec<&str> = action.split_whitespace().collect();
            let mut dropped = Vec::new();
            match action[..] {
                ["p", stack] => {
                    fire.place(&game.stack(stack).unwrap(), &game.recipes);
                }
                ["t", lit, ticks] => {
                    for _ in 0..ticks.parse::<u32>().unwrap() {
                        dropped.extend(fire.tick(lit == "1", &game.recipes));
                    }
                }
                _ => panic!("действие {action:?}"),
            }
            let items = fire.items.iter().map(|s| game.text(s.as_ref()));
            let numbers = fire.progress.iter().chain(&fire.total).map(i32::to_string);
            let dropped = dropped.iter().map(|s| game.text(Some(s)));
            let got: Vec<String> = items.chain(numbers).chain(dropped).collect();
            if got.join(" ") != want.trim() {
                failures.push(format!(
                    "шаг {step} {action:?}\n  ваниль {want}\n  сервер {}\n  {line}",
                    got.join(" ")
                ));
                break;
            }
            // записанное в данные блока читается тем же
            let saved = fire.store(&game.items, None);
            assert_eq!(Campfire::load(&game.items, Some(&saved)), fire, "{line}");
        }
    }
    assert!(
        failures.is_empty(),
        "расхождений {}:\n{}",
        failures.len(),
        failures.into_iter().take(5).collect::<Vec<_>>().join("\n")
    );
}

#[test]
fn furnace_ticks_match_vanilla() {
    let Some(game) = Vanilla::load() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let golden = include_str!("../../tests/golden/furnace_ticks.txt");
    let mut failures = Vec::new();
    for line in golden.lines() {
        // `печь | состояние | действие : состояние ; ...`
        let parts: Vec<&str> = line.split(" |").collect();
        let [kind, start, steps] = parts[..] else {
            panic!("строка эталона: {line}");
        };
        let mut furnace = Furnace::new(Cooker::ALL[kind.parse::<usize>().unwrap()]);
        let fields: Vec<&str> = start.split_whitespace().collect();
        for slot in 0..3 {
            furnace.items[slot] = game.stack(fields[slot]);
        }
        let number = |i: usize| fields[i].parse::<i32>().unwrap();
        (furnace.cooking, furnace.total) = (number(3), number(4));
        (furnace.lit, furnace.lit_total) = (number(5), number(6));
        let mut lit = number(7) == 1;
        for (step, entry) in steps.split(" ;").filter(|s| !s.is_empty()).enumerate() {
            let (action, want) = entry.split_once(" : ").unwrap();
            let action: Vec<&str> = action.split_whitespace().collect();
            match action[..] {
                ["t", ticks] => {
                    for _ in 0..ticks.parse::<u32>().unwrap() {
                        let before = furnace.lit > 0;
                        furnace.tick(&game.recipes, &game.items);
                        if before != (furnace.lit > 0) {
                            lit = !before;
                        }
                    }
                }
                ["s", slot, stack] => furnace.set(
                    slot.parse().unwrap(),
                    game.stack(stack),
                    &game.recipes,
                    &game.items,
                ),
                _ => panic!("действие {action:?}"),
            }
            let got = furnace_state(&game, &furnace, lit);
            if got != want.trim() {
                failures.push(format!(
                    "{kind} |{start} шаг {step} {action:?}\n  ваниль {want}\n  сервер {got}"
                ));
                break;
            }
        }
    }
    assert!(
        failures.is_empty(),
        "расхождений {}:\n{}",
        failures.len(),
        failures[..failures.len().min(8)].join("\n")
    );
}

#[test]
fn furnace_clicks_match_vanilla() {
    let Some(game) = Vanilla::load() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let golden = include_str!("../../tests/golden/furnace_menus.txt");
    let rules = Rulebook {
        items: &game.items,
        loot: &game.loot,
        recipes: &game.recipes,
        shulker: false,
        language: &game.language,
        field: None,
        levels: 0,
        atlas: None,
        unlocked: None,
    };
    let mut failures = Vec::new();
    for line in golden.lines() {
        // `случай печь творчество ячейка время/всего | слоты o= c= | щелчок кнопка тип: изменения ; ...`
        let parts: Vec<&str> = line.split(" |").collect();
        let [head, start, clicks] = parts[..] else {
            panic!("строка эталона: {line}");
        };
        let head: Vec<&str> = head.split(' ').collect();
        let [case, kind, creative, selected, times] = head[..] else {
            panic!("строка эталона: {line}");
        };
        let mut furnace = Furnace::new(Cooker::ALL[kind.parse::<usize>().unwrap()]);
        let timers = |f: &Furnace| format!("{}/{}", f.cooking, f.total);
        let (cooking, total) = times.split_once('/').unwrap();
        (furnace.cooking, furnace.total) = (cooking.parse().unwrap(), total.parse().unwrap());
        let mut slots = vec![None; 39];
        let (mut offhand, mut carried) = (None, None);
        let mut want = vec!["-".to_string(); 39];
        let (mut want_offhand, mut want_carried) = ("-".to_string(), "-".to_string());
        for entry in start.split_whitespace() {
            let (key, value) = entry.split_once('=').unwrap();
            match key {
                "o" => (offhand, want_offhand) = (game.stack(value), value.to_string()),
                "c" => (carried, want_carried) = (game.stack(value), value.to_string()),
                _ => {
                    let at: usize = key.parse().unwrap();
                    (slots[at], want[at]) = (game.stack(value), value.to_string());
                }
            }
        }
        furnace.items.clone_from_slice(&slots[..3]);
        let mut want_times = times.to_string();
        let mut drag = Drag::default();
        for (step, click) in clicks.split(" ;").filter(|s| !s.is_empty()).enumerate() {
            let (what, changes) = click.split_once(':').unwrap();
            let what: Vec<i32> = what.trim().split(' ').map(|s| s.parse().unwrap()).collect();
            let mut menu = Menu {
                market: None,
                slots: &mut slots,
                layout: Layout::Furnace(furnace.cooker),
                offhand: &mut offhand,
                carried: &mut carried,
                drag: &mut drag,
                selected: selected.parse().unwrap(),
                creative: creative == "1",
                rules: &rules,
                dropped: Vec::new(),
                crafted: false,
                made: Vec::new(),
            };
            menu.click(what[0], what[1], Input::from_id(what[2]).unwrap());
            let dropped: Vec<String> = menu.dropped.iter().map(|s| game.text(Some(s))).collect();
            furnace.replace(&slots, &game.recipes);
            let mut want_dropped = Vec::new();
            for entry in changes.split_whitespace() {
                let (key, value) = entry.split_once('=').unwrap();
                match key {
                    "o" => want_offhand = value.to_string(),
                    "c" => want_carried = value.to_string(),
                    "d" => want_dropped.push(value.to_string()),
                    "p" => want_times = value.to_string(),
                    _ => want[key.parse::<usize>().unwrap()] = value.to_string(),
                }
            }
            let got: Vec<String> = slots.iter().map(|s| game.text(s.as_ref())).collect();
            let got_offhand = game.text(offhand.as_ref());
            let got_carried = game.text(carried.as_ref());
            if got != want
                || got_carried != want_carried
                || got_offhand != want_offhand
                || dropped != want_dropped
                || timers(&furnace) != want_times
            {
                let diff: Vec<String> = (0..39)
                    .filter(|&i| got[i] != want[i])
                    .map(|i| format!("  слот {i}: ваниль {}, сервер {}", want[i], got[i]))
                    .collect();
                failures.push(format!(
                    "случай {case} печь {kind} творчество {creative} щелчок {step} {what:?}\n{}\n  \
                     рука {want_carried} / {got_carried}, выброшено {want_dropped:?} / {dropped:?}, \
                     время {want_times} / {}",
                    diff.join("\n"),
                    timers(&furnace)
                ));
                break;
            }
        }
    }
    assert!(
        failures.is_empty(),
        "расхождений {}:\n{}",
        failures.len(),
        failures[..failures.len().min(8)].join("\n")
    );
}

/// Подписанная книга переписывается в книги с пером, копию копии уже не переписать.
#[test]
fn signed_books_are_copied_twice_at_most() {
    let Some(game) = Vanilla::load() else {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    };
    let id = |name: &str| game.items.id(name).expect("такого предмета нет");
    let quill = || Some(Stack::new(id("minecraft:writable_book"), 1));
    let mut book = Stack::new(id("minecraft:written_book"), 1);
    crate::game::books::Book {
        title: "Дневник".into(),
        author: "Victim".into(),
        generation: 0,
        pages: vec![Tag::String("Раз".into())],
    }
    .put(&game.items, &mut book);
    let copy = |book: &Stack| {
        let grid = [Some(book.clone()), quill(), quill(), None];
        game.recipes.craft(&grid, 2, &game.items, &game.loot)
    };
    let first = copy(&book).expect("оригинал не переписался");
    assert_eq!((first.item, first.count), (book.item, 2));
    assert_eq!(crate::game::books::generation(&game.items, &first), Some(1));
    assert_eq!(crate::game::books::page_count(&game.items, &first), 1);
    let second = copy(&first).expect("копия не переписалась");
    assert_eq!(crate::game::books::generation(&game.items, &second), Some(2));
    assert!(copy(&second).is_none());
}
