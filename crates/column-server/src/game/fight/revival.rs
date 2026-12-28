//! Воскрешение дракона четырьмя кристаллами на подиуме (`DragonRespawnStage`): лучи в небо,
//! шипы перестраиваются по одному, потом появляется новый дракон.

use column_protocol::clientbound::play;
use column_worldgen::features::end::{Spike, spikes_for_seed};
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;
use column_worldgen::service::ChunkService;

use super::super::Game;
use super::super::dragon::DRAGON;
use super::super::health::Cause;
use super::super::tnt::Boom;
use super::Fight;
use crate::advancements::{Event, Subject};
use crate::placement::{self, Pos};
use crate::rules::Rule;

/// Куда кристаллы бьют лучами между шипами.
const SKY: Pos = (0, 128, 0);
const ROAR: i32 = 3001;
const ROAR_RANGE: f64 = 64.0;
/// Тиков на подготовку и на призыв самого дракона.
const PREPARATION: i32 = 100;
const SUMMONING: i32 = 100;
/// Тиков на один шип.
const PER_SPIKE: i32 = 40;
/// Полуребро куба, что расчищается перед перестройкой шипа.
const CLEARING: i32 = 10;
const SPIKE_BLAST: f32 = 5.0;
const CRYSTAL_BLAST: f32 = 6.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Stage {
    Start,
    Preparing,
    Pillars,
    Summoning,
}

impl Stage {
    const ALL: [Self; 4] = [Self::Start, Self::Preparing, Self::Pillars, Self::Summoning];

    fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Preparing => "preparing_to_summon_pillars",
            Self::Pillars => "summoning_pillars",
            Self::Summoning => "summoning_dragon",
        }
    }
}

/// Идущее воскрешение.
pub(super) struct Revival {
    stage: Stage,
    time: i32,
    /// Кристаллы, что его начали.
    crystals: Vec<u128>,
}

impl Revival {
    pub(super) fn load(record: &Tag) -> Option<Self> {
        let name = record.get("respawn_stage").and_then(Tag::as_str)?;
        let stage = Stage::ALL.into_iter().find(|s| s.name() == name)?;
        let time = record.get("respawn_time").and_then(Tag::as_int);
        let crystals = record
            .get("respawn_crystals")
            .and_then(Tag::as_list)
            .map_or_else(Vec::new, |list| {
                list.iter().filter_map(super::uuid_of).collect()
            });
        Some(Self {
            stage,
            time: time.unwrap_or(0),
            crystals,
        })
    }

    pub(super) fn save(&self, fields: &mut Vec<(String, Tag)>) {
        let name = Tag::String(self.stage.name().to_string());
        fields.push(("respawn_stage".to_string(), name));
        let crystals = self.crystals.iter().map(|&u| super::uuid_tag(u)).collect();
        fields.push(("respawn_crystals".to_string(), Tag::List(crystals)));
    }

    pub(super) fn time(this: Option<&Self>) -> i32 {
        this.map_or(0, |r| r.time)
    }

    pub(super) fn holds(&self, crystal: u128) -> bool {
        self.crystals.contains(&crystal)
    }
}

