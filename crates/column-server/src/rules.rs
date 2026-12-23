//! Правила игры (`GameRules`): имена, значения по умолчанию и границы в порядке регистрации ванили.
//! От этого порядка зависят дерево `/gamerule` и его подсказки. `max_minecart_speed` есть только в
//! эксперименте с вагонетками и сюда не входит.

use std::sync::atomic::{AtomicI32, Ordering};

use column_storage::RuleValue;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Flag,
    Number { min: i32, max: i32 },
}

#[derive(Debug)]
pub struct Info {
    pub rule: Rule,
    /// С пространством имен, как в файле мира.
    pub id: &'static str,
    pub name: &'static str,
    pub kind: Kind,
    pub default: i32,
}

const fn number(min: i32) -> Kind {
    Kind::Number { min, max: i32::MAX }
}

macro_rules! rules {
    ($($rule:ident $name:literal $kind:expr, $default:expr;)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Rule {
            $($rule),*
        }

        pub const RULES: &[Info] = &[$(Info {
            rule: Rule::$rule,
            id: concat!("minecraft:", $name),
            name: $name,
            kind: $kind,
            default: $default,
        }),*];
    };
}

rules! {
    AdvanceTime "advance_time" Kind::Flag, 1;
    AdvanceWeather "advance_weather" Kind::Flag, 1;
    AllowNetherPortals "allow_entering_nether_using_portals" Kind::Flag, 1;
    BlockDrops "block_drops" Kind::Flag, 1;
    BlockExplosionDropDecay "block_explosion_drop_decay" Kind::Flag, 1;
    CommandBlocksWork "command_blocks_work" Kind::Flag, 1;
    CommandBlockOutput "command_block_output" Kind::Flag, 1;
    DrowningDamage "drowning_damage" Kind::Flag, 1;
    ElytraMovementCheck "elytra_movement_check" Kind::Flag, 1;
    EnderPearlsVanishOnDeath "ender_pearls_vanish_on_death" Kind::Flag, 1;
    EntityDrops "entity_drops" Kind::Flag, 1;
    FallDamage "fall_damage" Kind::Flag, 1;
    FireDamage "fire_damage" Kind::Flag, 1;
    FireSpreadRadius "fire_spread_radius_around_player" number(-1), 128;
    ForgiveDeadPlayers "forgive_dead_players" Kind::Flag, 1;
    FreezeDamage "freeze_damage" Kind::Flag, 1;
    GlobalSoundEvents "global_sound_events" Kind::Flag, 1;
    ImmediateRespawn "immediate_respawn" Kind::Flag, 0;
    KeepInventory "keep_inventory" Kind::Flag, 0;
    LavaSourceConversion "lava_source_conversion" Kind::Flag, 0;
    LimitedCrafting "limited_crafting" Kind::Flag, 0;
    LocatorBar "locator_bar" Kind::Flag, 1;
    LogAdminCommands "log_admin_commands" Kind::Flag, 1;
    MaxBlockModifications "max_block_modifications" number(1), 32768;
    MaxCommandForks "max_command_forks" number(0), 65536;
    MaxCommandSequenceLength "max_command_sequence_length" number(0), 65536;
    MaxEntityCramming "max_entity_cramming" number(0), 24;
    MaxSnowAccumulationHeight "max_snow_accumulation_height" Kind::Number { min: 0, max: 8 }, 1;
    MobDrops "mob_drops" Kind::Flag, 1;
    MobExplosionDropDecay "mob_explosion_drop_decay" Kind::Flag, 1;
    MobGriefing "mob_griefing" Kind::Flag, 1;
    NaturalHealthRegeneration "natural_health_regeneration" Kind::Flag, 1;
    PlayerMovementCheck "player_movement_check" Kind::Flag, 1;
    NetherPortalCreativeDelay "players_nether_portal_creative_delay" number(0), 0;
    NetherPortalDefaultDelay "players_nether_portal_default_delay" number(0), 80;
    SleepingPercentage "players_sleeping_percentage" number(0), 100;
    ProjectilesCanBreakBlocks "projectiles_can_break_blocks" Kind::Flag, 1;
    Pvp "pvp" Kind::Flag, 1;
    Raids "raids" Kind::Flag, 1;
    RandomTickSpeed "random_tick_speed" number(0), 3;
    ReducedDebugInfo "reduced_debug_info" Kind::Flag, 0;
    RespawnRadius "respawn_radius" number(0), 10;
    SendCommandFeedback "send_command_feedback" Kind::Flag, 1;
    ShowAdvancementMessages "show_advancement_messages" Kind::Flag, 1;
    ShowDeathMessages "show_death_messages" Kind::Flag, 1;
    SpawnerBlocksWork "spawner_blocks_work" Kind::Flag, 1;
    SpawnMobs "spawn_mobs" Kind::Flag, 1;
    SpawnMonsters "spawn_monsters" Kind::Flag, 1;
    SpawnPatrols "spawn_patrols" Kind::Flag, 1;
    SpawnPhantoms "spawn_phantoms" Kind::Flag, 1;
    SpawnWanderingTraders "spawn_wandering_traders" Kind::Flag, 1;
    SpawnWardens "spawn_wardens" Kind::Flag, 1;
    SpectatorsGenerateChunks "spectators_generate_chunks" Kind::Flag, 1;
    SpreadVines "spread_vines" Kind::Flag, 1;
    TntExplodes "tnt_explodes" Kind::Flag, 1;
    TntExplosionDropDecay "tnt_explosion_drop_decay" Kind::Flag, 0;
    UniversalAnger "universal_anger" Kind::Flag, 0;
    WaterSourceConversion "water_source_conversion" Kind::Flag, 1;
}

