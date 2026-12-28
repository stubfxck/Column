//! Карты в руках игроков (`MapItem`, `EmptyMapItem`): черчение местности, значки и рассылка.

use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;

use column_worldgen::blocks::StateId;
use column_worldgen::dimension::Dimension;
use column_worldgen::features::level::{Heightmap, flag};
use column_worldgen::nbt::Tag;
use column_worldgen::search::Effort;

use super::search::cores;
use super::survival::SPECTATOR;
use super::*;
use crate::Saved;
use crate::items::Stack;
use crate::maps::{
    Banner, DYES, Exploration, Explored, Frame, Map, PLAYER, SIZE, kind_of, map_id, preview,
    set_map_id,
};

/// Номера цветов карты (`MapColor`).
const NO_COLOR: u8 = 0;
const DIRT: u8 = 10;
const STONE: u8 = 11;
const WATER: u8 = 12;

/// Яркости цвета карты (`MapColor.Brightness`).
const LOW: u8 = 0;
const NORMAL: u8 = 1;
const HIGH: u8 = 2;

const PLAYERS_SOURCE: i32 = 7;
const OFFHAND: usize = 45;
const HOTBAR: usize = 36;
const HEAD: usize = 5;

/// Метка самого предмета карты.
struct Mark {
    key: String,
    kind: usize,
    x: f64,
    z: f64,
    turn: f64,
}

/// Цвета колонок под одним пикселем: берется самый частый, при равенстве первый встреченный.
#[derive(Default)]
struct Counted(Vec<(u8, u32)>);

impl Counted {
    fn add(&mut self, color: u8, count: u32) {
        match self.0.iter_mut().find(|(c, _)| *c == color) {
            Some((_, n)) => *n += count,
            None => self.0.push((color, count)),
        }
    }

    fn common(&self) -> u8 {
        let mut best = (NO_COLOR, 0);
        for &(color, count) in &self.0 {
            if count > best.1 {
                best = (color, count);
            }
        }
        best.0
    }
}

