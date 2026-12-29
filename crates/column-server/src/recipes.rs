//! Рецепты верстака и сетки 2x2 в инвентаре (`RecipeManager` по типу `crafting`), рецепты трех
//! печей и костра, камнереза и кузнечного стола, топливо.
//!
//! Рецепты перебираются в порядке имен, как в ванили, первый подошедший дает итог. Из особых
//! рецептов есть починка сложением и покраска, остальные пока пропускаются.

mod book;

pub use book::{Book, Entry as BookEntry, Layout};

use crate::fireworks::{Explosion, Fireworks, SHAPES};
use crate::brewing::{self, Mixes};
use crate::furnace::Cooker;
use crate::game::books;
use crate::items::{Items, Stack};
use crate::language::Language;
use crate::loot::Loot;
use crate::maps::{Atlas, LOCK, SCALE};
use crate::menu::Rules;
use crate::registries::{Registries, entry_names};
use crate::stations::{Forge, Stations};
use column_protocol::clientbound::play;
use column_protocol::wire::{Reader, Writer};
use column_worldgen::data::{DataDir, full_id};
use column_worldgen::fxhash::FxHashMap;
use column_worldgen::nbt::Tag;
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::Arc;

/// `DyeColor.textureDiffuseColor` по именам красителей.
const DYE_COLORS: [(&str, u32, i32); 16] = [
    ("white", 0x00F9_FFFE, 15_790_320),
    ("orange", 0x00F9_801D, 15_435_844),
    ("magenta", 0x00C7_4EBD, 12_801_229),
    ("light_blue", 0x003A_B3DA, 6_719_955),
    ("yellow", 0x00FE_D83D, 14_602_026),
    ("lime", 0x0080_C71F, 4_312_372),
    ("pink", 0x00F3_8BAA, 14_188_952),
    ("gray", 0x0047_4F52, 4_408_131),
    ("light_gray", 0x009D_9D97, 11_250_603),
    ("cyan", 0x0016_9C9C, 2_651_799),
    ("purple", 0x0089_32B8, 8_073_150),
    ("blue", 0x003C_44AA, 2_437_522),
    ("brown", 0x0083_5432, 5_320_730),
    ("green", 0x005E_7C16, 3_887_386),
    ("red", 0x00B0_2E26, 11_743_532),
    ("black", 0x001D_1D21, 1_973_019),
];
/// Длительность эффекта подозрительного рагу, когда в данных ее нет.
const STEW_TICKS: i32 = 160;

/// Что подходит в клетку рецепта: номера предметов по возрастанию.
struct Ingredient(Vec<i32>);

impl Ingredient {
    fn test(&self, stack: &Stack) -> bool {
        self.0.binary_search(&stack.item).is_ok()
    }
}

enum Recipe {
    Shaped {
        width: usize,
        height: usize,
        cells: Vec<Option<Ingredient>>,
        result: Stack,
    },
    Shapeless {
        parts: Vec<Ingredient>,
        result: Stack,
    },
    /// Один предмет перекрашивается или переделывается, сохраняя свои компоненты.
    Transmute {
        input: Ingredient,
        material: Ingredient,
        materials: (usize, usize),
        /// Израсходованный материал прибавляется к числу предметов итога.
        add_count: bool,
        result: Stack,
    },
    /// Восемь листов вокруг карты: она же, но при взятии станет крупнее.
    MapExtending {
        map: Ingredient,
        material: Ingredient,
        result: Stack,
    },
    Dye {
        target: Ingredient,
        dye: Ingredient,
        result: Stack,
    },
    /// Две изношенные одинаковые вещи складываются в одну.
    Repair,
    /// Ракета: бумага, от одного до трех порохов и любые звездочки.
    Rocket {
        shell: Ingredient,
        fuel: Ingredient,
        star: Ingredient,
        result: Stack,
    },
    /// Звездочка: порох, красители и по желанию форма, след и мерцание.
    Star {
        /// Что какую форму дает.
        shapes: Vec<(usize, Ingredient)>,
        trail: Ingredient,
        twinkle: Ingredient,
        fuel: Ingredient,
        dye: Ingredient,
        result: Stack,
    },
    /// Цвета угасания на готовой звездочке.
    Fade {
        star: Ingredient,
        dye: Ingredient,
        result: Stack,
    },
    /// Подписанная книга переписывается в книги с пером.
    Clone {
        source: Ingredient,
        material: Ingredient,
        result: Stack,
    },
}

/// Занятая часть сетки.
struct Input<'a> {
    width: usize,
    height: usize,
    cells: Vec<Option<&'a Stack>>,
    stacks: Vec<&'a Stack>,
}

impl<'a> Input<'a> {
    fn new(grid: &'a [Option<Stack>], width: usize) -> Option<Self> {
        let used = || (0..grid.len()).filter(|&i| grid[i].is_some());
        let left = used().map(|i| i % width).min()?;
        let right = used().map(|i| i % width).max()?;
        let top = used().map(|i| i / width).min()?;
        let bottom = used().map(|i| i / width).max()?;
        let cells: Vec<Option<&Stack>> = (top..=bottom)
            .flat_map(|y| (left..=right).map(move |x| grid[y * width + x].as_ref()))
            .collect();
        Some(Self {
            width: right - left + 1,
            height: bottom - top + 1,
            stacks: cells.iter().copied().flatten().collect(),
            cells,
        })
    }
}

/// Рецепт одной из печей.
pub struct Cooking {
    /// Имя с `minecraft:`: так он записывается в отработавшие.
    pub name: String,
    input: Ingredient,
    pub result: Stack,
    pub time: i32,
    /// Опыт за один раз, дробный.
    pub experience: f32,
}

/// Рецепт камнереза.
struct Stonecut {
    name: String,
    input: Ingredient,
    result: Stack,
}

/// Что делает рецепт кузнечного стола с основой.
enum Made {
    /// Переделывает в другой предмет с теми же компонентами.
    Transform(Stack),
    /// Наносит отделку этим узором: имя и номер.
    Trim { pattern: String, id: i32 },
}

struct Smith {
    name: String,
    template: Option<Ingredient>,
    base: Ingredient,
    addition: Option<Ingredient>,
    made: Made,
}

