//! Записи книги рецептов (`RecipeDisplayEntry`): что клиент рисует в книге и что нужно, чтобы
//! выложить рецепт на сетке.

use column_protocol::wire::Writer;
use column_worldgen::data::full_id;
use column_worldgen::fxhash::FxHashMap;
use serde_json::Value;

use super::Parser;
use crate::items::Stack;

/// Книга, в которой виден рецепт. Камнерез, кузнечный стол и костер своей книги не имеют.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Book {
    Crafting,
    Furnace,
    Blast,
    Smoker,
}

/// Как рецепт раскладывается по ячейкам.
pub enum Layout {
    /// Фигура: ширина и ячейки по строкам.
    Shaped {
        width: usize,
        cells: Vec<Option<Vec<i32>>>,
    },
    Shapeless(Vec<Vec<i32>>),
    /// Единственная ячейка печи.
    Cooking(Vec<i32>),
    /// Книга такой рецепт не выкладывает.
    None,
}

impl Layout {
    /// Что нужно иметь, по одному набору на каждый расходуемый предмет.
    pub fn needs(&self) -> Vec<&[i32]> {
        match self {
            Self::Shaped { cells, .. } => cells.iter().flatten().map(Vec::as_slice).collect(),
            Self::Shapeless(parts) => parts.iter().map(Vec::as_slice).collect(),
            Self::Cooking(input) => vec![input],
            Self::None => Vec::new(),
        }
    }

    /// Помещается ли в сетку такой ширины и высоты.
    pub fn fits(&self, width: usize, height: usize) -> bool {
        match self {
            Self::Shaped { width: w, cells } => *w <= width && cells.len() / w <= height,
            Self::Shapeless(parts) => parts.len() <= width * height,
            Self::Cooking(_) => true,
            Self::None => false,
        }
    }
}

pub struct Entry {
    /// Имя рецепта с `minecraft:`.
    pub name: String,
    pub book: Option<Book>,
    pub layout: Layout,
    /// Показывать ли всплывающее окошко, когда рецепт открылся.
    pub notify: bool,
    /// `RecipeDisplay`: он же уходит призраком на сетку.
    pub display: Vec<u8>,
    /// Остаток `RecipeDisplayEntry` после картинки: группа, раздел и требования.
    tail: Vec<u8>,
}

impl Entry {
    /// `RecipeDisplayEntry` под этим номером.
    pub fn write(&self, w: &mut Writer, id: i32) {
        w.varint(id);
        w.bytes(&self.display);
        w.bytes(&self.tail);
    }
}

/// Номера видов картинок и предметы-станции.
struct Types {
    empty: i32,
    any_fuel: i32,
    with_any_potion: i32,
    only_with_component: i32,
    item: i32,
    item_stack: i32,
    tag: i32,
    dyed: i32,
    smithing_trim: i32,
    with_remainder: i32,
    composite: i32,
}

pub(super) struct Builder<'a> {
    parser: &'a Parser<'a>,
    /// Что остается от израсходованного предмета.
    remainders: &'a [(i32, i32)],
    types: Types,
    dye_component: i32,
    groups: FxHashMap<String, i32>,
    pub entries: Vec<Entry>,
}

fn name_of(value: &Value) -> Result<String, String> {
    let name = value.as_str().ok_or("имя не строкой")?;
    Ok(full_id(name))
}

impl<'a> Builder<'a> {
    pub fn new(parser: &'a Parser<'a>, remainders: &'a [(i32, i32)]) -> Result<Self, String> {
        let slot = |name: &str| {
            parser
                .registries
                .id("slot_display", &format!("minecraft:{name}"))
        };
        Ok(Self {
            parser,
            remainders,
            types: Types {
                empty: slot("empty")?,
                any_fuel: slot("any_fuel")?,
                with_any_potion: slot("with_any_potion")?,
                only_with_component: slot("only_with_component")?,
                item: slot("item")?,
                item_stack: slot("item_stack")?,
                tag: slot("tag")?,
                dyed: slot("dyed")?,
                smithing_trim: slot("smithing_trim")?,
                with_remainder: slot("with_remainder")?,
                composite: slot("composite")?,
            },
            dye_component: parser
                .registries
                .id("data_component_type", "minecraft:dye")?,
            groups: FxHashMap::default(),
            entries: Vec::new(),
        })
    }

    fn ids(&self, value: &Value) -> Result<Vec<i32>, String> {
        Ok(self.parser.ingredient(value)?.0)
    }

