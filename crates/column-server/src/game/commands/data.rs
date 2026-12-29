//! Команда `/data` и доступ к тем же данным для `execute`.

use std::sync::Arc;

use column_protocol::text::Text;
use column_worldgen::nbt::Tag;

use super::{Dimensions, Found, Other, Outcome, Source, error, translate};
use crate::command::data::{Change, DataCommand, Origin, Target};
use crate::command::nbt_path::{self, Path};
use crate::command::pretty::{self, pretty};
use crate::game::actions::{HOTBAR, chunk_of_block};
use crate::placement::Pos;

/// Найденный носитель данных (`DataAccessor`).
#[derive(Clone)]
pub(super) enum Holder {
    Block { game: usize, pos: Pos },
    Entity(Box<Found>),
    Storage(String),
}

fn compound() -> Tag {
    Tag::Compound(Vec::new())
}

fn merge(into: &mut Tag, other: &Tag) {
    let (Tag::Compound(fields), Tag::Compound(added)) = (into, other) else {
        return;
    };
    for (name, value) in added {
        match fields.iter_mut().find(|(n, _)| n == name) {
            Some((_, own @ Tag::Compound(_))) if matches!(value, Tag::Compound(_)) => {
                merge(own, value);
            }
            Some((_, own)) => *own = value.clone(),
            None => fields.push((name.clone(), value.clone())),
        }
    }
}

/// `path ...` на этом пути ничего не нашлось.
fn missing(path: nbt_path::Missing) -> Text {
    translate("arguments.nbtpath.nothing_found", vec![path.into()])
}

fn unchanged() -> Text {
    error("commands.data.merge.failed")
}

/// Строка значения для `modify ... string`.
fn as_text(tag: &Tag) -> Result<String, Text> {
    if let Tag::String(text) = tag {
        return Ok(text.clone());
    }
    match pretty::number(tag) {
        Some((value, suffix)) => Ok(value + suffix),
        None => {
            let key = "commands.data.modify.expected_value";
            Err(translate(key, vec![pretty(tag)]))
        }
    }
}

/// Часть строки; отрицательные места считаются с конца.
fn substring(text: &str, start: Option<i32>, end: Option<i32>) -> Result<String, Text> {
    let Some(start) = start else {
        return Ok(text.to_string());
    };
    let units: Vec<u16> = text.encode_utf16().collect();
    let length = units.len() as i64;
    let offset = |at: i32| match at {
        0.. => i64::from(at),
        _ => length + i64::from(at),
    };
    let (from, to) = (offset(start), end.map_or(length, offset));
    if from < 0 || to > length || from > to {
        let args = vec![from.to_string().into(), to.to_string().into()];
        return Err(translate("commands.data.modify.invalid_substring", args));
    }
    let part = &units[from as usize..to as usize];
    Ok(String::from_utf16_lossy(part))
}

/// Вставка в списки по пути (`NbtPath.insert`); сколько списков изменилось.
fn insert(path: &Path, data: &mut Tag, index: i32, items: &[Tag]) -> Result<usize, Text> {
    let mut count = 0;
    let mut failed = None;
    let empty = Tag::List(Vec::new());
    let done = path.each_or_create(data, &empty, &mut |target| {
        if failed.is_some() {
            return;
        }
        let Some(mut list) = nbt_path::elements(target) else {
            let key = "commands.data.modify.expected_list";
            failed = Some(translate(key, vec![pretty(target)]));
            return;
        };
        let mut at = match index {
            0.. => i64::from(index),
            _ => list.len() as i64 + i64::from(index) + 1,
        };
        let mut modified = false;
        for item in items {
            if !(0..=list.len() as i64).contains(&at) {
                let key = "commands.data.modify.invalid_index";
                failed = Some(translate(key, vec![at.to_string().into()]));
                return;
            }
            let mut next = list.clone();
            next.insert(at as usize, item.clone());
            // в числовой массив не числа не кладутся
            if nbt_path::put_elements(target, next.clone()) {
                list = next;
                at += 1;
                modified = true;
            }
        }
        count += usize::from(modified);
    });
    done.map_err(missing)?;
    match failed {
        Some(failed) => Err(failed),
        None => Ok(count),
    }
}

fn apply(change: Change, path: &Path, data: &mut Tag, items: &[Tag]) -> Result<usize, Text> {
    let at = match change {
        Change::Insert(index) => index,
        Change::Prepend => 0,
        Change::Append => -1,
        Change::Set => {
            let Some(last) = items.last() else {
                return Ok(0);
            };
            return path.set(data, last).map_err(missing);
        }
        Change::Merge => return merge_into(path, data, items),
    };
    insert(path, data, at, items)
}

