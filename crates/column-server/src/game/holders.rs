//! Особые ящики для воронок: ваза, полка, полка с книгами, варочная стойка, крафтер,
//! проигрыватель и компостер. Здесь то, чем они отличаются от обычного списка `Items`, и что
//! меняется в мире, когда меняется их содержимое.

use std::collections::BTreeMap;
use std::sync::Arc;

use column_protocol::clientbound::play;
use column_worldgen::features::level::BlockView;
use column_worldgen::fxhash::FxHashSet;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::{ChunkPos, ChunkService, EditView};

use super::Game;
use super::actions::chunk_of_block;
use super::containers::{read_items, write_items};
use crate::hopper::{Bin, Kind};
use crate::items::{Items, Stack};
use crate::placement::{self, Pos};

/// Уровень компостера, на котором он ждет превращения в муку, и уровень с готовой мукой.
const COMPOSTED: u8 = 7;
const BONE_MEAL: u8 = 8;
/// События уровня: компостер зашуршал, проигрыватель заиграл и умолк.
const COMPOSTER_FILLED: i32 = 1500;
const SONG_STARTED: i32 = 1010;
pub(super) const SONG_STOPPED: i32 = 1011;
/// Сколько тиков проигрыватель уже играет; поле есть только пока звучит песня.
const PLAYING: &str = "ticks_since_song_started";

/// Играющие проигрыватели и тики их песен.
#[derive(Default)]
pub(super) struct Songs(BTreeMap<Pos, i64>);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Holder {
    Pot,
    Shelf,
    Bookshelf,
    Brewing,
    Crafter,
    Jukebox,
    Composter,
}

impl Holder {
    pub fn of(kind: &str) -> Option<Self> {
        Some(match kind {
            "decorated_pot" => Self::Pot,
            "shelf" => Self::Shelf,
            "chiseled_book_shelf" => Self::Bookshelf,
            "brewing_stand" => Self::Brewing,
            "crafter" => Self::Crafter,
            "jukebox" => Self::Jukebox,
            "composter" => Self::Composter,
            _ => return None,
        })
    }

    pub fn size(self) -> usize {
        match self {
            Self::Pot | Self::Jukebox | Self::Composter => 1,
            Self::Shelf => 3,
            Self::Brewing => 5,
            Self::Bookshelf => 6,
            Self::Crafter => 9,
        }
    }

    /// Поле с единственной стопкой вместо списка `Items`.
    pub fn single_field(self) -> Option<&'static str> {
        match self {
            Self::Pot => Some("item"),
            Self::Jukebox => Some("RecordItem"),
            _ => None,
        }
    }

    /// Слоты из данных блока.
    pub fn read(self, table: &Items, nbt: Option<&Tag>) -> Vec<Option<Stack>> {
        match self.single_field() {
            Some(field) => {
                let stack = nbt.and_then(|n| n.get(field)).and_then(|t| table.read(t));
                vec![stack.map(|(_, stack)| stack)]
            }
            None => read_items(table, nbt, self.size()),
        }
    }
}

/// Меняет поля данных блока; `None` убирает поле.
fn set_fields(view: &mut EditView, pos: Pos, changes: Vec<(&str, Option<Tag>)>) {
    let mut fields = match view.block_entity(pos).as_deref() {
        Some(Tag::Compound(fields)) => fields.clone(),
        _ => Vec::new(),
    };
    for (name, value) in changes {
        fields.retain(|(field, _)| field != name);
        if let Some(value) = value {
            fields.push((name.to_string(), value));
        }
    }
    view.set_block_entity(pos, Arc::new(Tag::Compound(fields)));
}

/// Записывает единственную стопку в поле `name`, как ее пишет ваниль: без номера слота.
pub(super) fn write_single(
    table: &Items,
    view: &mut EditView,
    pos: Pos,
    name: &str,
    stack: Option<&Stack>,
) {
    let value = stack.map(|stack| match table.write(0, stack) {
        Tag::Compound(fields) => {
            Tag::Compound(fields.into_iter().filter(|(f, _)| f != "Slot").collect())
        }
        other => other,
    });
    set_fields(view, pos, vec![(name, value)]);
}