    /// `HolderSet` предметов: тег по имени либо номера по порядку из данных.
    fn holders(&self, w: &mut Writer, value: &Value) -> Result<(), String> {
        if let Some(tag) = value.as_str().and_then(|s| s.strip_prefix('#')) {
            w.varint(0);
            w.string(&full_id(tag));
            return Ok(());
        }
        let one = std::slice::from_ref(value);
        let list = value.as_array().map_or(one, Vec::as_slice);
        w.varint(list.len() as i32 + 1);
        for name in list {
            w.varint(self.parser.item(name)?);
        }
        Ok(())
    }

    fn item(&self, w: &mut Writer, item: i32) {
        w.varint(self.types.item);
        w.varint(item);
    }

    fn station(&self, w: &mut Writer, name: &str) -> Result<(), String> {
        self.item(w, self.parser.item(&Value::from(name))?);
        Ok(())
    }

    fn stack(&self, w: &mut Writer, stack: &Stack) {
        w.varint(self.types.item_stack);
        w.varint(stack.item);
        w.varint(stack.count);
        w.varint(stack.components.added.len() as i32);
        w.varint(stack.components.removed.len() as i32);
        for (kind, value) in &stack.components.added {
            w.varint(*kind);
            w.bytes(value);
        }
        for kind in &stack.components.removed {
            w.varint(*kind);
        }
    }

    /// `Ingredient.display`: тег целиком или перечень предметов вместе с тем, что от них остается.
    fn ingredient(&self, w: &mut Writer, value: &Value) -> Result<(), String> {
        if let Some(tag) = value.as_str().and_then(|s| s.strip_prefix('#')) {
            w.varint(self.types.tag);
            w.string(&full_id(tag));
            return Ok(());
        }
        let one = std::slice::from_ref(value);
        let list = value.as_array().map_or(one, Vec::as_slice);
        w.varint(self.types.composite);
        w.varint(list.len() as i32);
        for name in list {
            let item = self.parser.item(name)?;
            match self.remainders.iter().find(|r| r.0 == item) {
                Some(&(_, left)) => {
                    w.varint(self.types.with_remainder);
                    self.item(w, item);
                    self.stack(w, &Stack::new(left, 1));
                }
                None => self.item(w, item),
            }
        }
        Ok(())
    }

    /// Все записи одного файла рецепта; у переделки их по одной на число материала.
    pub fn add(&mut self, name: &str, json: &Value) -> Result<(), String> {
        let kind = name_of(&json["type"])?;
        match kind.as_str() {
            "minecraft:crafting_shaped" => self.shaped(name, json),
            "minecraft:crafting_shapeless" => self.shapeless(name, json),
            "minecraft:crafting_transmute" => self.transmute(name, json),
            "minecraft:crafting_dye" => self.dye(name, json),
            "minecraft:crafting_imbue" => self.imbue(name, json),
            "minecraft:smelting" => {
                self.cooking(name, json, Some(Book::Furnace), "furnace", "furnace_", 200)
            }
            "minecraft:blasting" => {
                let book = Some(Book::Blast);
                self.cooking(name, json, book, "blast_furnace", "blast_furnace_", 100)
            }
            "minecraft:smoking" => {
                self.cooking(name, json, Some(Book::Smoker), "smoker", "smoker_", 100)
            }
            "minecraft:campfire_cooking" => {
                self.cooking(name, json, None, "campfire", "campfire", 100)
            }
            "minecraft:stonecutting" => self.stonecutting(name, json),
            "minecraft:smithing_transform" | "minecraft:smithing_trim" => self.smithing(name, json),
            // особые рецепты в книге не показываются
            _ => Ok(()),
        }
    }

    /// Книга верстака и раздел в ней по `category` данных.
    fn crafting_shelf(json: &Value) -> (Option<Book>, &'static str) {
        let category = match json["category"].as_str() {
            Some("building") => "crafting_building_blocks",
            Some("redstone") => "crafting_redstone",
            Some("equipment") => "crafting_equipment",
            _ => "crafting_misc",
        };
        (Some(Book::Crafting), category)
    }

    fn push(
        &mut self,
        name: &str,
        json: &Value,
        (book, category): (Option<Book>, &str),
        layout: Layout,
        display: Writer,
        needs: &[&Value],
    ) -> Result<(), String> {
        let mut tail = Writer::new();
        match json["group"].as_str().filter(|g| !g.is_empty()) {
            Some(group) => {
                let next = self.groups.len() as i32;
                let id = *self.groups.entry(group.to_string()).or_insert(next);
                tail.varint(id + 1);
            }
            None => tail.varint(0),
        }
        let category = format!("minecraft:{category}");
        tail.varint(
            self.parser
                .registries
                .id("recipe_book_category", &category)?,
        );
        tail.bool(true);
        tail.varint(needs.len() as i32);
        for value in needs {
            self.holders(&mut tail, value)?;
        }
        self.entries.push(Entry {
            name: name.to_string(),
            book,
            layout,
            notify: json["show_notification"].as_bool().unwrap_or(true),
            display: display.into_vec(),
            tail: tail.into_vec(),
        });
        Ok(())
    }