fn merge_into(path: &Path, data: &mut Tag, items: &[Tag]) -> Result<usize, Text> {
    let expected = |tag: &Tag| {
        let key = "commands.data.modify.expected_object";
        translate(key, vec![pretty(tag)])
    };
    let mut combined = compound();
    for item in items {
        if !matches!(item, Tag::Compound(_)) {
            return Err(expected(item));
        }
        merge(&mut combined, item);
    }
    let mut count = 0;
    let mut failed = None;
    let done = path.each_or_create(data, &compound(), &mut |target| {
        if !matches!(target, Tag::Compound(_)) {
            failed.get_or_insert_with(|| expected(target));
            return;
        }
        let before = target.clone();
        merge(target, &combined);
        count += usize::from(!nbt_path::same(&before, target));
    });
    done.map_err(missing)?;
    match failed {
        Some(failed) => Err(failed),
        None => Ok(count),
    }
}

impl Dimensions<'_, '_> {
    pub(super) fn data_holder(&mut self, source: &Source, target: &Target) -> Result<Holder, Text> {
        Ok(match target {
            Target::Block(coords) => {
                let pos = self.loaded_block(source, source.game, coords)?;
                let game = &mut self.games[source.game];
                let state = game.block(pos);
                let blocks = &self.shared.world.blocks;
                let encoder = &self.shared.encoder;
                if encoder.block_entity_kind(blocks, state).is_none() {
                    return Err(error("commands.data.block.invalid"));
                }
                Holder::Block {
                    game: source.game,
                    pos,
                }
            }
            Target::Entity(selector) => {
                let found = self.entities(source, selector)?.remove(0);
                Holder::Entity(Box::new(found))
            }
            Target::Storage(id) => Holder::Storage(id.clone()),
        })
    }