impl Game<'_> {
    /// Метка баннера, стоящего на этом месте.
    fn banner_at(&self, pos: Pos) -> Option<Banner> {
        let name = self.shared.world.blocks.reg.name(self.block(pos));
        let name = name.strip_prefix("minecraft:")?;
        let color = name
            .strip_suffix("_wall_banner")
            .or_else(|| name.strip_suffix("_banner"))?;
        let color = DYES.iter().position(|&d| d == color)?;
        let nbt = self.block_entity_at(pos).flatten();
        let name = nbt.as_deref().and_then(|t| t.get("CustomName")).cloned();
        Some(Banner { pos, color, name })
    }

    /// Раз в тик (`ServerPlayer.doTick` и `MapItem.inventoryTick`): у кого какие карты, их значки,
    /// черчение картой в руке и рассылка изменений.
    pub(super) fn tick_maps(&mut self) {
        let table = &self.shared.item_table;
        let Some(filled) = table.id("minecraft:filled_map") else {
            return;
        };
        let ids: Vec<u64> = self.players.keys().copied().collect();
        for id in ids {
            let player = &self.players[&id];
            let mut held = BTreeSet::new();
            let mut in_hand: Vec<i32> = Vec::new();
            let mut stacks: Vec<(i32, Stack)> = Vec::new();
            for (slot, stack) in player.inventory.iter().enumerate().skip(HEAD) {
                let Some(stack) = stack.as_ref().filter(|s| s.item == filled) else {
                    continue;
                };
                let Some(map) = map_id(&self.shared.item_table, stack) else {
                    continue;
                };
                if held.insert(map) {
                    stacks.push((map, stack.clone()));
                }
                if (slot == HOTBAR + player.held || slot == OFFHAND) && !in_hand.contains(&map) {
                    in_hand.push(map);
                }
            }
            if held.is_empty() && player.maps.is_empty() {
                continue;
            }
            self.carry_maps(id, &held, &stacks);
            for map in in_hand {
                self.draw_map(id, map);
            }
            let dir = self.saved.map(|s| &s.dir);
            let mut maps = self.shared.maps.lock().expect("карты");
            let out = &self.players[&id].out;
            for &number in &held {
                if let Some(packet) = maps.get(dir, number).and_then(|m| m.packet(id, number)) {
                    out.packet(packet);
                }
            }
        }
    }

    /// Ушедший игрок больше не держит ни одной карты.
    pub(super) fn release_maps(&mut self, id: u64, player: &Player) {
        let mut maps = self.shared.maps.lock().expect("карты");
        maps.release_all(id, &player.name);
    }

    /// `MapItem.useOn`: щелчок картой по баннеру ставит или снимает его метку. Щелчок потрачен,
    /// если под картой баннер.
    pub(super) fn mark_banner(&mut self, id: u64, slot: usize, pos: Pos) -> bool {
        let table = &self.shared.item_table;
        let held = self
            .players
            .get(&id)
            .and_then(|p| p.inventory[slot].as_ref());
        let filled = held.filter(|s| table.name(s.item) == "minecraft:filled_map");
        let Some(stack) = filled else {
            return false;
        };
        let number = map_id(table, stack);
        let Some(banner) = self.banner_at(pos) else {
            return false;
        };
        let dir = self.saved.map(|s| &s.dir);
        let mut maps = self.shared.maps.lock().expect("карты");
        if let Some(map) = number.and_then(|n| maps.get(dir, n)) {
            map.toggle_banner(banner, self.game_time);
        }
        true
    }

    /// `ServerEntity.sendChanges` для рамки с картой: ее видят все в измерении, а на самой карте
    /// стоит метка рамки.
    pub(super) fn show_framed_map(&mut self, stack: &Stack, frame: Frame) {
        let Some(number) = map_id(&self.shared.item_table, stack) else {
            return;
        };
        if self.players.is_empty() {
            return;
        }
        let marks = self.marks_of(stack);
        let time = self.game_time;
        let dir = self.saved.map(|s| &s.dir);
        let mut maps = self.shared.maps.lock().expect("карты");
        let Some(map) = maps.get(dir, number) else {
            return;
        };
        for &id in self.players.keys() {
            map.hold(id);
        }
        map.framed(frame, time);
        for m in marks {
            if !map.has_icon(&m.key) {
                map.add_icon(&m.key, m.kind, m.x, m.z, m.turn, None, Some(time));
            }
        }
        for (&id, player) in &self.players {
            if let Some(packet) = map.packet(id, number) {
                player.out.packet(packet);
            }
        }
    }

    /// `removeFramedMap`: метка рамки пропадает вместе с картой в ней.
    pub(super) fn unframe_map(&mut self, stack: &Stack, pos: Pos, entity: i32) {
        let Some(number) = map_id(&self.shared.item_table, stack) else {
            return;
        };
        let dir = self.saved.map(|s| &s.dir);
        let mut maps = self.shared.maps.lock().expect("карты");
        if let Some(map) = maps.get(dir, number) {
            map.unframed(pos, entity);
        }
    }

    /// `isTrackedCountOverLimit`: на карте столько значков, что в рамку ее не вставить.
    pub(super) fn map_crowded(&self, stack: &Stack) -> bool {
        let Some(number) = map_id(&self.shared.item_table, stack) else {
            return false;
        };
        let dir = self.saved.map(|s| &s.dir);
        let mut maps = self.shared.maps.lock().expect("карты");
        maps.get(dir, number).is_some_and(|m| m.over_limit())
    }

    /// `tickCarriedBy`: значки игрока на картах, что у него есть, и метки самих предметов.
    fn carry_maps(&mut self, id: u64, held: &BTreeSet<i32>, stacks: &[(i32, Stack)]) {
        let time = self.game_time;
        let dimension = self.dimension.id;
        let player = &self.players[&id];
        let (name, position, yaw) = (player.name.clone(), player.position, player.rotation.0);
        let hidden = player.inventory[HEAD..HEAD + 4].iter().flatten().any(|s| {
            // `map_invisibility_equipment`
            self.shared.item_table.name(s.item) == "minecraft:carved_pumpkin"
        });
        let marks: Vec<(i32, Vec<Mark>)> = stacks
            .iter()
            .map(|(map, stack)| (*map, self.marks_of(stack)))
            .collect();
        let dir = self.saved.map(|s| &s.dir);
        let mut maps = self.shared.maps.lock().expect("карты");
        let before = std::mem::take(&mut self.players.get_mut(&id).expect("игрок").maps);
        for &gone in before.difference(held) {
            if let Some(map) = maps.get(dir, gone) {
                map.release(id, &name);
            }
        }
        for (number, marks) in marks {
            let Some(map) = maps.get(dir, number) else {
                continue;
            };
            map.hold(id);
            if hidden && map.holders() > 1 {
                map.remove_icon(&name);
            } else if map.tracking && map.dimension == dimension {
                let (x, z) = (position[0], position[2]);
                map.add_icon(&name, PLAYER, x, z, f64::from(yaw), None, Some(time));
            }
            for m in marks {
                if !map.has_icon(&m.key) {
                    map.add_icon(&m.key, m.kind, m.x, m.z, m.turn, None, Some(time));
                }
            }
        }
        self.players.get_mut(&id).expect("игрок").maps = held.clone();
    }

    /// Метки предмета карты (`minecraft:map_decorations`).
    fn marks_of(&self, stack: &Stack) -> Vec<Mark> {
        let table = &self.shared.item_table;
        let Some(kind) = table.component_kind("minecraft:map_decorations") else {
            return Vec::new();
        };
        let parsed;
        let tag = match table.component(stack, kind) {
            (_, Some(saved)) => saved,
            (Some(wire), None) => {
                // сетевой корень без имени, разборщику нужно пустое
                let mut named = vec![wire.first().copied().unwrap_or(0), 0, 0];
                named.extend_from_slice(wire.get(1..).unwrap_or_default());
                let Ok(tag) = column_worldgen::nbt::parse(&named) else {
                    return Vec::new();
                };
                parsed = tag;
                &parsed
            }
            (None, None) => return Vec::new(),
        };
        let Tag::Compound(entries) = tag else {
            return Vec::new();
        };
        let number = |entry: &Tag, name: &str| match entry.get(name) {
            Some(Tag::Double(v)) => *v,
            Some(Tag::Float(v)) => f64::from(*v),
            _ => 0.0,
        };
        entries
            .iter()
            .filter_map(|(key, entry)| {
                let kind = kind_of(entry.get("type")?.as_str()?)?;
                Some(Mark {
                    key: key.clone(),
                    kind,
                    x: number(entry, "x"),
                    z: number(entry, "z"),
                    turn: number(entry, "rotation"),
                })
            })
            .collect()
    }

    /// `MapItem.update`: полоса местности вокруг игрока. Чертятся только загруженные чанки.
    fn draw_map(&mut self, id: u64, number: i32) {
        let dir = self.saved.map(|s| &s.dir);
        let mut maps = self.shared.maps.lock().expect("карты");
        let Some(map) = maps.get(dir, number) else {
            return;
        };
        if map.locked || map.dimension != self.dimension.id {
            return;
        }
        let player = &self.players[&id];
        let scale = 1i32 << map.scale;
        let [center_x, center_z] = map.center;
        let pixel = |at: f64, center: i32| (at - f64::from(center)).floor() as i32 / scale + 64;
        let player_x = pixel(player.position[0], center_x);
        let player_z = pixel(player.position[2], center_z);
        let ceiling = self.dimension.id == "minecraft:the_nether";
        let radius = (SIZE as i32 / scale) / if ceiling { 2 } else { 1 };
        let step = map.step(id);
        let min_y = self.dimension.vert.min_y;
        let blocks = &self.shared.world.blocks;
        let colors = &self.shared.map_colors;
        let mut changed_column = false;
        for x in player_x - radius + 1..player_x + radius {
            if (x & 15) != (step as i32 & 15) && !changed_column {
                continue;
            }
            changed_column = false;
            let mut previous = 0.0;
            for y in player_z - radius - 1..player_z + radius {
                if x < 0 || y < -1 || x >= SIZE as i32 || y >= SIZE as i32 {
                    continue;
                }
                let distance = (x - player_x).pow(2) + (y - player_z).pow(2);
                let dithered = distance > (radius - 2).pow(2);
                let left = (center_x / scale + x - 64) * scale;
                let top = (center_z / scale + y - 64) * scale;
                let Some(chunk) = self
                    .slots
                    .get(&(left >> 4, top >> 4))
                    .and_then(|s| s.chunk.as_ref())
                else {
                    continue;
                };
                let chunk = &chunk.full.chunk;
                let mut counted = Counted::default();
                let mut height = 0.0;
                let mut depth = 0;
                let mut columns = Vec::new();
                if ceiling {
                    let s = left.wrapping_add(top.wrapping_mul(231871));
                    let s = s
                        .wrapping_mul(s)
                        .wrapping_mul(31287121)
                        .wrapping_add(s.wrapping_mul(11));
                    if (s >> 20) & 1 == 0 {
                        counted.add(DIRT, 10);
                    } else {
                        counted.add(STONE, 100);
                    }
                    height = 100.0;
                } else {
                    for dx in 0..scale {
                        for dz in 0..scale {
                            let (bx, bz) = (left + dx, top + dz);
                            let column = (((bz & 15) << 4) | (bx & 15)) as usize;
                            let state = |y: i32| chunk.blocks[((y - min_y) as usize) << 8 | column];
                            let mut at = chunk.top(Heightmap::WorldSurface, bx, bz, blocks, min_y);
                            let color;
                            if at <= min_y {
                                let bedrock = blocks.state("minecraft:bedrock");
                                color = bedrock.map_or(NO_COLOR, |s| colors.of(s as usize).0);
                            } else {
                                let mut found;
                                loop {
                                    at -= 1;
                                    found = state(at);
                                    let own = colors.of(found as usize).0;
                                    if own != NO_COLOR || at <= min_y {
                                        break;
                                    }
                                }
                                let wet = |s: StateId| blocks.has(s, flag::FLUID);
                                if at > min_y && wet(found) {
                                    let mut below = at - 1;
                                    loop {
                                        let under = state(below);
                                        below -= 1;
                                        depth += 1;
                                        if below <= min_y || !wet(under) {
                                            break;
                                        }
                                    }
                                    color = colors.of(found as usize).1;
                                } else {
                                    color = colors.of(found as usize).0;
                                }
                            }
                            columns.push((bx, bz));
                            height += f64::from(at) / f64::from(scale * scale);
                            counted.add(color, 1);
                        }
                    }
                }
                depth /= scale * scale;
                for (bx, bz) in columns {
                    map.check_banners(bx, bz, |pos| self.banner_at(pos));
                }
                let color = counted.common();
                let odd = f64::from((x + y) & 1);
                let brightness = if color == WATER {
                    match f64::from(depth) * 0.1 + odd * 0.2 {
                        d if d < 0.5 => HIGH,
                        d if d > 0.9 => LOW,
                        _ => NORMAL,
                    }
                } else {
                    let slope = (height - previous) * 4.0 / f64::from(scale + 4);
                    match slope + (odd - 0.5) * 0.4 {
                        d if d > 0.6 => HIGH,
                        d if d < -0.6 => LOW,
                        _ => NORMAL,
                    }
                };
                previous = height;
                if y >= 0 && distance < radius * radius && (!dithered || odd != 0.0) {
                    changed_column |=
                        map.update_color(x as usize, y as usize, color << 2 | brightness);
                }
            }
        }
    }

    /// `EmptyMapItem.use`: пустая карта становится заполненной вокруг игрока.
    pub(super) fn use_empty_map(&mut self, id: u64, slot: usize) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let usable = player.inventory[slot].as_ref().is_some_and(|s| {
            self.shared.item_table.name(s.item) == "minecraft:map" && player.game_mode != SPECTATOR
        });
        if !usable {
            return false;
        }
        let at = player.position;
        let creative = player.creative();
        let map = Map::fresh(
            self.dimension.id,
            at[0].floor(),
            at[2].floor(),
            0,
            true,
            false,
        );
        let Some(filled) = self.new_map_stack(map) else {
            return false;
        };
        self.used_slot(id, slot);
        if !creative {
            self.consume(id, slot);
        }
        self.sound_from(
            at,
            "minecraft:ui.cartography_table.take_result",
            PLAYERS_SOURCE,
            1.0,
            1.0,
            None,
        );
        let player = self.players.get_mut(&id).expect("игрок есть");
        if player.inventory[slot].is_none() {
            player.inventory[slot] = Some(filled);
            self.send_inventory(id);
        } else {
            self.give(id, filled);
        }
        true
    }

    /// Заводит карту и предмет с ее номером.
    pub(super) fn new_map_stack(&mut self, map: Map) -> Option<Stack> {
        let dir = self.saved.map(|s| &s.dir);
        let number = self.shared.maps.lock().expect("карты").add(dir, map);
        let table = &self.shared.item_table;
        let mut stack = Stack::new(table.id("minecraft:filled_map")?, 1);
        set_map_id(&self.shared.item_table, &mut stack, number);
        Some(stack)
    }
}

