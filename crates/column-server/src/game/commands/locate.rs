//! `/locate`: ближайшие структура, биом и место для жителей.

use std::sync::atomic::AtomicBool;

use column_protocol::text::Text;

use super::{Dimensions, Outcome, Source, error, number, translate};
use crate::command::world::Locate;
use crate::game::search::{Answer, Found, Job, Query, cores};

fn full(name: &str) -> String {
    match name.contains(':') {
        true => name.to_string(),
        false => format!("minecraft:{name}"),
    }
}

/// Имя с пространством; у метки впереди `#`.
fn shown(name: &str) -> String {
    match name.strip_prefix('#') {
        Some(tag) => format!("#{}", full(tag)),
        None => full(name),
    }
}

/// Тип места у блока (`PoiTypes`). Из кроватей сюда доходят только изголовья.
fn poi_type(block: &str) -> Option<&'static str> {
    Some(match block.trim_start_matches("minecraft:") {
        "blast_furnace" => "armorer",
        "smoker" => "butcher",
        "cartography_table" => "cartographer",
        "brewing_stand" => "cleric",
        "composter" => "farmer",
        "barrel" => "fisherman",
        "fletching_table" => "fletcher",
        "cauldron" | "lava_cauldron" | "water_cauldron" | "powder_snow_cauldron" => {
            "leatherworker"
        }
        "lectern" => "librarian",
        "stonecutter" => "mason",
        "loom" => "shepherd",
        "smithing_table" => "toolsmith",
        "grindstone" => "weaponsmith",
        "bell" => "meeting",
        "beehive" => "beehive",
        "bee_nest" => "bee_nest",
        "nether_portal" => "nether_portal",
        "lodestone" => "lodestone",
        "test_instance_block" => "test_instance",
        name if name.ends_with("lightning_rod") => "lightning_rod",
        name if name.ends_with("_bed") => "home",
        _ => return None,
    })
}

/// Команда, ждущая ответа поиска.
pub(in crate::game) struct Waiting {
    id: u64,
    source: Source,
    asked: Asked,
}

/// Что спросили: этого хватает, чтобы составить ответ.
struct Asked {
    biome: bool,
    /// Название с пространством, у метки с `#`.
    shown: String,
    from: [i32; 3],
}

impl Dimensions<'_, '_> {
    pub(super) fn locate(&mut self, source: &Source, what: Locate) -> Outcome {
        let at = source.position.map(|v| v.floor() as i32);
        match what {
            Locate::Structure(name) => self.locate_structure(source, &name, at),
            Locate::Biome(name) => self.locate_biome(source, &name, at),
            Locate::Poi(name) => self.locate_poi(source, &name, at),
        }
    }

    fn locate_structure(&mut self, source: &Source, name: &str, at: [i32; 3]) -> Outcome {
        let data = &self.shared.world.data;
        let shown = shown(name);
        let wanted = match shown.strip_prefix('#') {
            Some(tag) => data.tag_ordered("worldgen/structure", tag).ok(),
            None => data
                .worldgen("structure", &shown)
                .is_ok()
                .then(|| vec![shown.clone()]),
        };
        let Some(wanted) = wanted else {
            let args = vec![shown.into()];
            return Err(translate("commands.locate.structure.invalid", args));
        };
        let rings = self.games[source.game].tuning.locate_structure_radius;
        let asked = Asked {
            biome: false,
            shown,
            from: at,
        };
        self.search(source, asked, Query::Structure { wanted, rings })
    }

    fn locate_biome(&mut self, source: &Source, name: &str, at: [i32; 3]) -> Outcome {
        let shown = shown(name);
        let wanted = match shown.strip_prefix('#') {
            Some(tag) => self.shared.world.data.biome_tag(tag).unwrap_or_default(),
            None => vec![shown.clone()],
        };
        let wanted = wanted
            .iter()
            .map(|b| b.trim_start_matches("minecraft:").to_string())
            .collect();
        let radius = self.games[source.game].tuning.locate_biome_radius;
        let asked = Asked {
            biome: true,
            shown,
            from: at,
        };
        self.search(source, asked, Query::Biome { wanted, radius })
    }

    /// Набранный самим игроком или консолью поиск уходит в свой поток, и тик идет дальше. Там, где
    /// итога ждут сразу (функции, `execute store`, `return run`), ищем на месте всеми ядрами.
    fn search(&mut self, source: &Source, asked: Asked, query: Query) -> Outcome {
        let game = &self.games[source.game];
        let job = Job {
            query,
            dimension: game.dimension,
            from: asked.from,
            threads: game.tuning.locate_threads,
        };
        let awaited = !source.stores.is_empty()
            || source.silent
            || self.queue.returning
            || self.queue.frame().depth > 0;
        if awaited {
            let cancel = AtomicBool::new(false);
            return match job.run(self.shared, None, cores(), &cancel) {
                Answer::Found(found) => self.answer(source, &asked, found),
                Answer::Trades(_) => Ok(0),
            };
        }
        let id = self.searches.submit(job);
        self.waiting.push(Waiting {
            id,
            source: source.clone(),
            asked,
        });
        self.deferred = true;
        Ok(0)
    }

