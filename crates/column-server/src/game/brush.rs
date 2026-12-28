//! Кисть (`BrushItem`) и подозрительные блоки (`BrushableBlockEntity`): археология.

use std::sync::Arc;

use column_protocol::clientbound::play;
use column_worldgen::blocks::StateId;
use column_worldgen::features::level::BlockView;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use crate::advancements::Event;
use super::Game;
use super::actions::{chunk_of_block, eye_position};
use super::combat::Drawing;
use super::containers::BLOCKS_SOURCE;
use crate::items::Stack;
use crate::placement::{self, Pos, ray};

const BRUSH: &str = "minecraft:brush";
/// Сколько тиков можно водить кистью не отпуская.
const DURATION: i32 = 200;
/// Мазков на то, чтобы очистить блок.
const NEEDED: i32 = 10;

/// Как далеко очищен блок; на диске, как и у ванили, это не хранится.
#[derive(Default)]
pub(super) struct Dusting {
    count: i32,
    resets_at: i64,
    cooldown_until: i64,
    /// Грань, с которой начали: туда выпадет находка.
    face: Option<Pos>,
}

fn completion(count: i32) -> i32 {
    match count {
        0 => 0,
        1..3 => 1,
        3..6 => 2,
        _ => 3,
    }
}

/// `Direction.get3DDataValue`.
fn face_number(face: Pos) -> i8 {
    match face {
        (0, -1, 0) => 0,
        (0, 1, 0) => 1,
        (0, 0, -1) => 2,
        (0, 0, 1) => 3,
        (-1, 0, 0) => 4,
        _ => 5,
    }
}