pub struct Recipes {
    list: Vec<Recipe>,
    /// Имена рецептов сетки в порядке `list`.
    names: Vec<String>,
    /// Рецепты печей в порядке [`Cooker::ALL`].
    cooking: [Vec<Cooking>; 3],
    campfire: Vec<Cooking>,
    stonecutting: Vec<Stonecut>,
    smithing: Vec<Smith>,
    /// Материал отделки, который дает предмет: номер в реестре и имя.
    materials: FxHashMap<i32, (i32, String)>,
    trim_type: i32,
    /// Пакет с тем, что клиенту надо знать о рецептах.
    pub sync: Vec<u8>,
    /// Сколько тиков горит предмет в обычной печи.
    fuel: FxHashMap<i32, i32>,
    /// Мокрая губка в печи наполняет пустое ведро водой.
    pub wet_sponge: i32,
    pub bucket: i32,
    pub water_bucket: i32,
    /// Что остается в клетке вместо израсходованного предмета.
    remainders: Vec<(i32, i32)>,
    /// Цвет красителя по номеру предмета.
    /// Краситель, цвет ткани от него и цвет взрыва фейерверка.
    dyes: Vec<(i32, u32, i32)>,
    dyed_color_type: i32,
    post_processing_type: i32,
    enchantments_type: i32,
    /// Проклятия: номер и имя зачарования.
    curses: Vec<(i32, String)>,
    /// Что варит варочная стойка.
    pub brewing: Mixes,
    /// Записи книги рецептов; номер записи на проводе это ее место в списке.
    pub book: Vec<BookEntry>,
    /// Имена всех рецептов, и особых тоже.
    pub all: Vec<String>,
    /// Номера записей книги по имени рецепта.
    pub book_names: FxHashMap<String, Vec<i32>>,
}

/// Итог раскладывается по предметам: каждому ингредиенту свой.
fn assign(parts: &[Ingredient], stacks: &[&Stack]) -> bool {
    fn place(
        parts: &[Ingredient],
        stacks: &[&Stack],
        stack: usize,
        taken: &mut [Option<usize>],
        seen: &mut [bool],
    ) -> bool {
        for (part, ingredient) in parts.iter().enumerate() {
            if seen[part] || !ingredient.test(stacks[stack]) {
                continue;
            }
            seen[part] = true;
            let free = match taken[part] {
                None => true,
                Some(other) => place(parts, stacks, other, taken, seen),
            };
            if free {
                taken[part] = Some(stack);
                return true;
            }
        }
        false
    }
    let mut taken = vec![None; parts.len()];
    parts.len() == stacks.len()
        && (0..stacks.len())
            .all(|i| place(parts, stacks, i, &mut taken, &mut vec![false; parts.len()]))
}

fn shaped_matches(
    width: usize,
    cells: &[Option<Ingredient>],
    input: &Input,
    mirrored: bool,
) -> bool {
    cells.iter().enumerate().all(|(i, _)| {
        let (x, y) = (i % width, i / width);
        let from = if mirrored { width - 1 - x } else { x };
        match (&cells[y * width + from], input.cells[i]) {
            (None, None) => true,
            (Some(ingredient), Some(stack)) => ingredient.test(stack),
            _ => false,
        }
    })
}

/// Два цвета и больше смешиваются средним с сохранением яркости (`DyedItemColor.applyDyes`).
fn mix(current: Option<u32>, dyes: &[u32]) -> i32 {
    let (mut sum, mut brightest, mut count) = ([0i32; 3], 0, 0);
    for &color in current.iter().chain(dyes) {
        let channels = [16, 8, 0].map(|shift| (color >> shift & 0xFF) as i32);
        brightest += channels.into_iter().max().unwrap_or(0);
        for (total, channel) in sum.iter_mut().zip(channels) {
            *total += channel;
        }
        count += 1;
    }
    let average = sum.map(|total| total / count);
    let intensity = brightest as f32 / count as f32;
    let peak = average.into_iter().max().unwrap_or(0) as f32;
    let [r, g, b] = average.map(|c| (c as f32 * intensity / peak) as i32);
    r << 16 | g << 8 | b
}

/// Ставит компонент стопке и в сетевом виде, и в NBT.
fn set_component(stack: &mut Stack, kind: i32, name: &str, wire: Vec<u8>, saved: Tag) {
    let patch = &mut stack.components;
    patch.added.retain(|c| c.0 != kind);
    patch.removed.retain(|&c| c != kind);
    patch.added.push((kind, wire));
    patch.added.sort_by_key(|c| c.0);
    let mut fields = match stack.saved.as_deref() {
        Some(Tag::Compound(fields)) => fields.clone(),
        _ => Vec::new(),
    };
    fields.retain(|f| f.0 != name);
    fields.push((name.to_string(), saved));
    stack.saved = Some(Arc::new(Tag::Compound(fields)));
}

/// Новый предмет с компонентами старого (`createWithOriginalComponents`).
fn remade(result: &Stack, from: &Stack, count: i32) -> Stack {
    Stack {
        item: result.item,
        count,
        components: from.components.clone(),
        saved: from.saved.clone(),
    }
}

struct Parser<'a> {
    items: &'a Items,
    registries: &'a Registries,
    stew_type: i32,
}