impl Rule {
    pub fn info(self) -> &'static Info {
        &RULES[self as usize]
    }

    pub fn by_id(id: &str) -> Option<Self> {
        RULES
            .iter()
            .find(|info| info.id == id)
            .map(|info| info.rule)
    }

    /// Значение строкой, как в сообщениях команды и пакете клиенту.
    pub fn show(self, value: i32) -> String {
        match self.info().kind {
            Kind::Flag => (value != 0).to_string(),
            Kind::Number { .. } => value.to_string(),
        }
    }

    /// Разбор строки от клиента (`GameRule.deserialize`).
    pub fn read(self, text: &str) -> Option<i32> {
        match self.info().kind {
            Kind::Flag => match text {
                "true" => Some(1),
                "false" => Some(0),
                _ => None,
            },
            Kind::Number { min, max } => text.parse().ok().filter(|v| (min..=max).contains(v)),
        }
    }
}

/// Значения правил. Их читают потоки всех измерений, меняются они только командами.
#[derive(Debug)]
pub struct Rules([AtomicI32; RULES.len()]);

impl Default for Rules {
    fn default() -> Self {
        Self(std::array::from_fn(|i| AtomicI32::new(RULES[i].default)))
    }
}

impl Rules {
    /// Значения по умолчанию, поверх них то, что записано в мире. Незнакомое и неподходящее по
    /// типу пропускается.
    pub fn load(saved: &[(String, RuleValue)]) -> Self {
        let rules = Self::default();
        for (id, value) in saved {
            let Some(rule) = Rule::by_id(id) else {
                continue;
            };
            match (rule.info().kind, *value) {
                (Kind::Flag, RuleValue::Flag(on)) => rules.set(rule, i32::from(on)),
                (Kind::Number { min, max }, RuleValue::Number(v)) if (min..=max).contains(&v) => {
                    rules.set(rule, v);
                }
                _ => {}
            }
        }
        rules
    }

    pub fn saved(&self) -> impl Iterator<Item = (&'static str, RuleValue)> {
        RULES.iter().map(|info| {
            let value = self.get(info.rule);
            let value = match info.kind {
                Kind::Flag => RuleValue::Flag(value != 0),
                Kind::Number { .. } => RuleValue::Number(value),
            };
            (info.id, value)
        })
    }

    pub fn get(&self, rule: Rule) -> i32 {
        self.0[rule as usize].load(Ordering::Relaxed)
    }

    pub fn on(&self, rule: Rule) -> bool {
        self.get(rule) != 0
    }

    pub fn set(&self, rule: Rule, value: i32) {
        self.0[rule as usize].store(value, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_rules_come_back() {
        let rules = Rules::default();
        rules.set(Rule::KeepInventory, 1);
        rules.set(Rule::RandomTickSpeed, 40);
        let saved: Vec<(String, RuleValue)> = rules
            .saved()
            .map(|(id, value)| (id.to_string(), value))
            .chain([("mod:unknown".to_string(), RuleValue::Number(1))])
            .collect();
        let loaded = Rules::load(&saved);
        assert!(loaded.on(Rule::KeepInventory));
        assert_eq!(loaded.get(Rule::RandomTickSpeed), 40);
        assert_eq!(loaded.get(Rule::SleepingPercentage), 100);
        for info in RULES {
            assert_eq!(info.rule.info().name, info.name);
            assert_eq!(
                info.rule.read(&info.rule.show(info.default)),
                Some(info.default)
            );
        }
    }
}
