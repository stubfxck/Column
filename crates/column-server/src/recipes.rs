//! Рецепты верстака и сетки 2x2 в инвентаре (`RecipeManager` по типу `crafting`), рецепты трех
//! печей и топливо.
//!
//! Рецепты перебираются в порядке имен, как в ванили, первый подошедший дает итог. Из особых
//! рецептов есть починка сложением и покраска, остальные пока пропускаются.

use crate::furnace::Cooker;
use crate::items::{Items, Stack};
use crate::loot::Loot;
use crate::menu::Rules;
use crate::registries::{Registries, entry_names};
use column_protocol::wire::{Reader, Writer};
use column_worldgen::data::{DataDir, full_id};
use column_worldgen::fxhash::FxHashMap;
use column_worldgen::nbt::Tag;
use serde_json::Value;
use std::sync::Arc;

/// `DyeColor.textureDiffuseColor` по именам красителей.
const DYE_COLORS: [(&str, u32); 16] = [
    ("white", 0x00F9_FFFE),
    ("orange", 0x00F9_801D),
    ("magenta", 0x00C7_4EBD),
    ("light_blue", 0x003A_B3DA),
    ("yellow", 0x00FE_D83D),
    ("lime", 0x0080_C71F),
    ("pink", 0x00F3_8BAA),
    ("gray", 0x0047_4F52),
    ("light_gray", 0x009D_9D97),
    ("cyan", 0x0016_9C9C),
    ("purple", 0x0089_32B8),
    ("blue", 0x003C_44AA),
    ("brown", 0x0083_5432),
    ("green", 0x005E_7C16),
    ("red", 0x00B0_2E26),
    ("black", 0x001D_1D21),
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
    Dye {
        target: Ingredient,
        dye: Ingredient,
        result: Stack,
    },
    /// Две изношенные одинаковые вещи складываются в одну.
    Repair,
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
}

pub struct Recipes {
    list: Vec<Recipe>,
    /// Рецепты печей в порядке [`Cooker::ALL`].
    cooking: [Vec<Cooking>; 3],
    /// Сколько тиков горит предмет в обычной печи.
    fuel: FxHashMap<i32, i32>,
    /// Мокрая губка в печи наполняет пустое ведро водой.
    pub wet_sponge: i32,
    pub bucket: i32,
    pub water_bucket: i32,
    /// Что остается в клетке вместо израсходованного предмета.
    remainders: Vec<(i32, i32)>,
    /// Цвет красителя по номеру предмета.
    dyes: Vec<(i32, u32)>,
    dyed_color_type: i32,
    enchantments_type: i32,
    /// Проклятия: номер и имя зачарования.
    curses: Vec<(i32, String)>,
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
            _ => return Ok(None),
        }))
    }

    /// Рецепт печи, если это он.
    fn cooking(&self, name: &str, json: &Value) -> Result<Option<(Cooker, Cooking)>, String> {
        let kind = full_id(json["type"].as_str().ok_or("рецепт без type")?);
        let (cooker, time) = match kind.as_str() {
            "minecraft:smelting" => (Cooker::Furnace, 200),
            "minecraft:blasting" => (Cooker::Blast, 100),
            "minecraft:smoking" => (Cooker::Smoker, 100),
            _ => return Ok(None),
        };
        Ok(Some((
            cooker,
            Cooking {
                name: name.to_string(),
                input: self.ingredient(&json["ingredient"])?,
                result: self.result(&json["result"])?,
                time: json["cookingtime"].as_i64().map_or(time, |t| t as i32),
            },
        )))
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
        let mut cooking: [Vec<Cooking>; 3] = Default::default();
        for name in entry_names(&root)? {
            let file = root.join(format!("{}.json", name.trim_start_matches("minecraft:")));
            let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", file.display());
            let text = std::fs::read_to_string(&file).map_err(|e| fail(&e))?;
            let json: Value = serde_json::from_str(&text).map_err(|e| fail(&e))?;
            list.extend(parser.recipe(&json).map_err(|e| fail(&e))?);
            if let Some((cooker, recipe)) = parser.cooking(&name, &json).map_err(|e| fail(&e))? {
                cooking[cooker as usize].push(recipe);
            }
        }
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
            cooking,
            fuel,
            wet_sponge: id("wet_sponge")?,
            bucket: id("bucket")?,
            water_bucket: id("water_bucket")?,
            remainders: pairs
                .iter()
                .map(|(used, left)| Ok((id(used)?, id(left)?)))
                .collect::<Result<_, String>>()?,
            dyes: DYE_COLORS
                .iter()
                .map(|(color, rgb)| Ok((id(&format!("{color}_dye"))?, *rgb)))
                .collect::<Result<_, String>>()?,
            dyed_color_type: kind("minecraft:dyed_color")?,
            enchantments_type: kind("minecraft:enchantments")?,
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

    /// Первый по порядку имен рецепт печи для этого сырья.
    pub fn cooking(&self, cooker: Cooker, input: &Stack) -> Option<&Cooking> {
        self.cooking[cooker as usize]
            .iter()
            .find(|r| r.input.test(input))
    }

    /// Сколько тиков горит предмет в этой печи; 0, если это не топливо.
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
}

impl Rules for Rulebook<'_> {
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
        self.recipes.craft(grid, width, self.items, self.loot)
    }

    fn remainder(&self, item: i32) -> Option<Stack> {
        self.recipes.remainder(item)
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
}

#[cfg(test)]
mod tests;