impl Parser<'_> {
    fn item(&self, value: &Value) -> Result<i32, String> {
        let name = value.as_str().ok_or("предмет не строкой")?;
        let id = self.items.id(&full_id(name));
        id.ok_or_else(|| format!("нет предмета {name}"))
    }

    fn ingredient(&self, value: &Value) -> Result<Ingredient, String> {
        let one = |v: &Value| -> Result<Vec<i32>, String> {
            let name = v.as_str().ok_or("ингредиент не строкой")?;
            match name.strip_prefix('#') {
                Some(tag) => self
                    .registries
                    .tag("item", &full_id(tag))
                    .map(<[i32]>::to_vec)
                    .ok_or_else(|| format!("нет тега предметов {tag}")),
                None => Ok(vec![self.item(v)?]),
            }
        };
        let mut ids = match value.as_array() {
            Some(list) => list
                .iter()
                .map(one)
                .collect::<Result<Vec<_>, _>>()?
                .concat(),
            None => one(value)?,
        };
        ids.sort_unstable();
        ids.dedup();
        Ok(Ingredient(ids))
    }

    fn result(&self, value: &Value) -> Result<Stack, String> {
        let count = value["count"].as_i64().unwrap_or(1) as i32;
        let mut stack = Stack::new(self.item(&value["id"])?, count);
        let Some(components) = value["components"].as_object() else {
            return Ok(stack);
        };
        for (name, component) in components {
            if full_id(name) != "minecraft:suspicious_stew_effects" {
                return Err(format!("компонент итога {name} не разбирается"));
            }
            let effects = component.as_array().ok_or("эффекты не списком")?;
            let mut wire = Writer::new();
            let mut saved = Vec::new();
            wire.varint(effects.len() as i32);
            for effect in effects {
                let id = full_id(effect["id"].as_str().ok_or("эффект без имени")?);
                let ticks = effect["duration"].as_i64().map_or(STEW_TICKS, |t| t as i32);
                wire.varint(self.registries.id("mob_effect", &id)?);
                wire.varint(ticks);
                let mut fields = vec![("id".to_string(), Tag::String(id))];
                if ticks != STEW_TICKS {
                    fields.push(("duration".to_string(), Tag::Int(ticks)));
                }
                saved.push(Tag::Compound(fields));
            }
            set_component(
                &mut stack,
                self.stew_type,
                "minecraft:suspicious_stew_effects",
                wire.into_vec(),
                Tag::List(saved),
            );
        }
        Ok(stack)
    }

    /// `None`: рецепт не для верстака или еще не поддержан.
    fn recipe(&self, json: &Value) -> Result<Option<Recipe>, String> {
        let kind = full_id(json["type"].as_str().ok_or("рецепт без type")?);
        Ok(Some(match kind.as_str() {
            "minecraft:crafting_shaped" => self.shaped(json)?,
            "minecraft:crafting_shapeless" => {
                let parts = json["ingredients"].as_array().ok_or("нет ingredients")?;
                Recipe::Shapeless {
                    parts: parts
                        .iter()
                        .map(|v| self.ingredient(v))
                        .collect::<Result<_, _>>()?,
                    result: self.result(&json["result"])?,
                }
            }
            "minecraft:crafting_transmute" => {
                let count = &json["material_count"];
                let bound = |v: &Value, other| v.as_u64().map_or(other, |n| n as usize);
                let materials = match count.as_u64() {
                    Some(exact) => (exact as usize, exact as usize),
                    None if count.is_object() => (bound(&count["min"], 1), bound(&count["max"], 8)),
                    None => (1, 1),
                };
                Recipe::Transmute {
                    input: self.ingredient(&json["input"])?,
                    material: self.ingredient(&json["material"])?,
                    materials,
                    add_count: json["add_material_count_to_result"] == true,
                    result: self.result(&json["result"])?,
                }
            }
            "minecraft:crafting_dye" => Recipe::Dye {
                target: self.ingredient(&json["target"])?,
                dye: self.ingredient(&json["dye"])?,
                result: self.result(&json["result"])?,
            },
            "minecraft:crafting_special_repairitem" => Recipe::Repair,
            "minecraft:crafting_special_firework_rocket" => Recipe::Rocket {
                shell: self.ingredient(&json["shell"])?,
                fuel: self.ingredient(&json["fuel"])?,
                star: self.ingredient(&json["star"])?,
                result: self.result(&json["result"])?,
            },
            "minecraft:crafting_special_firework_star" => Recipe::Star {
                shapes: json["shapes"]
                    .as_object()
                    .ok_or("формы звездочки не объектом")?
                    .iter()
                    .map(|(name, item)| {
                        let shape = SHAPES.iter().position(|s| s == name);
                        let shape = shape.ok_or_else(|| format!("форма взрыва {name}"))?;
                        Ok((shape, self.ingredient(item)?))
                    })
                    .collect::<Result<_, String>>()?,
                trail: self.ingredient(&json["trail"])?,
                twinkle: self.ingredient(&json["twinkle"])?,
                fuel: self.ingredient(&json["fuel"])?,
                dye: self.ingredient(&json["dye"])?,
                result: self.result(&json["result"])?,
            },
            "minecraft:crafting_special_firework_star_fade" => Recipe::Fade {
                star: self.ingredient(&json["target"])?,
                dye: self.ingredient(&json["dye"])?,
                result: self.result(&json["result"])?,
            },
            "minecraft:crafting_special_bookcloning" => Recipe::Clone {
                source: self.ingredient(&json["source"])?,
                material: self.ingredient(&json["material"])?,
                result: self.result(&json["result"])?,
            },
            "minecraft:crafting_special_mapextending" => Recipe::MapExtending {
                map: self.ingredient(&json["map"])?,
                material: self.ingredient(&json["material"])?,
                result: self.result(&json["result"])?,
            },
            _ => return Ok(None),
        }))
    }

    /// Рецепт печи (`Some`) или костра (`None`), если это он.
    fn cooking(
        &self,
        name: &str,
        json: &Value,
    ) -> Result<Option<(Option<Cooker>, Cooking)>, String> {
        let kind = full_id(json["type"].as_str().ok_or("рецепт без type")?);
        let (cooker, time) = match kind.as_str() {
            "minecraft:smelting" => (Some(Cooker::Furnace), 200),
            "minecraft:blasting" => (Some(Cooker::Blast), 100),
            "minecraft:smoking" => (Some(Cooker::Smoker), 100),
            "minecraft:campfire_cooking" => (None, 100),
            _ => return Ok(None),
        };
        Ok(Some((
            cooker,
            Cooking {
                name: name.to_string(),
                input: self.ingredient(&json["ingredient"])?,
                result: self.result(&json["result"])?,
                time: json["cookingtime"].as_i64().map_or(time, |t| t as i32),
                experience: json["experience"].as_f64().unwrap_or(0.0) as f32,
            },
        )))
    }

    fn stonecut(&self, name: &str, json: &Value) -> Result<Option<Stonecut>, String> {
        let kind = full_id(json["type"].as_str().ok_or("рецепт без type")?);
        if kind != "minecraft:stonecutting" {
            return Ok(None);
        }
        Ok(Some(Stonecut {
            name: name.to_string(),
            input: self.ingredient(&json["ingredient"])?,
            result: self.result(&json["result"])?,
        }))
    }

    fn smith(&self, name: &str, json: &Value) -> Result<Option<Smith>, String> {
        let kind = full_id(json["type"].as_str().ok_or("рецепт без type")?);
        let made = match kind.as_str() {
            "minecraft:smithing_transform" => Made::Transform(self.result(&json["result"])?),
            "minecraft:smithing_trim" => {
                let pattern = full_id(json["pattern"].as_str().ok_or("нет pattern")?);
                let id = self.registries.id("trim_pattern", &pattern)?;
                Made::Trim { pattern, id }
            }
            _ => return Ok(None),
        };
        let optional = |value: &Value| match value {
            Value::Null => Ok(None),
            found => self.ingredient(found).map(Some),
        };
        Ok(Some(Smith {
            name: name.to_string(),
            template: optional(&json["template"])?,
            base: self.ingredient(&json["base"])?,
            addition: optional(&json["addition"])?,
            made,
        }))
    }

    fn shaped(&self, json: &Value) -> Result<Recipe, String> {
        let pattern: Vec<Vec<char>> = json["pattern"]
            .as_array()
            .ok_or("нет pattern")?
            .iter()
            .map(|row| {
                row.as_str()
                    .map(|s| s.chars().collect())
                    .ok_or("строка pattern")
            })
            .collect::<Result<_, _>>()?;
        // пустые края узора отбрасываются
        let used = |y: usize| pattern[y].iter().any(|&c| c != ' ');
        let rows: Vec<usize> = (0..pattern.len()).filter(|&y| used(y)).collect();
        let columns: Vec<usize> = pattern
            .iter()
            .flat_map(|row| (0..row.len()).filter(|&x| row[x] != ' '))
            .collect();
        let (Some(&top), Some(&bottom)) = (rows.first(), rows.last()) else {
            return Err("пустой узор".into());
        };
        let left = columns.iter().copied().min().unwrap_or(0);
        let right = columns.iter().copied().max().unwrap_or(0);
        let mut cells = Vec::new();
        for row in &pattern[top..=bottom] {
            for x in left..=right {
                let key = row.get(x).copied().unwrap_or(' ');
                cells.push(match key {
                    ' ' => None,
                    _ => Some(self.ingredient(&json["key"][key.to_string()])?),
                });
            }
        }
        Ok(Recipe::Shaped {
            width: right - left + 1,
            height: bottom - top + 1,
            cells,
            result: self.result(&json["result"])?,
        })
    }
}