    /// Начало картинки вида `recipe_display`.
    fn display(&self, name: &str) -> Result<Writer, String> {
        let mut w = Writer::new();
        let id = format!("minecraft:{name}");
        w.varint(self.parser.registries.id("recipe_display", &id)?);
        Ok(w)
    }

    fn shaped(&mut self, name: &str, json: &Value) -> Result<(), String> {
        let rows = json["pattern"].as_array().ok_or("нет pattern")?;
        let rows: Vec<Vec<char>> = rows
            .iter()
            .map(|r| r.as_str().unwrap_or("").chars().collect())
            .collect();
        // пустые края узора ваниль отрезает
        let used = |c: &char| *c != ' ';
        let left = rows.iter().filter_map(|r| r.iter().position(used)).min();
        let right = rows.iter().filter_map(|r| r.iter().rposition(used)).max();
        let top = rows.iter().position(|r| r.iter().any(used));
        let bottom = rows.iter().rposition(|r| r.iter().any(used));
        let (Some(left), Some(right), Some(top), Some(bottom)) = (left, right, top, bottom) else {
            return Err(format!("пустой узор {name}"));
        };
        let width = right - left + 1;
        let mut display = self.display("crafting_shaped")?;
        display.varint(width as i32);
        display.varint((bottom - top + 1) as i32);
        display.varint((width * (bottom - top + 1)) as i32);
        let mut cells = Vec::new();
        let mut needs = Vec::new();
        for row in &rows[top..=bottom] {
            for x in left..=right {
                let Some(symbol) = row.get(x).filter(|c| used(c)) else {
                    display.varint(self.types.empty);
                    cells.push(None);
                    continue;
                };
                let value = &json["key"][symbol.to_string()];
                self.ingredient(&mut display, value)?;
                cells.push(Some(self.ids(value)?));
                needs.push(value);
            }
        }
        self.stack(&mut display, &self.parser.result(&json["result"])?);
        self.station(&mut display, "crafting_table")?;
        let layout = Layout::Shaped { width, cells };
        self.push(
            name,
            json,
            Self::crafting_shelf(json),
            layout,
            display,
            &needs,
        )
    }

    fn shapeless(&mut self, name: &str, json: &Value) -> Result<(), String> {
        let parts = json["ingredients"].as_array().ok_or("нет ingredients")?;
        let mut display = self.display("crafting_shapeless")?;
        display.varint(parts.len() as i32);
        for value in parts {
            self.ingredient(&mut display, value)?;
        }
        self.stack(&mut display, &self.parser.result(&json["result"])?);
        self.station(&mut display, "crafting_table")?;
        let ids = parts
            .iter()
            .map(|v| self.ids(v))
            .collect::<Result<_, _>>()?;
        let needs: Vec<&Value> = parts.iter().collect();
        let layout = Layout::Shapeless(ids);
        self.push(
            name,
            json,
            Self::crafting_shelf(json),
            layout,
            display,
            &needs,
        )
    }

    fn transmute(&mut self, name: &str, json: &Value) -> Result<(), String> {
        let count = &json["material_count"];
        let bound = |v: &Value, other| v.as_u64().map_or(other, |n| n as usize);
        let (low, high) = match count.as_u64() {
            Some(exact) => (exact as usize, exact as usize),
            None if count.is_object() => (bound(&count["min"], 1), bound(&count["max"], 8)),
            None => (1, 1),
        };
        let (input, material) = (&json["input"], &json["material"]);
        let result = self.parser.result(&json["result"])?;
        // требования у всех записей общие: с наибольшим числом материала
        let mut needs = vec![input];
        needs.extend(std::iter::repeat_n(material, high));
        for materials in low..=high {
            let mut display = self.display("crafting_shapeless")?;
            display.varint(materials as i32 + 1);
            self.ingredient(&mut display, input)?;
            for _ in 0..materials {
                self.ingredient(&mut display, material)?;
            }
            let mut made = result.clone();
            if json["add_material_count_to_result"] == true {
                made.count += materials as i32;
            }
            self.stack(&mut display, &made);
            self.station(&mut display, "crafting_table")?;
            let mut parts = vec![self.ids(input)?];
            for _ in 0..materials {
                parts.push(self.ids(material)?);
            }
            let layout = Layout::Shapeless(parts);
            let shelf = Self::crafting_shelf(json);
            self.push(name, json, shelf, layout, display, &needs)?;
        }
        Ok(())
    }