impl<'a> Game<'a> {
    /// Поиск карт кладов прямо в тике: так разыгрывается добыча сундуков.
    pub(super) fn explorer(
        &self,
        origin: [f64; 3],
    ) -> impl Fn(&Exploration) -> Option<Explored> + use<'a> {
        explorer(self.shared, self.saved, self.dimension, origin, cores())
    }
}

/// `ExplorationMapFunction`: ближайшая постройка, карта вокруг нее и очертания берегов на ней.
/// У игры ничего не берет взаймы: добыча разыгрывается, пока та меняется.
pub(super) fn explorer<'a>(
    shared: &'a Shared,
    saved: Option<&'a Saved>,
    dimension: &'static Dimension,
    origin: [f64; 3],
    threads: usize,
) -> impl Fn(&Exploration) -> Option<Explored> + use<'a> {
    let from = origin.map(|v| v.floor() as i32);
    move |goal| {
        let data = &shared.world.data;
        let wanted = data
            .tag_ordered("worldgen/structure", &goal.destination)
            .inspect_err(|e| eprintln!("тег {}: {e}", goal.destination))
            .ok()?;
        let dir = saved.map(|s| &s.dir);
        let known = match goal.skip_known {
            true => shared.maps.lock().expect("карты").known(dir, dimension.id),
            false => BTreeSet::new(),
        };
        let cancel = AtomicBool::new(false);
        let effort = Effort {
            threads,
            cancel: &cancel,
        };
        let pipeline = shared.world.pipeline(dimension);
        let taken = |chunk: (i32, i32)| known.contains(&chunk);
        let ((x, _, z), _) = pipeline.find_structure_except(
            &wanted,
            (from[0], from[1], from[2]),
            goal.radius,
            effort,
            &taken,
        )?;
        let (at_x, at_z) = (f64::from(x), f64::from(z));
        let mut map = Map::fresh(dimension.id, at_x, at_z, goal.zoom, true, true);
        let watery = data
            .biome_tag("water_on_map_outlines")
            .inspect_err(|e| eprintln!("тег водных биомов: {e}"))
            .unwrap_or_default();
        // выборка биомов называет их без пространства имен
        let watery: Vec<&str> = watery
            .iter()
            .map(|b| b.trim_start_matches("minecraft:"))
            .collect();
        let scale = 1 << map.scale;
        let corner = map.center.map(|c| (c / scale - SIZE as i32 / 2) * scale);
        let corner = (corner[0], corner[1]);
        let seed = shared.world.seed;
        let wet = pipeline.biome_mask(&watery, seed, corner, scale, SIZE, threads);
        preview(&mut map, &wet);
        let mut maps = shared.maps.lock().expect("карты");
        if goal.skip_known {
            maps.mark_known(dir, dimension.id, (x >> 4, z >> 4));
        }
        let number = maps.add(dir, map);
        Some(Explored { map: number, x, z })
    }
}