/// Какие предметы годятся в материал отделки (компонент `provides_trim_material`).
fn trim_materials(
    data: &DataDir,
    items: &Items,
    registries: &Registries,
    smithing: &[Smith],
) -> Result<FxHashMap<i32, (i32, String)>, String> {
    let mut found = FxHashMap::default();
    let trims = smithing
        .iter()
        .filter(|r| matches!(r.made, Made::Trim { .. }));
    for &item in trims.filter_map(|r| r.addition.as_ref()).flat_map(|i| &i.0) {
        let name = items.name(item).trim_start_matches("minecraft:");
        let report = data.report(&format!("minecraft/components/item/{name}"))?;
        let material = report["components"]["minecraft:provides_trim_material"].as_str();
        if let Some(material) = material {
            let id = registries.id("trim_material", material)?;
            found.insert(item, (id, material.to_string()));
        }
    }
    Ok(found)
}

/// `ClientboundUpdateRecipesPacket`: по нему клиент угадывает щелчки и рисует список камнереза.
fn sync_packet(
    registries: &Registries,
    cooking: &[Vec<Cooking>; 3],
    campfire: &[Cooking],
    stonecutting: &[Stonecut],
    smithing: &[Smith],
) -> Result<Vec<u8>, String> {
    let union = |parts: &mut dyn Iterator<Item = &Ingredient>| {
        let mut ids: Vec<i32> = parts.flat_map(|i| i.0.iter().copied()).collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    };
    let inputs = |list: &[Cooking]| union(&mut list.iter().map(|r| &r.input));
    let sets = [
        (
            "minecraft:smithing_template",
            union(&mut smithing.iter().filter_map(|r| r.template.as_ref())),
        ),
        (
            "minecraft:smithing_base",
            union(&mut smithing.iter().map(|r| &r.base)),
        ),
        (
            "minecraft:smithing_addition",
            union(&mut smithing.iter().filter_map(|r| r.addition.as_ref())),
        ),
        ("minecraft:furnace_input", inputs(&cooking[0])),
        ("minecraft:blast_furnace_input", inputs(&cooking[1])),
        ("minecraft:smoker_input", inputs(&cooking[2])),
        ("minecraft:campfire_input", inputs(campfire)),
    ];
    let cuts: Vec<(&[i32], i32, i32)> = stonecutting
        .iter()
        .map(|r| (r.input.0.as_slice(), r.result.item, r.result.count))
        .collect();
    let kind = registries.id("slot_display", "minecraft:item_stack")?;
    Ok(play::update_recipes(&sets, &cuts, kind))
}

