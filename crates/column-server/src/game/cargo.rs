//! Груз вагонеток и лодок с сундуком (`ContainerEntity`): слоты и таблица добычи постройки.

use column_protocol::text::Text;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;

use super::Game;
use super::containers::read_items;
use crate::items::{Items, Stack};
use crate::placement::Pos;

pub(super) struct Cargo {
    pub items: Vec<Option<Stack>>,
    /// Таблица добычи и зерно: раскладываются при первом обращении к грузу.
    loot: Option<(String, i64)>,
}

impl Cargo {
    /// Поля записи сущности, за которые отвечает груз.
    pub(super) const OWN: [&str; 3] = ["Items", "LootTable", "LootTableSeed"];

    pub(super) fn load(table: &Items, record: Option<&Tag>, size: usize) -> Self {
        let text = |name| record.and_then(|r| r.get(name));
        let loot = text("LootTable").and_then(Tag::as_str).map(|loot| {
            let seed = text("LootTableSeed").and_then(Tag::as_long);
            (loot.to_string(), seed.unwrap_or(0))
        });
        Self {
            items: read_items(table, record, size),
            loot,
        }
    }

    /// Дописывает груз в запись сущности.
    pub(super) fn save(&self, table: &Items, fields: &mut Vec<(String, Tag)>) {
        if let Some((loot, seed)) = &self.loot {
            fields.push(("LootTable".into(), Tag::String(loot.clone())));
            if *seed != 0 {
                fields.push(("LootTableSeed".into(), Tag::Long(*seed)));
            }
            return;
        }
        let stacks = self.items.iter().enumerate();
        let list = stacks
            .filter_map(|(i, s)| Some(table.write(i, s.as_ref()?)))
            .collect();
        fields.push(("Items".into(), Tag::List(list)));
    }

    /// `getRedstoneSignalFromContainer`; `None`, пока добыча не разложена.
    pub(super) fn signal(&self, table: &Items) -> Option<u8> {
        if self.loot.is_some() {
            return None;
        }
        let total: f32 = self
            .items
            .iter()
            .flatten()
            .map(|s| s.count as f32 / table.max_stack(s) as f32)
            .sum();
        let total = total / self.items.len().max(1) as f32;
        Some((total * 14.0).floor() as u8 + u8::from(total > 0.0))
    }
}

impl Game<'_> {
    /// Заголовок окна груза: свое имя сущности или название ее вида.
    pub(super) fn cargo_title(&self, entity: i32) -> Option<Tag> {
        let (name, record) = match self.carts.get(&entity) {
            Some(cart) => (&cart.name, &cart.record),
            None => {
                let boat = self.boats.get(&entity)?;
                (&boat.kind, &boat.record)
            }
        };
        let custom = record.iter().find(|f| f.0 == "CustomName");
        Some(custom.map(|f| f.1.clone()).unwrap_or_else(|| {
            let key = format!("entity.minecraft.{}", name.trim_start_matches("minecraft:"));
            Text::translate(key, Vec::new()).tag()
        }))
    }

    pub(super) fn cargo(&self, entity: i32) -> Option<&Cargo> {
        match self.carts.get(&entity) {
            Some(cart) => cart.cargo.as_ref(),
            None => self.boats.get(&entity)?.cargo.as_ref(),
        }
    }

    pub(super) fn cargo_mut(&mut self, entity: i32) -> Option<&mut Cargo> {
        match self.carts.get_mut(&entity) {
            Some(cart) => cart.cargo.as_mut(),
            None => self.boats.get_mut(&entity)?.cargo.as_mut(),
        }
    }

    /// Коробка сущности с грузом.
    pub(super) fn cargo_bounds(&self, entity: i32) -> Option<([f64; 3], [f64; 3])> {
        match self.carts.get(&entity) {
            Some(cart) => cart.cargo.is_some().then(|| cart.bounds()),
            None => {
                let boat = self.boats.get(&entity)?;
                boat.cargo.is_some().then(|| boat.bounds())
            }
        }
    }

    /// Сущности с грузом, что занимают клетку: к ним обращаются воронки (`getContainerAt`).
    pub(super) fn cargo_at(&self, pos: Pos) -> Vec<i32> {
        let low = [pos.0, pos.1, pos.2].map(f64::from);
        let high = low.map(|v| v + 1.0);
        let wide = (low.map(|v| v - 2.0), high.map(|v| v + 1.0));
        let mut found = self.carts.around(wide.0, wide.1);
        found.extend(self.boats.around(wide.0, wide.1));
        found.retain(|&entity| {
            self.cargo_bounds(entity)
                .is_some_and(|(min, max)| (0..3).all(|a| min[a] < high[a] && max[a] > low[a]))
        });
        found
    }

    /// `unpackChestVehicleLootTable`: добыча постройки раскладывается при первом обращении.
    pub(super) fn unpack_cargo(&mut self, entity: i32) {
        let shared = self.shared;
        let fresh = self.random.next_long();
        let Some((low, high)) = self.cargo_bounds(entity) else {
            return;
        };
        let explore = self.explorer(std::array::from_fn(|i| (low[i] + high[i]) / 2.0));
        let Some(cargo) = self.cargo_mut(entity) else {
            return;
        };
        if !cargo
            .loot
            .as_ref()
            .is_some_and(|(table, _)| shared.loot.has(table))
        {
            return;
        }
        if let Some((table, seed)) = cargo.loot.take() {
            let seed = if seed == 0 { fresh } else { seed };
            let items = &shared.item_table;
            shared
                .loot
                .fill(items, &table, seed, None, Some(&explore), &mut cargo.items);
        }
    }

    /// `Containers.dropContents` для груза уничтоженной сущности.
    pub(super) fn spill_cargo(&mut self, position: [f64; 3], cargo: Cargo) {
        let shared = self.shared;
        let cell = (
            position[0].floor() as i32,
            position[1].floor() as i32,
            position[2].floor() as i32,
        );
        let mut items = cargo.items;
        if let Some((table, seed)) = cargo.loot
            && shared.loot.has(&table)
        {
            let seed = if seed == 0 {
                self.random.next_long()
            } else {
                seed
            };
            let explore = self.explorer(position);
            let items_table = &shared.item_table;
            shared
                .loot
                .fill(items_table, &table, seed, None, Some(&explore), &mut items);
        }
        for stack in items.into_iter().flatten() {
            self.drop_contents(cell, stack);
        }
    }
}