    /// Файл хранилища пространства имен.
    fn stored_space(&self) -> impl FnOnce(&str) -> Option<Tag> + use<'_> {
        let saved = self.saved;
        move |space| {
            let found = saved?.dir.namespace_data(space, "command_storage");
            found.unwrap_or_else(|e| {
                eprintln!("хранилище {space} не прочитано: {e}");
                None
            })
        }
    }

    pub(super) fn read_data(&mut self, holder: &Holder) -> Tag {
        match holder {
            Holder::Block { game, pos } => self.block_data(*game, *pos),
            Holder::Entity(found) => self.entity_data(found),
            Holder::Storage(id) => {
                let load = self.stored_space();
                let mut storage = self.shared.storage.lock().expect("хранилище");
                storage.get(id, load)
            }
        }
    }

    /// `saveWithFullMetadata`: свои поля блока-сущности, ее вид и место.
    pub(super) fn block_data(&mut self, game: usize, pos: Pos) -> Tag {
        let service = self.services[game];
        let chunk = std::iter::once(chunk_of_block(pos)).collect();
        // работающие печи и стойки держат свежее содержимое у себя
        self.games[game].flush_furnaces(Some(&chunk), service);
        self.games[game].flush_stands(Some(&chunk), service);
        let found = &self.games[game];
        let state = found.block(pos);
        let mut fields = match found.block_entity_at(pos).flatten().as_deref() {
            Some(Tag::Compound(fields)) => fields.clone(),
            _ => Vec::new(),
        };
        let blocks = &self.shared.world.blocks;
        let kind = self.shared.encoder.block_entity_kind(blocks, state);
        let name = kind.and_then(|kind| {
            let mut entries = self.shared.registries.entries("block_entity_type");
            entries.find(|&(_, id)| id == kind).map(|(name, _)| name)
        });
        if let Some(name) = name {
            fields.push(("id".into(), Tag::String(name.to_string())));
        }
        for (axis, value) in [("x", pos.0), ("y", pos.1), ("z", pos.2)] {
            fields.push((axis.into(), Tag::Int(value)));
        }
        Tag::Compound(fields)
    }

    /// `NbtPredicate.getEntityTagToCompare`: запись сущности без вида.
    pub(super) fn entity_data(&self, found: &Found) -> Tag {
        let game = &self.games[found.game];
        match found.mob {
            None => {
                let Some((_, mut data)) = game.player_data(found.id) else {
                    return compound();
                };
                let table = &self.shared.item_table;
                let held = game.players.get(&found.id).and_then(|player| {
                    let slot = HOTBAR + player.held;
                    player.inventory[slot].as_ref()
                });
                if let (Tag::Compound(fields), Some(stack)) = (&mut data, held) {
                    let mut item = table.write(0, stack);
                    if let Tag::Compound(item) = &mut item {
                        item.retain(|(name, _)| name != "Slot");
                    }
                    fields.push(("SelectedItem".into(), item));
                }
                data
            }
            Some((entity, Other::Mob(_))) => {
                let Some(mob) = game.mobs.get(&entity) else {
                    return compound();
                };
                let kind = self.shared.kinds.get(mob.kind);
                let mut data = mob.save(kind, self.shared, game.dimension.id);
                if let Tag::Compound(fields) = &mut data {
                    fields.retain(|(name, _)| name != "id");
                }
                data
            }
            Some((entity, Other::Object(_))) => {
                let mut data = game.object_record(entity).unwrap_or_else(compound);
                if let Tag::Compound(fields) = &mut data {
                    fields.retain(|(name, _)| name != "id");
                }
                data
            }
            Some((_, Other::Dragon)) => {
                let words = [96, 64, 32, 0].map(|shift| (found.uuid >> shift) as i32);
                let position = found.position.map(Tag::Double).to_vec();
                Tag::Compound(vec![
                    ("UUID".into(), Tag::IntArray(words.to_vec())),
                    ("Pos".into(), Tag::List(position)),
                ])
            }
        }
    }

    pub(super) fn write_data(&mut self, holder: &Holder, data: Tag) -> Result<(), Text> {
        match holder {
            Holder::Block { game, pos } => self.write_block_data(*game, *pos, data),
            Holder::Entity(found) => {
                let Some((entity, other)) = found.mob else {
                    return Err(error("commands.data.entity.invalid"));
                };
                let game = &mut self.games[found.game];
                match other {
                    // дракона пока нечем перечитать из записи
                    Other::Dragon => {}
                    Other::Mob(_) => {
                        game.reload_mob(entity, &data);
                    }
                    Other::Object(_) => {
                        let old = game.discard_object(entity);
                        let id = old.as_ref().and_then(|record| record.get("id"));
                        if let (Some(id), Tag::Compound(mut fields)) = (id.cloned(), data) {
                            fields.push(("id".into(), id));
                            game.raise(&Tag::Compound(fields));
                        }
                    }
                }
            }
            Holder::Storage(id) => {
                let load = self.stored_space();
                let mut storage = self.shared.storage.lock().expect("хранилище");
                storage.set(id, data, load);
            }
        }
        Ok(())
    }

    /// `BlockInput.place`: данные команды в блок-сущность; `true`, если от них что-то изменилось.
    pub(super) fn apply_block_data(&mut self, game: usize, pos: Pos, data: &Tag) -> bool {
        let state = self.games[game].block(pos);
        let blocks = &self.shared.world.blocks;
        if self.shared.encoder.block_entity_kind(blocks, state).is_none() {
            return false;
        }
        let before = self.block_data(game, pos);
        self.write_block_data(game, pos, data.clone());
        !nbt_path::same(&before, &self.block_data(game, pos))
    }

    fn write_block_data(&mut self, game: usize, pos: Pos, data: Tag) {
        let Tag::Compound(mut fields) = data else {
            return;
        };
        fields.retain(|(name, _)| !matches!(name.as_str(), "id" | "x" | "y" | "z"));
        let service = self.services[game];
        let game = &mut self.games[game];
        let nbt = Arc::new(Tag::Compound(fields));
        let edited = service.edit(chunk_of_block(pos), |view| {
            view.set_block_entity(pos, nbt);
        });
        if let Some(((), edited)) = edited {
            game.publish(edited);
        }
        game.watch_furnace(pos);
        game.watch_stand(pos);
        game.show_block_entity_data(pos);
    }

    /// Чем ответить о прочитанном.
    fn queried(&self, holder: &Holder, data: &Tag) -> Text {
        let shown = pretty(data);
        match holder {
            Holder::Block { pos, .. } => {
                let mut args = place(*pos);
                args.push(shown);
                translate("commands.data.block.query", args)
            }
            Holder::Entity(found) => {
                let args = vec![self.display(found), shown];
                translate("commands.data.entity.query", args)
            }
            Holder::Storage(id) => {
                let args = vec![id.clone().into(), shown];
                translate("commands.data.storage.query", args)
            }
        }
    }

    fn scaled(&self, holder: &Holder, path: &Path, scale: f64, result: i32) -> Text {
        let path: Text = path.text.clone().into();
        let scale: Text = format!("{scale:.2}").into();
        let result: Text = result.to_string().into();
        match holder {
            Holder::Block { pos, .. } => {
                let mut args = vec![path];
                args.extend(place(*pos));
                args.extend([scale, result]);
                translate("commands.data.block.get", args)
            }
            Holder::Entity(found) => {
                let args = vec![path, self.display(found), scale, result];
                translate("commands.data.entity.get", args)
            }
            Holder::Storage(id) => {
                let args = vec![path, id.clone().into(), scale, result];
                translate("commands.data.storage.get", args)
            }
        }
    }

    fn modified(&self, holder: &Holder) -> Text {
        match holder {
            Holder::Block { pos, .. } => translate("commands.data.block.modified", place(*pos)),
            Holder::Entity(found) => {
                translate("commands.data.entity.modified", vec![self.display(found)])
            }
            Holder::Storage(id) => {
                translate("commands.data.storage.modified", vec![id.clone().into()])
            }
        }
    }

    /// Значения, которые называет `from`, `string` или `value`.
    fn origin(&mut self, source: &Source, origin: &Origin) -> Result<Vec<Tag>, Text> {
        let (target, path) = match origin {
            Origin::Value(value) => return Ok(vec![value.clone()]),
            Origin::From { source, path } => (source, path),
            Origin::Text { source, path, .. } => (source, path),
        };
        let holder = self.data_holder(source, target)?;
        let data = self.read_data(&holder);
        let found: Vec<Tag> = match path {
            Some(path) => {
                let found = path.get(&data).map_err(missing)?;
                found.into_iter().map(|tag| tag.into_owned()).collect()
            }
            None => vec![data],
        };
        let &Origin::Text { start, end, .. } = origin else {
            return Ok(found);
        };
        found
            .iter()
            .map(|tag| substring(&as_text(tag)?, start, end).map(Tag::String))
            .collect()
    }

    pub(super) fn data_command(&mut self, source: &Source, command: DataCommand) -> Outcome {
        match command {
            DataCommand::Get {
                target,
                path,
                scale,
            } => self.data_get(source, &target, path.as_ref(), scale),
            DataCommand::Merge { target, nbt } => {
                let holder = self.data_holder(source, &target)?;
                let old = self.read_data(&holder);
                let mut new = old.clone();
                merge(&mut new, &nbt);
                if nbt_path::same(&old, &new) {
                    return Err(unchanged());
                }
                self.write_data(&holder, new)?;
                let text = self.modified(&holder);
                self.report(source, text);
                Ok(1)
            }
            DataCommand::Remove { target, path } => {
                let holder = self.data_holder(source, &target)?;
                let mut data = self.read_data(&holder);
                let count = path.remove(&mut data);
                if count == 0 {
                    return Err(unchanged());
                }
                self.write_data(&holder, data)?;
                let text = self.modified(&holder);
                self.report(source, text);
                Ok(count as i32)
            }
            DataCommand::Modify {
                target,
                path,
                change,
                from,
            } => {
                let items = self.origin(source, &from)?;
                let holder = self.data_holder(source, &target)?;
                let mut data = self.read_data(&holder);
                let count = apply(change, &path, &mut data, &items)?;
                if count == 0 {
                    return Err(unchanged());
                }
                self.write_data(&holder, data)?;
                let text = self.modified(&holder);
                self.report(source, text);
                Ok(count as i32)
            }
        }
    }

    fn data_get(
        &mut self,
        source: &Source,
        target: &Target,
        path: Option<&Path>,
        scale: Option<f64>,
    ) -> Outcome {
        let holder = self.data_holder(source, target)?;
        let data = self.read_data(&holder);
        let Some(path) = path else {
            let text = self.queried(&holder, &data);
            self.tell(source, text);
            return Ok(1);
        };
        let found = path.get(&data).map_err(missing)?;
        let [tag] = found.as_slice() else {
            return Err(error("commands.data.get.multiple"));
        };
        let number = match tag.as_ref() {
            Tag::Byte(v) => Some(f64::from(*v)),
            Tag::Short(v) => Some(f64::from(*v)),
            Tag::Int(v) => Some(f64::from(*v)),
            Tag::Long(v) => Some(*v as f64),
            Tag::Float(v) => Some(f64::from(*v)),
            Tag::Double(v) => Some(*v),
            _ => None,
        };
        if let Some(scale) = scale {
            let Some(number) = number else {
                let args = vec![path.text.clone().into()];
                return Err(translate("commands.data.get.invalid", args));
            };
            let result = (number * scale).floor() as i32;
            let text = self.scaled(&holder, path, scale, result);
            self.tell(source, text);
            return Ok(result);
        }
        let result = match (number, tag.as_ref()) {
            (Some(number), _) => number.floor() as i32,
            (None, Tag::Compound(fields)) => fields.len() as i32,
            (None, Tag::String(text)) => text.encode_utf16().count() as i32,
            (None, other) => nbt_path::elements(other).map_or(0, |items| items.len() as i32),
        };
        let text = self.queried(&holder, tag);
        self.tell(source, text);
        Ok(result)
    }
}

/// Координаты блока доводами сообщения.
fn place(pos: Pos) -> Vec<Text> {
    [pos.0, pos.1, pos.2]
        .map(|v| v.to_string().into())
        .to_vec()
}