impl Recipes {
    pub fn load(data: &DataDir, items: &Items, registries: &Registries) -> Result<Self, String> {
        let root = data.root().join("data/minecraft/recipe");
        let kind = |name| registries.id("data_component_type", name);
        let parser = Parser {
            items,
            registries,
            stew_type: kind("minecraft:suspicious_stew_effects")?,
        };
        let mut list = Vec::new();
        let mut names = Vec::new();
        let mut all = Vec::new();
        let mut cooking: [Vec<Cooking>; 3] = Default::default();
        let mut campfire = Vec::new();
        let mut stonecutting = Vec::new();
        let mut smithing = Vec::new();
        let pairs = [
            ("water_bucket", "bucket"),
            ("lava_bucket", "bucket"),
            ("milk_bucket", "bucket"),
            ("dragon_breath", "glass_bottle"),
            ("honey_bottle", "glass_bottle"),
        ];
        let id = |name: &str| {
            let found = items.id(&full_id(name));
            found.ok_or_else(|| format!("нет предмета {name}"))
        };
        let remainders = pairs
            .iter()
            .map(|(used, left)| Ok((id(used)?, id(left)?)))
            .collect::<Result<Vec<_>, String>>()?;
        let mut book = book::Builder::new(&parser, &remainders)?;
        for name in entry_names(&root)? {
            let file = root.join(format!("{}.json", name.trim_start_matches("minecraft:")));
            let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", file.display());
            let text = std::fs::read_to_string(&file).map_err(|e| fail(&e))?;
            let json: Value = serde_json::from_str(&text).map_err(|e| fail(&e))?;
            if let Some(recipe) = parser.recipe(&json).map_err(|e| fail(&e))? {
                list.push(recipe);
                names.push(name.clone());
            }
            all.push(name.clone());
            book.add(&name, &json).map_err(|e| fail(&e))?;
            match parser.cooking(&name, &json).map_err(|e| fail(&e))? {
                Some((Some(cooker), recipe)) => cooking[cooker as usize].push(recipe),
                Some((None, recipe)) => campfire.push(recipe),
                None => {}
            }
            stonecutting.extend(parser.stonecut(&name, &json).map_err(|e| fail(&e))?);
            smithing.extend(parser.smith(&name, &json).map_err(|e| fail(&e))?);
        }
        let materials = trim_materials(data, items, registries, &smithing)?;
        let sync = sync_packet(registries, &cooking, &campfire, &stonecutting, &smithing)?;
        let book = book.entries;
        let mut book_names: FxHashMap<String, Vec<i32>> = FxHashMap::default();
        for (id, entry) in book.iter().enumerate() {
            book_names.entry(entry.name.clone()).or_default().push(id as i32);
        }
        let mut fuel = FxHashMap::default();
        for line in data.derived("fuel")?.lines() {
            let entry = line
                .split_once(' ')
                .and_then(|(name, ticks)| Some((items.id(name)?, ticks.parse().ok()?)));
            let (item, ticks) = entry.ok_or_else(|| format!("fuel.txt: {line}"))?;
            fuel.insert(item, ticks);
        }
        Ok(Self {
            list,
            names,
            cooking,
            campfire,
            stonecutting,
            smithing,
            materials,
            trim_type: kind("minecraft:trim")?,
            sync,
            fuel,
            wet_sponge: id("wet_sponge")?,
            bucket: id("bucket")?,
            water_bucket: id("water_bucket")?,
            remainders,
            dyes: DYE_COLORS
                .iter()
                .map(|(color, cloth, spark)| Ok((id(&format!("{color}_dye"))?, *cloth, *spark)))
                .collect::<Result<_, String>>()?,
            dyed_color_type: kind("minecraft:dyed_color")?,
            post_processing_type: kind("minecraft:map_post_processing")?,
            enchantments_type: kind("minecraft:enchantments")?,
            brewing: Mixes::load(data, registries)?,
            book,
            book_names,
            all,
            curses: {
                let tagged = registries.tag("enchantment", "minecraft:curse");
                let tagged = tagged.ok_or("нет тега проклятий")?;
                registries
                    .entries("enchantment")
                    .filter(|e| tagged.contains(&e.1))
                    .map(|(name, id)| (id, name.to_string()))
                    .collect()
            },
        })
    }

    /// Цвет взрыва от красителя.
    fn spark(&self, stack: &Stack) -> Option<i32> {
        let found = self.dyes.iter().find(|d| d.0 == stack.item);
        found.map(|d| d.2)
    }

    /// Во что это жарится на костре.
    pub fn campfire_cooking(&self, input: &Stack) -> Option<&Cooking> {
        self.campfire.iter().find(|r| r.input.test(input))
    }

    /// Первый по порядку имен рецепт печи для этого сырья.
    pub fn cooking(&self, cooker: Cooker, input: &Stack) -> Option<&Cooking> {
        self.cooking[cooker as usize]
            .iter()
            .find(|r| r.input.test(input))
    }

    /// Итоги камнереза из такого сырья в порядке имен рецептов.
    pub fn cuts<'a>(&'a self, input: &'a Stack) -> impl Iterator<Item = &'a Stack> {
        let fits = self.stonecutting.iter().filter(|r| r.input.test(input));
        fits.map(|r| &r.result)
    }

    /// Бывает ли предмет в этом слоте кузнечного стола: 0 шаблон, 1 основа, 2 добавка.
    pub fn smithing_part(&self, part: usize, stack: &Stack) -> bool {
        self.smithing.iter().any(|r| {
            let wanted = match part {
                0 => r.template.as_ref(),
                1 => Some(&r.base),
                _ => r.addition.as_ref(),
            };
            wanted.is_some_and(|i| i.test(stack))
        })
    }

    /// Итог кузнечного стола по шаблону, основе и добавке.
    pub fn smith(&self, parts: &[Option<Stack>]) -> Option<Stack> {
        let [_, Some(base), addition] = parts else {
            return None;
        };
        let recipe = self.smithing_for(parts)?;
        match &recipe.made {
            Made::Transform(result) => Some(remade(result, base, result.count)),
            Made::Trim { pattern, id } => self.trim(base, addition.as_ref()?, pattern, *id),
        }
    }

    /// Имя рецепта кузнечного стола под то, что в нем лежит.
    pub fn smith_name(&self, parts: &[Option<Stack>]) -> Option<&str> {
        self.smithing_for(parts).map(|r| r.name.as_str())
    }

    fn smithing_for(&self, parts: &[Option<Stack>]) -> Option<&Smith> {
        let [template, Some(base), addition] = parts else {
            return None;
        };
        let fits = |wanted: &Option<Ingredient>, got: &Option<Stack>| match (wanted, got) {
            (Some(wanted), Some(got)) => wanted.test(got),
            (None, None) => true,
            _ => false,
        };
        self.smithing.iter().find(|r| {
            fits(&r.template, template) && r.base.test(base) && fits(&r.addition, addition)
        })
    }