impl Game<'_> {
    /// Уровень компостера.
    fn compost_level(&self, pos: Pos) -> u8 {
        let reg = &self.shared.world.blocks.reg;
        reg.property(self.block(pos), "level")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }

    /// Ящик этого блока; `None`, если чанк не готов.
    pub(super) fn holder_bin(
        &mut self,
        holder: Holder,
        pos: Pos,
        service: &ChunkService,
    ) -> Option<Bin> {
        if holder == Holder::Composter {
            let goods = &self.shared.goods;
            return Some(match self.compost_level(pos) {
                BONE_MEAL => Bin::new(Kind::Composted, vec![Some(Stack::new(goods.bone_meal, 1))]),
                // полный компостер пока перерабатывает: ни положить, ни взять
                COMPOSTED => Bin::new(Kind::Compost, Vec::new()),
                _ => Bin::new(Kind::Compost, vec![None]),
            });
        }
        self.unpack_loot(pos, holder.size(), service);
        let nbt = self.block_entity_at(pos)?;
        let slots = holder.read(&self.shared.item_table, nbt.as_deref());
        let kind = match holder {
            Holder::Bookshelf => Kind::Bookshelf,
            Holder::Brewing => Kind::Brewing,
            Holder::Jukebox => Kind::Jukebox,
            Holder::Crafter => {
                let mask = match nbt.as_deref().and_then(|n| n.get("disabled_slots")) {
                    Some(Tag::IntArray(slots)) => slots.iter().fold(0, |m, &s| m | 1 << (s & 15)),
                    _ => 0,
                };
                Kind::Crafter(mask)
            }
            _ => Kind::Plain,
        };
        Some(Bin::new(kind, slots))
    }

    /// Записывает ящик обратно и меняет все, что зависит от содержимого.
    pub(super) fn store_holder(
        &mut self,
        holder: Holder,
        pos: Pos,
        bin: Bin,
        service: &ChunkService,
    ) {
        if holder == Holder::Composter {
            self.store_compost(pos, &bin, service);
            return;
        }
        let shared = self.shared;
        let random = &mut self.random;
        let result = service.edit(chunk_of_block(pos), |view| {
            let data = &shared.world.blocks;
            let table = &shared.item_table;
            let state = view.get(pos.0, pos.1, pos.2);
            let with = |state, property: &str, value: &str| {
                data.reg
                    .with_property(state, property, value)
                    .unwrap_or(state)
            };
            let flag = |on: bool| if on { "true" } else { "false" };
            let before = holder.read(table, view.block_entity(pos).as_deref());
            match holder.single_field() {
                Some(field) => write_single(table, view, pos, field, bin.slots[0].as_ref()),
                None => write_items(table, view, pos, &bin.slots),
            }
            match holder {
                Holder::Jukebox => {
                    let record = bin.slots[0].as_ref();
                    // пометка игры нужна до смены состояния: соседи сразу спросят сигнал
                    let since = record.map(|_| Tag::Long(0));
                    set_fields(view, pos, vec![(PLAYING, since)]);
                    let new = with(state, "has_record", flag(record.is_some()));
                    if new != state {
                        placement::replace(data, view, pos, new, random);
                    }
                    let song = record.and_then(|s| shared.goods.records.get(&s.item));
                    match song {
                        Some(record) => view.level_event(pos, SONG_STARTED, record.song),
                        None => view.level_event(pos, SONG_STOPPED, 0),
                    }
                }
                Holder::Bookshelf => {
                    let changed = (0..bin.slots.len()).find(|&i| before[i] != bin.slots[i]);
                    if let Some(slot) = changed {
                        let last = Tag::Int(slot as i32);
                        set_fields(view, pos, vec![("last_interacted_slot", Some(last))]);
                    }
                    let new = bin.slots.iter().enumerate().fold(state, |state, (i, s)| {
                        let property = format!("slot_{i}_occupied");
                        with(state, &property, flag(s.is_some()))
                    });
                    if new != state {
                        placement::replace(data, view, pos, new, random);
                    }
                }
                _ => {}
            }
            placement::contents_changed(data, view, pos, random);
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
        if holder == Holder::Jukebox {
            match bin.slots[0] {
                Some(_) => self.songs.0.insert(pos, 0),
                None => self.songs.0.remove(&pos),
            };
        }
        if holder == Holder::Shelf {
            // вещи на полке клиент рисует сам
            self.show_block_entity(pos);
        }
    }

    /// Песни загруженного чанка продолжаются с того же места.
    pub(super) fn wake_songs(&mut self, chunk: ChunkPos) {
        let Some(cached) = self.slots.get(&chunk).and_then(|s| s.chunk.clone()) else {
            return;
        };
        for (&pos, nbt) in &cached.full.chunk.block_entity_nbt {
            if let Some(since) = nbt.get(PLAYING).and_then(Tag::as_long) {
                self.songs.0.insert(pos, since);
            }
        }
    }

    pub(super) fn forget_songs(&mut self, chunks: &FxHashSet<ChunkPos>) {
        self.songs
            .0
            .retain(|&pos, _| !chunks.contains(&chunk_of_block(pos)));
    }

    /// `JukeboxSongPlayer.tick`: доигранная песня умолкает, и сигнал проигрывателя гаснет.
    pub(super) fn tick_songs(&mut self, service: &ChunkService) {
        let playing: Vec<(Pos, i64)> = self.songs.0.iter().map(|(&p, &t)| (p, t)).collect();
        for (pos, since) in playing {
            if !super::ticking(&self.slots, chunk_of_block(pos)) {
                continue;
            }
            let length = self.block_entity_at(pos).flatten().and_then(|nbt| {
                nbt.get(PLAYING)?;
                let id = nbt.get("RecordItem")?.get("id")?.as_str()?;
                let item = self.shared.item_table.id(id)?;
                Some(self.shared.goods.records.get(&item)?.ticks)
            });
            let Some(length) = length else {
                // проигрыватель сломан или пластинку вынули
                self.songs.0.remove(&pos);
                continue;
            };
            // еще секунда тишины после конца песни
            if since >= length + 20 {
                self.songs.0.remove(&pos);
                self.edit_song(pos, None, service);
                continue;
            }
            self.songs.0.insert(pos, since + 1);
            if (since + 1) % 20 == 0 {
                self.edit_song(pos, Some(since + 1), service);
            }
        }
    }

    /// Записывает, сколько играет песня; `None`: доиграла.
    fn edit_song(&mut self, pos: Pos, since: Option<i64>, service: &ChunkService) {
        let shared = self.shared;
        let random = &mut self.random;
        let result = service.edit(chunk_of_block(pos), |view| {
            set_fields(view, pos, vec![(PLAYING, since.map(Tag::Long))]);
            if since.is_none() {
                view.level_event(pos, SONG_STOPPED, 0);
                placement::signal_changed(&shared.world.blocks, view, pos, random);
            }
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }

    /// Поставленный блок берет свое из предмета (`BlockItem.updateBlockEntityComponents`).
    pub(super) fn apply_item_data(&mut self, pos: Pos, stack: &Stack, service: &ChunkService) {
        let fields = self
            .shared
            .item_table
            .block_fields(self.kind_at(pos), stack);
        let fields: Vec<_> = fields.into_iter().map(|(n, v)| (n, Some(v))).collect();
        // маяк и проводник без своих данных после перезагрузки чанка не нашлись бы
        let ticking = matches!(self.kind_at(pos), "beacon" | "conduit");
        if fields.is_empty() && !ticking {
            return;
        }
        let result = service.edit(chunk_of_block(pos), |view| set_fields(view, pos, fields));
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
        // с содержимым печь и стойка начинают работать сразу
        self.watch_furnace(pos);
        self.watch_stand(pos);
        let state = self.block(pos);
        let blocks = &self.shared.world.blocks;
        let block = blocks.reg.block_index_of(state);
        if let Some(Some(nbt)) = self.block_entity_at(pos)
            && let Some(shown) = self.shared.encoder.drawn(block, Some(&nbt))
            && let Some(kind) = self.shared.encoder.block_entity_kind(blocks, state)
        {
            let data = play::block_entity_data(pos, kind, &shown);
            self.send_to_viewers(chunk_of_block(pos), &data, None);
        }
    }

    /// Отправляет смотрящим то, что клиент показывает из данных блока, если показывает.
    pub(super) fn show_block_entity_data(&mut self, pos: Pos) {
        let state = self.block(pos);
        let Some(nbt) = self.block_entity_at(pos) else {
            return;
        };
        let blocks = &self.shared.world.blocks;
        let block = blocks.reg.block_index_of(state);
        if let Some(shown) = self.shared.encoder.shown(block, nbt.as_deref())
            && let Some(kind) = self.shared.encoder.block_entity_kind(blocks, state)
        {
            let data = play::block_entity_data(pos, kind, &shown);
            self.send_to_viewers(chunk_of_block(pos), &data, None);
        }
    }

    /// Отправляет смотрящим данные блока.
    fn show_block_entity(&mut self, pos: Pos) {
        let state = self.block(pos);
        let Some(Some(nbt)) = self.block_entity_at(pos) else {
            return;
        };
        let blocks = &self.shared.world.blocks;
        if let Some(kind) = self.shared.encoder.block_entity_kind(blocks, state) {
            let data = play::block_entity_data(pos, kind, &nbt);
            self.send_to_viewers(chunk_of_block(pos), &data, None);
        }
    }

    /// Положенное в компостер с некоторым шансом поднимает уровень (`ComposterBlock.addItem`),
    /// забранная мука опустошает его.
    fn store_compost(&mut self, pos: Pos, bin: &Bin, service: &ChunkService) {
        let level = self.compost_level(pos);
        let next = match bin.kind {
            Kind::Composted if bin.slots[0].is_none() => Some(0),
            Kind::Compost => {
                let Some(Some(stack)) = bin.slots.first() else {
                    return;
                };
                let goods = &self.shared.goods;
                let chance = goods.compost.get(&stack.item).copied().unwrap_or(0.0);
                let fills =
                    level == 0 && chance > 0.0 || self.random.next_double() < f64::from(chance);
                fills.then(|| level + 1)
            }
            _ => return,
        };
        let shared = self.shared;
        let random = &mut self.random;
        let result = service.edit(chunk_of_block(pos), |view| {
            let data = &shared.world.blocks;
            let state = view.get(pos.0, pos.1, pos.2);
            if let Some(level) = next {
                let new = data.reg.with_property(state, "level", &level.to_string());
                placement::replace(data, view, pos, new.unwrap_or(state), random);
                if level == COMPOSTED {
                    let block = data.reg.block_index_of(state);
                    view.schedule_block_tick(pos.0, pos.1, pos.2, block, 20);
                }
            }
            if bin.kind == Kind::Compost {
                view.level_event(pos, COMPOSTER_FILLED, i32::from(next.is_some()));
            }
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }
}