    /// Перекраска: в книге краситель берется любой, у кого есть цвет, а итог показан крашеным.
    fn dye(&mut self, name: &str, json: &Value) -> Result<(), String> {
        let (target, dye) = (&json["target"], &json["dye"]);
        let mut colored = Writer::new();
        colored.varint(self.types.only_with_component);
        self.ingredient(&mut colored, dye)?;
        colored.varint(self.dye_component);
        let colored = colored.into_vec();
        let mut display = self.display("crafting_shapeless")?;
        display.varint(2);
        self.ingredient(&mut display, target)?;
        display.bytes(&colored);
        display.varint(self.types.dyed);
        display.bytes(&colored);
        self.ingredient(&mut display, target)?;
        self.station(&mut display, "crafting_table")?;
        let layout = Layout::Shapeless(vec![self.ids(target)?, self.ids(dye)?]);
        let shelf = Self::crafting_shelf(json);
        self.push(name, json, shelf, layout, display, &[target, dye])
    }

    /// Восемь предметов вокруг зелья пропитываются им.
    fn imbue(&mut self, name: &str, json: &Value) -> Result<(), String> {
        let (material, source) = (&json["material"], &json["source"]);
        let around: Vec<&Value> = (0..9)
            .map(|i| if i == 4 { source } else { material })
            .collect();
        let mut display = self.display("crafting_shaped")?;
        display.varint(3);
        display.varint(3);
        display.varint(9);
        let mut cells = Vec::new();
        for (i, value) in around.iter().enumerate() {
            if i == 4 {
                display.varint(self.types.with_any_potion);
            }
            self.ingredient(&mut display, value)?;
            cells.push(Some(self.ids(value)?));
        }
        display.varint(self.types.with_any_potion);
        self.stack(&mut display, &self.parser.result(&json["result"])?);
        self.station(&mut display, "crafting_table")?;
        let layout = Layout::Shaped { width: 3, cells };
        self.push(
            name,
            json,
            Self::crafting_shelf(json),
            layout,
            display,
            &around,
        )
    }

    fn cooking(
        &mut self,
        name: &str,
        json: &Value,
        book: Option<Book>,
        station: &str,
        prefix: &str,
        time: i64,
    ) -> Result<(), String> {
        let input = &json["ingredient"];
        let mut display = self.display("furnace")?;
        self.ingredient(&mut display, input)?;
        display.varint(self.types.any_fuel);
        self.stack(&mut display, &self.parser.result(&json["result"])?);
        self.station(&mut display, station)?;
        display.varint(json["cookingtime"].as_i64().unwrap_or(time) as i32);
        display.f32(json["experience"].as_f64().unwrap_or(0.0) as f32);
        // у костра раздел один, у печей еда, блоки и прочее
        let category = match book {
            Some(_) => format!("{prefix}{}", json["category"].as_str().unwrap_or("misc")),
            None => prefix.to_string(),
        };
        let layout = match book {
            Some(_) => Layout::Cooking(self.ids(input)?),
            None => Layout::None,
        };
        self.push(name, json, (book, &category), layout, display, &[input])
    }

    fn stonecutting(&mut self, name: &str, json: &Value) -> Result<(), String> {
        let input = &json["ingredient"];
        let mut display = self.display("stonecutter")?;
        self.ingredient(&mut display, input)?;
        self.stack(&mut display, &self.parser.result(&json["result"])?);
        self.station(&mut display, "stonecutter")?;
        let shelf = (None, "stonecutter");
        self.push(name, json, shelf, Layout::None, display, &[input])
    }

    fn smithing(&mut self, name: &str, json: &Value) -> Result<(), String> {
        let parts = ["template", "base", "addition"].map(|key| json.get(key));
        let mut display = self.display("smithing")?;
        for part in parts {
            match part {
                Some(value) => self.ingredient(&mut display, value)?,
                None => display.varint(self.types.empty),
            }
        }
        if json.get("pattern").is_some() {
            let pattern = name_of(&json["pattern"])?;
            let (Some(base), Some(addition)) = (parts[1], parts[2]) else {
                return Err(format!("отделке {name} не хватает частей"));
            };
            display.varint(self.types.smithing_trim);
            self.ingredient(&mut display, base)?;
            self.ingredient(&mut display, addition)?;
            // запись реестра передается номером плюс один
            let id = self.parser.registries.id("trim_pattern", &pattern)?;
            display.varint(id + 1);
        } else {
            self.stack(&mut display, &self.parser.result(&json["result"])?);
        }
        self.station(&mut display, "smithing_table")?;
        let needs: Vec<&Value> = parts.into_iter().flatten().collect();
        let shelf = (None, "smithing");
        self.push(name, json, shelf, Layout::None, display, &needs)
    }
}