    /// Отвечает тем, чьи поиски кончились.
    pub(in crate::game) fn finish_searches(&mut self) {
        for game in &mut self.games {
            let dimension = game.dimension;
            let threads = game.tuning.locate_threads;
            for (entity, set, kind, at) in std::mem::take(&mut game.wanted_deals) {
                let job = Job {
                    query: Query::Trades { set, kind },
                    dimension,
                    from: at.map(|v| v.floor() as i32),
                    threads,
                };
                game.awaited_deals.push((self.searches.submit(job), entity));
            }
        }
        while let Some((id, answer)) = self.searches.ready() {
            let answer = match answer {
                Answer::Found(found) => found,
                Answer::Trades(deals) => {
                    self.games
                        .iter_mut()
                        .for_each(|game| game.take_deals(id, &deals));
                    continue;
                }
            };
            let Some(at) = self.waiting.iter().position(|w| w.id == id) else {
                continue;
            };
            let waiting = self.waiting.swap_remove(at);
            let outcome = self.answer(&waiting.source, &waiting.asked, answer);
            self.finish(&waiting.source, outcome);
        }
    }

    fn answer(&mut self, source: &Source, asked: &Asked, answer: Found) -> Outcome {
        let kind = if asked.biome { "biome" } else { "structure" };
        let Some((position, name)) = answer else {
            let key = format!("commands.locate.{kind}.not_found");
            return Err(translate(&key, vec![asked.shown.clone().into()]));
        };
        let found_name = match asked.shown.starts_with('#') {
            true => format!("{} ({})", asked.shown, full(&name)),
            false => asked.shown.clone(),
        };
        let key = format!("commands.locate.{kind}.success");
        Ok(self.located(source, &key, found_name, asked.from, position, asked.biome))
    }

    fn locate_poi(&mut self, source: &Source, name: &str, at: [i32; 3]) -> Outcome {
        let registries = &self.shared.registries;
        let tag = name.strip_prefix('#');
        let shown = shown(name);
        let wanted = |kind: &str| match tag {
            Some(tag) => {
                let id = registries.id("point_of_interest_type", &full(kind));
                let members = registries.tag("point_of_interest_type", &full(tag));
                id.is_ok_and(|id| members.is_some_and(|m| m.contains(&id)))
            }
            None => full(kind) == full(name),
        };
        let game = &self.games[source.game];
        let radius = game.tuning.locate_poi_radius;
        let blocks = &self.shared.world.blocks;
        let min_y = game.dimension.vert.min_y;
        let mut best: Option<(i64, (i32, i32, i32), &str)> = None;
        let mut offer = |pos: (i32, i32, i32), kind: &'static str| {
            let [dx, dy, dz] = [pos.0 - at[0], pos.1 - at[1], pos.2 - at[2]].map(i64::from);
            let distance = dx * dx + dy * dy + dz * dz;
            let near = distance <= i64::from(radius).pow(2);
            if near && best.is_none_or(|(d, p, _)| (distance, pos) < (d, p)) {
                best = Some((distance, pos, kind));
            }
        };
        // порталы и громоотводы известны и в невыгруженных чанках
        for (kind, points) in [("nether_portal", &game.portals), ("lightning_rod", &game.rods)] {
            if wanted(kind) {
                points.iter().for_each(|&pos| offer(pos, kind));
            }
        }
        let reach = radius / 16 + 1;
        let (cx, cz) = (at[0] >> 4, at[2] >> 4);
        for x in cx - reach..=cx + reach {
            for z in cz - reach..=cz + reach {
                let loaded = game.slots.get(&(x, z)).and_then(|s| s.chunk.as_ref());
                let Some(cached) = loaded else {
                    continue;
                };
                let chunk = &cached.full.chunk;
                for cell in chunk.poi_cells() {
                    let Some(kind) = poi_type(blocks.reg.name(chunk.blocks[cell])) else {
                        continue;
                    };
                    if wanted(kind) {
                        let pos = (
                            (x << 4) + (cell & 15) as i32,
                            min_y + (cell >> 8) as i32,
                            (z << 4) + ((cell >> 4) & 15) as i32,
                        );
                        offer(pos, kind);
                    }
                }
            }
        }
        let Some((_, position, kind)) = best else {
            let args = vec![shown.into()];
            return Err(translate("commands.locate.poi.not_found", args));
        };
        let found_name = match tag {
            Some(_) => format!("{shown} (minecraft:{kind})"),
            None => shown,
        };
        let key = "commands.locate.poi.success";
        Ok(self.located(source, key, found_name, at, position, false))
    }

    /// Ответ с координатами, по щелчку подставляющими телепорт; итог это расстояние.
    fn located(
        &mut self,
        source: &Source,
        key: &str,
        name: String,
        from: [i32; 3],
        (x, y, z): (i32, i32, i32),
        with_height: bool,
    ) -> i32 {
        let square = |v: i32| f64::from(v) * f64::from(v);
        let flat = square(x - from[0]) + square(z - from[2]);
        let squared = match with_height {
            true => flat + square(y - from[1]),
            false => flat,
        };
        let distance = (squared as f32).sqrt().floor() as i32;
        let height = match with_height {
            true => y.to_string(),
            false => "~".to_string(),
        };
        let parts = vec![number(x), height.clone().into(), number(z)];
        let command = format!("/tp @s {x} {height} {z}");
        let coordinates = translate(
            "chat.square_brackets",
            vec![translate("chat.coordinates", parts)],
        )
        .colored("green")
        .suggests(command, error("chat.coordinates.tooltip"));
        let args: Vec<Text> = vec![name.into(), coordinates, number(distance)];
        self.tell(source, translate(key, args));
        distance
    }
}