    /// Имя рецепта камнереза под выбранную строку.
    pub fn cut_name(&self, input: &Stack, selected: i32) -> Option<&str> {
        let at = usize::try_from(selected).ok()?;
        let found = self.stonecutting.iter().filter(|r| r.input.test(input)).nth(at);
        found.map(|r| r.name.as_str())
    }

    /// `SmithingTrimRecipe.applyTrim`: `None`, если такая отделка на вещи уже есть.
    fn trim(&self, base: &Stack, addition: &Stack, pattern: &str, id: i32) -> Option<Stack> {
        let (material, name) = self.materials.get(&addition.item)?;
        let mut wire = Writer::new();
        // номер в реестре на единицу больше, ноль занят под описание на месте
        wire.varint(material + 1);
        wire.varint(id + 1);
        let wire = wire.into_vec();
        let saved = Tag::Compound(vec![
            ("material".to_string(), Tag::String(name.clone())),
            ("pattern".to_string(), Tag::String(pattern.to_string())),
        ]);
        let worn = base.saved.as_deref().and_then(|c| c.get("minecraft:trim"));
        let sent = base.components.added.iter();
        if worn == Some(&saved) || sent.clone().any(|c| c.0 == self.trim_type && c.1 == wire) {
            return None;
        }
        let mut made = Stack {
            count: 1,
            ..base.clone()
        };
        set_component(&mut made, self.trim_type, "minecraft:trim", wire, saved);
        Some(made)
    }

    /// Сколько тиков горит предмет в этой печи; 0, если это не топливо.
    /// Опыт рецепта печи по имени; неизвестный не дает ничего.
    pub fn experience(&self, name: &str) -> f32 {
        let found = self.cooking.iter().flatten().find(|r| r.name == name);
        found.map_or(0.0, |r| r.experience)
    }

    pub fn burn_time(&self, cooker: Cooker, item: i32) -> i32 {
        let ticks = self.fuel.get(&item).copied().unwrap_or(0);
        match cooker {
            Cooker::Furnace => ticks,
            Cooker::Blast | Cooker::Smoker => ticks / 2,
        }
    }

    pub fn is_fuel(&self, item: i32) -> bool {
        self.fuel.contains_key(&item)
    }

    pub fn remainder(&self, item: i32) -> Option<Stack> {
        let left = self.remainders.iter().find(|r| r.0 == item)?.1;
        Some(Stack::new(left, 1))
    }

    /// Итог для сетки `width` на `width`.
    pub fn craft(
        &self,
        grid: &[Option<Stack>],
        width: usize,
        items: &Items,
        loot: &Loot,
    ) -> Option<Stack> {
        let input = Input::new(grid, width)?;
        self.list
            .iter()
            .find_map(|recipe| self.apply(recipe, &input, items, loot))
    }

    /// Подходит ли сетке рецепт из книги, который игроку еще не открыт. Особых рецептов в книге
    /// нет, их запрет не касается.
    pub fn locked(
        &self,
        grid: &[Option<Stack>],
        width: usize,
        items: &Items,
        loot: &Loot,
        known: &BTreeSet<String>,
    ) -> bool {
        self.matching(grid, width, items, loot)
            .is_some_and(|name| self.book_names.contains_key(name) && !known.contains(name))
    }

    /// Имя рецепта, который сейчас выложен на сетке.
    pub fn matching(
        &self,
        grid: &[Option<Stack>],
        width: usize,
        items: &Items,
        loot: &Loot,
    ) -> Option<&str> {
        let input = Input::new(grid, width)?;
        let found = self
            .list
            .iter()
            .position(|recipe| self.apply(recipe, &input, items, loot).is_some())?;
        Some(&self.names[found])
    }