impl Game<'_> {
    /// На какой блок и с какой стороны смотрит игрок.
    fn looked_at(&self, id: u64) -> Option<ray::Hit> {
        let player = self.players.get(&id)?;
        let eyes = eye_position(player);
        let look = ray::view_vector(player.rotation.0, player.rotation.1);
        let reach = if player.creative() { 5.0 } else { 4.5 };
        let end: [f64; 3] = std::array::from_fn(|a| eyes[a] + look[a] * reach);
        let data = &self.shared.world.blocks;
        ray::aimed_face(data, |pos| self.block(pos), eyes, end)
    }

    /// Щелчок кистью по блоку начинает мазки, пока кнопку не отпустят.
    pub(super) fn start_brushing(&mut self, id: u64, slot: usize) -> bool {
        let Some(item) = self
            .players
            .get(&id)
            .and_then(|p| p.inventory[slot].as_ref())
            .map(|s| s.item)
        else {
            return false;
        };
        if self.shared.item_table.name(item) != BRUSH {
            return false;
        }
        if self.looked_at(id).is_some()
            && let Some(player) = self.players.get_mut(&id)
        {
            player.vitals.eating = None;
            player.combat.drawing = Some(Drawing {
                slot,
                item,
                ticks: 0,
            });
        }
        true
    }

    /// `onUseTick`: мазок каждые полсекунды.
    pub(super) fn brush_tick(&mut self, id: u64, service: &ChunkService) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let Some(drawn) = player.combat.drawing else {
            return;
        };
        if self.shared.item_table.name(drawn.item) != BRUSH {
            return;
        }
        let hit = self.looked_at(id);
        let Some(hit) = hit.filter(|_| drawn.ticks <= DURATION) else {
            if let Some(player) = self.players.get_mut(&id) {
                player.combat.drawing = None;
            }
            return;
        };
        if drawn.ticks % 10 != 5 {
            return;
        }
        let sound = match self.shared.world.blocks.reg.name(self.block(hit.pos)) {
            "minecraft:suspicious_sand" => Some("minecraft:item.brush.brushing.sand"),
            "minecraft:suspicious_gravel" => Some("minecraft:item.brush.brushing.gravel"),
            _ => None,
        };
        // свой клиент играет звук сам
        let at = [hit.pos.0, hit.pos.1, hit.pos.2].map(|v| f64::from(v) + 0.5);
        let name = sound.unwrap_or("minecraft:item.brush.brushing.generic");
        self.sound_from(at, name, BLOCKS_SOURCE, 1.0, 1.0, Some(id));
        if sound.is_some() && self.dust(id, hit.pos, hit.face, service) {
            self.wear(id, drawn.slot, 1);
        }
    }

    /// Один мазок по подозрительному блоку; `true`, когда блок очищен до конца.
    fn dust(&mut self, id: u64, pos: Pos, face: Pos, service: &ChunkService) -> bool {
        let now = self.game_time;
        let entry = self.brushed.entry(pos).or_default();
        entry.face.get_or_insert(face);
        entry.resets_at = now + 40;
        if now < entry.cooldown_until {
            return false;
        }
        entry.cooldown_until = now + 10;
        let before = completion(entry.count);
        entry.count += 1;
        let (count, face) = (entry.count, entry.face.unwrap_or(face));
        let (found, table) = self.unearth(pos, service);
        if let Some(table) = table {
            self.achieve(id, Event::Loot(&table));
        }
        if count >= NEEDED {
            self.brushed.remove(&pos);
            self.finish_brushing(pos, face, found, service);
            return true;
        }
        if before != completion(count) {
            self.set_dusted(pos, completion(count), service);
        }
        self.show_found(pos, face, found.as_ref());
        false
    }

    /// Находка блока: при первом мазке бросается по таблице постройки и остается в данных блока.
    fn unearth(&mut self, pos: Pos, service: &ChunkService) -> (Option<Stack>, Option<String>) {
        let shared = self.shared;
        let fresh = self.random.next_long();
        let result = service.edit(chunk_of_block(pos), |view| {
            let nbt = view.block_entity(pos);
            let Some((table, seed)) = view.take_loot(pos) else {
                let item = nbt.as_deref().and_then(|n| n.get("item"));
                return (item.and_then(|i| shared.item_table.read(i)).map(|e| e.1), None);
            };
            let seed = if seed == 0 { fresh } else { seed };
            let biome = view.block_biome(pos.0, pos.1, pos.2).to_string();
            let items = &shared.item_table;
            let mut found = [None];
            shared
                .loot
                .fill(items, &table, seed, Some(&biome), None, &mut found);
            let [found] = found;
            let fields = found
                .iter()
                .map(|stack| ("item".to_string(), items.write(0, stack)))
                .collect();
            view.set_block_entity(pos, Arc::new(Tag::Compound(fields)));
            (found, Some(table))
        });
        let Some((found, edited)) = result else {
            return (None, None);
        };
        self.publish(edited);
        found
    }

    fn set_dusted(&mut self, pos: Pos, dusted: i32, service: &ChunkService) {
        let data = &self.shared.world.blocks;
        let state = self.block(pos);
        let Some(next) = data.reg.with_property(state, "dusted", &dusted.to_string()) else {
            return;
        };
        self.swap_block(pos, next, service);
    }

    fn swap_block(&mut self, pos: Pos, state: StateId, service: &ChunkService) {
        let data = &self.shared.world.blocks;
        let random = &mut self.random;
        let result = service.edit(chunk_of_block(pos), |view| {
            placement::replace(data, view, pos, state, random);
        });
        if let Some(((), edited)) = result {
            self.publish(edited);
        }
    }

    /// Клиент рисует выступающую из блока находку.
    fn show_found(&mut self, pos: Pos, face: Pos, found: Option<&Stack>) {
        let mut fields = vec![("hit_direction".to_string(), Tag::Byte(face_number(face)))];
        if let Some(stack) = found {
            fields.push(("item".to_string(), self.shared.item_table.write(0, stack)));
        }
        let state = self.block(pos);
        let blocks = &self.shared.world.blocks;
        if let Some(kind) = self.shared.encoder.block_entity_kind(blocks, state) {
            let data = play::block_entity_data(pos, kind, &Tag::Compound(fields));
            self.send_to_viewers(chunk_of_block(pos), &data, None);
        }
    }

    fn finish_brushing(
        &mut self,
        pos: Pos,
        face: Pos,
        found: Option<Stack>,
        service: &ChunkService,
    ) {
        let state = self.block(pos);
        let data = &self.shared.world.blocks;
        let plain = match data.reg.name(state) {
            "minecraft:suspicious_sand" => "minecraft:sand",
            "minecraft:suspicious_gravel" => "minecraft:gravel",
            _ => return,
        };
        let Some(plain) = data.reg.default_state(plain) else {
            return;
        };
        if let Some(stack) = found {
            let out = placement::offset(pos, face);
            let at = [
                f64::from(out.0) + 0.5,
                f64::from(out.1) + 0.625,
                f64::from(out.2) + 0.5,
            ];
            self.drop_item(at, [0.0; 3], stack, 10);
        }
        let packet = play::level_event(3008, pos, i32::from(state));
        self.send_to_viewers(chunk_of_block(pos), &packet, None);
        self.swap_block(pos, plain, service);
    }

    /// Брошенный на середине блок понемногу заносит обратно.
    pub(super) fn tick_brushed(&mut self, service: &ChunkService) {
        let now = self.game_time;
        let due: Vec<Pos> = self
            .brushed
            .iter()
            .filter(|(_, dusting)| now >= dusting.resets_at)
            .map(|(&pos, _)| pos)
            .collect();
        for pos in due {
            let Some(dusting) = self.brushed.get_mut(&pos) else {
                continue;
            };
            let before = completion(dusting.count);
            dusting.count = (dusting.count - 2).max(0);
            dusting.resets_at = now + 4;
            let after = completion(dusting.count);
            if dusting.count == 0 {
                self.brushed.remove(&pos);
            }
            if before != after && super::ticking(&self.slots, chunk_of_block(pos)) {
                self.set_dusted(pos, after, service);
            }
        }
    }
}