impl Game<'_> {
    /// `tryRespawn`: дракон убит, а на бортике подиума по кристаллу с каждой стороны.
    pub(super) fn try_revival(&mut self, fight: &mut Fight, service: &ChunkService) {
        if !fight.killed || fight.revival.is_some() {
            return;
        }
        if fight.portal.is_none() {
            self.build_podium(fight, true, service);
        }
        let Some((x, y, z)) = fight.portal else {
            return;
        };
        let mut crystals = Vec::new();
        // `Direction.Plane.HORIZONTAL`
        for (dx, dz) in [(0, -1), (1, 0), (0, 1), (-1, 0)] {
            let low = [x + dx * 3, y + 1, z + dz * 3].map(f64::from);
            let high = low.map(|v| v + 1.0);
            let found = self.crystal_uuids(low, high);
            if found.is_empty() {
                return;
            }
            crystals.extend(found);
        }
        // открытый портал закрывается
        self.build_podium(fight, false, service);
        fight.revival = Some(Revival {
            stage: Stage::Start,
            time: 0,
            crystals,
        });
    }

    /// Один тик воскрешения.
    pub(super) fn tick_revival(&mut self, fight: &mut Fight, service: &ChunkService) {
        let Some(revival) = &mut fight.revival else {
            return;
        };
        let (stage, time) = (revival.stage, revival.time);
        revival.time += 1;
        let crystals: Vec<i32> = revival
            .crystals
            .iter()
            .filter_map(|&uuid| self.crystal_by_uuid(uuid))
            .collect();
        if crystals.is_empty() {
            self.abort_revival(fight, service);
            return;
        }
        let next = match stage {
            Stage::Start => {
                self.aim_crystals(&crystals, Some(SKY));
                Some(Stage::Preparing)
            }
            Stage::Preparing if time < PREPARATION => {
                if matches!(time, 0 | 50..=52) || time >= 95 {
                    self.roar();
                }
                None
            }
            Stage::Preparing => Some(Stage::Pillars),
            Stage::Pillars => self.raise_spikes(fight.seed, time, &crystals, service),
            Stage::Summoning if time >= SUMMONING => {
                self.finish_revival(fight, &crystals, service);
                return;
            }
            Stage::Summoning => {
                if time == 0 {
                    self.aim_crystals(&crystals, Some(SKY));
                } else if !(5..80).contains(&time) {
                    self.roar();
                }
                None
            }
        };
        if let (Some(next), Some(revival)) = (next, &mut fight.revival) {
            revival.stage = next;
            revival.time = 0;
        }
    }

    fn roar(&mut self) {
        let event = play::level_event(ROAR, SKY, 0);
        let center = [SKY.0, SKY.1, SKY.2].map(f64::from);
        self.send_near(center, ROAR_RANGE, &event);
    }

    /// Очередь шипов: на первом тике лучи наводятся на шип, на последнем он встает заново.
    fn raise_spikes(
        &mut self,
        seed: i64,
        time: i32,
        crystals: &[i32],
        service: &ChunkService,
    ) -> Option<Stage> {
        let phase = time % PER_SPIKE;
        if phase != 0 && phase != PER_SPIKE - 1 {
            return None;
        }
        let spikes = spikes_for_seed(seed);
        let Some(&spike) = spikes.get((time / PER_SPIKE) as usize) else {
            return (phase == 0).then_some(Stage::Summoning);
        };
        if phase == 0 {
            let top = (spike.center_x, spike.height + 1, spike.center_z);
            self.aim_crystals(crystals, Some(top));
        } else {
            self.rebuild_spike(spike, service);
        }
        None
    }

    fn rebuild_spike(&mut self, spike: Spike, service: &ChunkService) {
        let data = &self.shared.world.blocks;
        let (cx, top, cz) = (spike.center_x, spike.height, spike.center_z);
        let chunk = (cx >> 4, cz >> 4);
        let random = &mut self.random;
        let cleared = service.edit(chunk, |view| {
            let low = (cx - CLEARING, top - CLEARING, cz - CLEARING);
            let high = (cx + CLEARING, top + CLEARING, cz + CLEARING);
            placement::clear_box(data, view, low, high, random);
        });
        if let Some(((), edited)) = cleared {
            self.publish(edited);
        }
        let center = [f64::from(cx) + 0.5, f64::from(top), f64::from(cz) + 0.5];
        self.blast(center, SPIKE_BLAST, false, service);
        let data = &self.shared.world.blocks;
        let random = &mut self.random;
        let raised = service.edit(chunk, |view| {
            placement::end_spike(data, view, &spike, random);
        });
        if let Some(((), edited)) = raised {
            self.publish(edited);
        }
        let position = [center[0], f64::from(top + 1), center[2]];
        let yaw = self.random.next_float() * 360.0;
        self.add_spike_crystal(position, yaw, SKY);
    }

    fn blast(&mut self, center: [f64; 3], radius: f32, harmless: bool, service: &ChunkService) {
        let boom = Boom {
            center,
            radius,
            fire: false,
            decay: self.shared.rules.on(Rule::BlockExplosionDropDecay),
            cause: Cause::Explosion,
            flooded: None,
            harmless,
            spare_rails: false,
            gust: None,
            skull: None,
        };
        self.explode(&boom, service);
    }

    /// Последний этап: новый дракон, а кристаллы подиума взрываются и пропадают.
    fn finish_revival(&mut self, fight: &mut Fight, crystals: &[i32], service: &ChunkService) {
        fight.revival = None;
        fight.killed = false;
        fight.dragon = None;
        fight.progress = 1.0;
        self.find_or_make_dragon(fight);
        fight.unseen = 0;
        for &id in &fight.viewers {
            self.achieve(id, Event::Summoned(Subject::of(DRAGON)));
        }
        self.release_spike_crystals(fight.seed);
        for &crystal in crystals {
            let Some(position) = self.decor_position(crystal) else {
                continue;
            };
            self.aim_crystals(&[crystal], None);
            self.discard_crystal(crystal);
            // взрыв кристалла блоков не трогает (`ExplosionInteraction.NONE`)
            self.blast(position, CRYSTAL_BLAST, true, service);
        }
    }

    /// `abortRespawnSequence`: кристалл подиума разбит.
    pub(super) fn abort_revival(&mut self, fight: &mut Fight, service: &ChunkService) {
        fight.revival = None;
        self.release_spike_crystals(fight.seed);
        self.build_podium(fight, true, service);
    }

    /// `resetSpikeCrystals`.
    fn release_spike_crystals(&mut self, seed: i64) {
        let floor = f64::from(self.dimension.vert.min_y);
        for spike in spikes_for_seed(seed) {
            let (x, z, r) = (spike.center_x, spike.center_z, spike.radius);
            let low = [f64::from(x - r), floor, f64::from(z - r)];
            let high = [f64::from(x + r), 2000.0, f64::from(z + r)];
            for (crystal, ..) in self.crystals_around(low, high) {
                self.release_crystal(crystal);
            }
        }
    }
}