    fn apply(&self, recipe: &Recipe, input: &Input, items: &Items, loot: &Loot) -> Option<Stack> {
        match recipe {
            Recipe::Shaped {
                width,
                height,
                cells,
                result,
            } => ((*width, *height) == (input.width, input.height)
                && [true, false]
                    .iter()
                    .any(|&m| shaped_matches(*width, cells, input, m)))
            .then(|| result.clone()),
            Recipe::Shapeless { parts, result } => {
                assign(parts, &input.stacks).then(|| result.clone())
            }
            Recipe::Transmute {
                input: base,
                material,
                materials,
                add_count,
                result,
            } => {
                let mut found = None;
                let mut used = 0;
                for &stack in &input.stacks {
                    if base.test(stack) {
                        if found.replace(stack).is_some() {
                            return None;
                        }
                    } else if material.test(stack) {
                        used += 1;
                    } else {
                        return None;
                    }
                }
                let found = found?;
                if used < materials.0 || used > materials.1 {
                    return None;
                }
                let count = result.count + if *add_count { used as i32 } else { 0 };
                let made = remade(result, found, count);
                // переделка предмета в самого себя рецептом не считается
                (count != 1 || !made.same(found)).then_some(made)
            }
            Recipe::Dye {
                target,
                dye,
                result,
            } => {
                let mut found = None;
                let mut colors = Vec::new();
                for &stack in &input.stacks {
                    if target.test(stack) {
                        if found.replace(stack).is_some() {
                            return None;
                        }
                    } else if dye.test(stack) {
                        colors.push(self.dyes.iter().find(|d| d.0 == stack.item)?.1);
                    } else {
                        return None;
                    }
                }
                let found = found.filter(|_| !colors.is_empty())?;
                let mut made = remade(result, found, result.count);
                let color = mix(self.color_of(found), &colors);
                set_component(
                    &mut made,
                    self.dyed_color_type,
                    "minecraft:dyed_color",
                    color.to_be_bytes().to_vec(),
                    Tag::Int(color),
                );
                Some(made)
            }
            Recipe::Repair => self.repair(&input.stacks, items, loot),
            Recipe::Rocket {
                shell,
                fuel,
                star,
                result,
            } => {
                let (mut shells, mut flight) = (0, 0);
                let mut explosions = Vec::new();
                for &stack in &input.stacks {
                    if shell.test(stack) {
                        shells += 1;
                    } else if fuel.test(stack) {
                        flight += 1;
                    } else if star.test(stack) {
                        explosions.extend(items.explosion(stack));
                    } else {
                        return None;
                    }
                }
                (shells == 1 && (1..=3).contains(&flight)).then(|| {
                    let mut made = result.clone();
                    // один порох без взрывов и есть обычная начинка: лишний компонент
                    // помешал бы складываться с такими же
                    if flight > 1 || !explosions.is_empty() {
                        items.set_fireworks(&mut made, &Fireworks { flight, explosions });
                    }
                    made
                })
            }
            Recipe::Star {
                shapes,
                trail,
                twinkle,
                fuel,
                dye,
                result,
            } => {
                let mut burst = Explosion::default();
                let (mut fuels, mut shaped) = (0, false);
                for &stack in &input.stacks {
                    if twinkle.test(stack) {
                        if std::mem::replace(&mut burst.twinkle, true) {
                            return None;
                        }
                    } else if trail.test(stack) {
                        if std::mem::replace(&mut burst.trail, true) {
                            return None;
                        }
                    } else if fuel.test(stack) {
                        fuels += 1;
                    } else if let Some(color) = self.spark(stack).filter(|_| dye.test(stack)) {
                        burst.colors.push(color);
                    } else {
                        let shape = shapes.iter().find(|s| s.1.test(stack))?;
                        if std::mem::replace(&mut shaped, true) {
                            return None;
                        }
                        burst.shape = shape.0;
                    }
                }
                (fuels == 1 && !burst.colors.is_empty()).then(|| {
                    let mut made = result.clone();
                    items.set_explosion(&mut made, &burst);
                    made
                })
            }
            Recipe::Fade { star, dye, result } => {
                let mut found = None;
                let mut fade = Vec::new();
                for &stack in &input.stacks {
                    if let Some(color) = self.spark(stack).filter(|_| dye.test(stack)) {
                        fade.push(color);
                    } else if !star.test(stack) || found.replace(stack).is_some() {
                        return None;
                    }
                }
                let found = found.filter(|_| !fade.is_empty())?;
                let mut made = remade(result, found, result.count);
                let mut burst = items.explosion(found).unwrap_or_default();
                burst.fade = fade;
                items.set_explosion(&mut made, &burst);
                Some(made)
            }
            Recipe::Clone {
                source,
                material,
                result,
            } => {
                let mut original = None;
                let mut copies = 0;
                for &stack in &input.stacks {
                    if source.test(stack) {
                        let fresh = books::generation(items, stack).is_some_and(|g| g <= 1);
                        if !fresh || original.replace(stack).is_some() {
                            return None;
                        }
                    } else if material.test(stack) {
                        copies += 1;
                    } else {
                        return None;
                    }
                }
                let mut made = remade(result, original.filter(|_| copies > 0)?, copies);
                books::advance(items, &mut made)?;
                Some(made)
            }
            Recipe::MapExtending {
                map,
                material,
                result,
            } => {
                if (input.width, input.height) != (3, 3) {
                    return None;
                }
                let around = input.cells.iter().enumerate().filter(|&(i, _)| i != 4);
                for (_, cell) in around {
                    cell.filter(|s| material.test(s))?;
                }
                let found = input.cells[4].filter(|s| map.test(s))?;
                let mut made = remade(result, found, result.count);
                set_component(
                    &mut made,
                    self.post_processing_type,
                    "minecraft:map_post_processing",
                    vec![SCALE as u8],
                    Tag::Int(SCALE),
                );
                Some(made)
            }
        }
    }

    /// Покрашенная кожа: цвет из компонента `dyed_color`.
    pub fn color_of(&self, stack: &Stack) -> Option<u32> {
        let added = stack.components.added.iter();
        if let Some((_, value)) = added.clone().find(|c| c.0 == self.dyed_color_type) {
            return Reader::new(value).i32().ok().map(|c| c as u32);
        }
        let saved = stack.saved.as_deref()?.get("minecraft:dyed_color")?;
        saved.as_int().map(|c| c as u32)
    }

    /// `RepairItemRecipe`: прочность складывается с прибавкой в 5%, из чар остаются проклятия.
    fn repair(&self, stacks: &[&Stack], items: &Items, loot: &Loot) -> Option<Stack> {
        let &[first, second] = stacks else {
            return None;
        };
        if first.item != second.item || first.count != 1 || second.count != 1 {
            return None;
        }
        let durability = items.durability(first)?.max(items.durability(second)?);
        let left = |s: &Stack| items.durability(s).unwrap_or(0) - items.damage(s);
        let remaining = left(first) + left(second) + durability * 5 / 100;
        let mut made = Stack::new(first.item, 1);
        items.set_damage(&mut made, (durability - remaining).max(0));
        let found: Vec<(String, i32)> = [first, second]
            .into_iter()
            .flat_map(|s| loot.enchantments(s))
            .collect();
        let kept: Vec<(i32, &str, i32)> = self
            .curses
            .iter()
            .filter_map(|(id, name)| {
                let levels = found.iter().filter(|f| f.0 == *name).map(|f| f.1);
                Some((*id, name.as_str(), levels.max()?))
            })
            .collect();
        if !kept.is_empty() {
            let mut wire = Writer::new();
            wire.varint(kept.len() as i32);
            let mut saved = Vec::new();
            for (id, name, level) in kept {
                wire.varint(id);
                wire.varint(level);
                saved.push((name.to_string(), Tag::Int(level)));
            }
            set_component(
                &mut made,
                self.enchantments_type,
                "minecraft:enchantments",
                wire.into_vec(),
                Tag::Compound(saved),
            );
        }
        Some(made)
    }
}

/// Правила предметов для меню.
pub struct Rulebook<'a> {
    pub items: &'a Items,
    pub loot: &'a Loot,
    pub recipes: &'a Recipes,
    /// В шалкер не кладут шалкер.
    pub shulker: bool,
    pub language: &'a Language,
    /// Имя из поля наковальни.
    pub field: Option<&'a str>,
    /// Уровни опыта игрока.
    pub levels: i32,
    /// Карты мира; без них столы ничего с картами не делают.
    pub atlas: Option<Atlas<'a>>,
    /// Открытые рецепты, когда по правилу игры крафтить можно только их.
    pub unlocked: Option<&'a BTreeSet<String>>,
}

impl Rulebook<'_> {
    fn stations(&self) -> Stations<'_> {
        Stations {
            items: self.items,
            loot: self.loot,
            language: self.language,
        }
    }
}

impl Rules for Rulebook<'_> {
    fn named(&self, stack: &Stack) -> &str {
        self.items.name(stack.item)
    }

    fn max_stack(&self, stack: &Stack) -> i32 {
        self.items.max_stack(stack)
    }

    fn accepts(&self, stack: &Stack) -> bool {
        !self.shulker || self.items.fits_in_container_items(stack.item)
    }

    fn equip_slot(&self, stack: &Stack) -> Option<usize> {
        self.items.equip_slot(stack.item)
    }

    fn binds(&self, stack: &Stack) -> bool {
        let found = self.loot.enchantments(stack);
        found.iter().any(|e| e.0 == "minecraft:binding_curse")
    }

    fn craft(&self, grid: &[Option<Stack>], width: usize) -> Option<Stack> {
        let (items, loot) = (self.items, self.loot);
        let locked = |known| self.recipes.locked(grid, width, items, loot, known);
        if self.unlocked.is_some_and(locked) {
            return None;
        }
        let made = self.recipes.craft(grid, width, self.items, self.loot)?;
        // увеличить можно не всякую карту
        let added = &made.components.added;
        let grows = added
            .iter()
            .any(|c| c.0 == self.recipes.post_processing_type);
        if grows {
            let sheet = self.atlas?.sheet(&made)?;
            return (!sheet.exploration && sheet.scale < 4).then_some(made);
        }
        Some(made)
    }

    /// `CartographyTableMenu.setupResultSlot`.
    fn chart(&self, map: &Stack, extra: &Stack) -> Option<Stack> {
        let sheet = self.atlas?.sheet(map)?;
        let (count, step) = match self.items.name(extra.item) {
            "minecraft:paper" if !sheet.locked && sheet.scale < 4 => (1, Some(SCALE)),
            "minecraft:glass_pane" if !sheet.locked => (1, Some(LOCK)),
            "minecraft:map" => (2, None),
            _ => return None,
        };
        let mut made = Stack {
            count,
            ..map.clone()
        };
        if let Some(step) = step {
            let wire = vec![step as u8];
            let kind = self.recipes.post_processing_type;
            self.items
                .set_component(&mut made, kind, Some((wire, Tag::Int(step))));
        }
        Some(made)
    }

    fn chart_part(&self, part: usize, stack: &Stack) -> bool {
        match part {
            0 => crate::maps::map_id(self.items, stack).is_some(),
            _ => matches!(
                self.items.name(stack.item),
                "minecraft:paper" | "minecraft:map" | "minecraft:glass_pane"
            ),
        }
    }

    fn finish(&self, stack: &mut Stack) {
        if let Some(atlas) = self.atlas {
            atlas.finish(stack);
        }
    }

    fn remainder(&self, used: &Stack) -> Option<Stack> {
        // переписанная книга остается в сетке
        if books::generation(self.items, used).is_some()
            && self.items.name(used.item) == "minecraft:written_book"
        {
            let mut kept = used.clone();
            kept.count = 1;
            return Some(kept);
        }
        self.recipes.remainder(used.item)
    }

    fn cooks(&self, cooker: Cooker, stack: &Stack) -> bool {
        self.recipes.cooking(cooker, stack).is_some()
    }

    fn fuel(&self, stack: &Stack) -> bool {
        self.recipes.is_fuel(stack.item)
    }

    fn bucket(&self, stack: &Stack) -> bool {
        stack.item == self.recipes.bucket
    }

    fn cuts(&self, input: &Stack) -> usize {
        self.recipes.cuts(input).count()
    }

    fn stonecut(&self, input: &Stack, selected: i32) -> Option<Stack> {
        let at = usize::try_from(selected).ok()?;
        self.recipes.cuts(input).nth(at).cloned()
    }

    fn brews(&self, slot: usize, stack: &Stack) -> bool {
        slot < brewing::SLOTS && self.recipes.brewing.takes(slot, stack.item)
    }

    fn smithing_part(&self, part: usize, stack: &Stack) -> bool {
        self.recipes.smithing_part(part, stack)
    }

    fn grindable(&self, stack: &Stack) -> bool {
        self.stations().grindable(stack)
    }

    fn grind(&self, top: Option<&Stack>, bottom: Option<&Stack>) -> Option<Stack> {
        self.stations().grind(top, bottom)
    }

    fn forge(&self, parts: &[Option<Stack>], creative: bool) -> (Option<Stack>, Forge) {
        let [input, addition] = [0, 1].map(|i| parts.get(i).and_then(Option::as_ref));
        self.stations().forge(input, addition, self.field, creative)
    }

    fn affords(&self, cost: i32) -> bool {
        self.levels >= cost
    }

    fn pays_beacon(&self, stack: &Stack) -> bool {
        matches!(
            self.items.name(stack.item),
            "minecraft:netherite_ingot"
                | "minecraft:emerald"
                | "minecraft:diamond"
                | "minecraft:gold_ingot"
                | "minecraft:iron_ingot"
        )
    }

    fn lapis(&self, stack: &Stack) -> bool {
        self.items.id("minecraft:lapis_lazuli") == Some(stack.item)
    }

    fn loom_part(&self, part: usize, stack: &Stack) -> bool {
        match part {
            0 => self.items.name(stack.item).ends_with("_banner"),
            1 => self.items.dye(stack.item).is_some(),
            _ => self.items.stencil(stack.item),
        }
    }

    fn patterns(&self, item: Option<i32>) -> &[i32] {
        self.items.stencil_patterns(item)
    }

    fn layers(&self, banner: &Stack) -> usize {
        self.items.banner_layers(banner)
    }

    fn weave(&self, banner: &Stack, dye: &Stack, pattern: i32) -> Option<Stack> {
        let color = self.items.dye(dye.item)?;
        let mut result = banner.clone();
        result.count = 1;
        self.items.add_banner_layer(&mut result, pattern, color)?;
        Some(result)
    }

    fn smith(&self, parts: &[Option<Stack>]) -> Option<Stack> {
        self.recipes.smith(parts)
    }
}

#[cfg(test)]
mod tests;
