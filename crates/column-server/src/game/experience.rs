//! Опыт игрока: уровни и полоска (`Player.giveExperiencePoints`), сохранение и рассылка.

use column_protocol::clientbound::play;
use column_worldgen::nbt::Tag;
use column_worldgen::random::Random;

use super::{Game, Player};

/// `SoundSource.PLAYERS`.
const PLAYERS_SOURCE: i32 = 7;
/// Звук нового уровня не чаще раза в столько тиков.
const LEVEL_SOUND_PAUSE: i64 = 100;

#[derive(Default)]
pub(super) struct Experience {
    pub level: i32,
    /// Доля пройденного до следующего уровня.
    pub progress: f32,
    total: i32,
    score: i32,
    /// Зерно стола зачаровывания.
    seed: i32,
    /// Тик, на котором играл звук уровня.
    rang: i64,
    /// Что разослано клиенту; `None` требует разослать заново.
    pub sent: Option<(u32, i32, i32)>,
    /// Пауза перед следующей подобранной сферой.
    pub delay: i32,
}

impl Experience {
    /// Зерно стола зачарований.
    pub fn seed(&self) -> i32 {
        self.seed
    }

    pub fn reseed(&mut self, seed: i32) {
        self.seed = seed;
    }

    /// Весь накопленный опыт.
    pub fn total(&self) -> i32 {
        self.total
    }

    /// `getXpNeededForNextLevel`.
    pub fn needed(&self) -> i32 {
        match self.level {
            30.. => 112 + (self.level - 30) * 9,
            15.. => 37 + (self.level - 15) * 5,
            _ => 7 + self.level * 2,
        }
    }

    /// `giveExperienceLevels`; `true`, если достигнут уровень, о котором стоит прозвенеть.
    pub fn add_levels(&mut self, amount: i32) -> bool {
        self.level = self.level.saturating_add(amount);
        if self.level < 0 {
            self.level = 0;
            self.progress = 0.0;
            self.total = 0;
        }
        amount > 0 && self.level % 5 == 0
    }

    /// `giveExperiencePoints`; `true`, если по дороге был уровень со звуком.
    pub fn add_points(&mut self, amount: i32) -> bool {
        let mut ring = false;
        self.score = self.score.wrapping_add(amount);
        self.progress += amount as f32 / self.needed() as f32;
        self.total = self.total.saturating_add(amount).max(0);
        while self.progress < 0.0 {
            let remaining = self.progress * self.needed() as f32;
            if self.level > 0 {
                self.add_levels(-1);
                self.progress = 1.0 + remaining / self.needed() as f32;
            } else {
                self.add_levels(-1);
                self.progress = 0.0;
            }
        }
        while self.progress >= 1.0 {
            self.progress = (self.progress - 1.0) * self.needed() as f32;
            ring |= self.add_levels(1);
            self.progress /= self.needed() as f32;
        }
        ring
    }

    /// `setExperiencePoints`: не дальше, чем за очко до следующего уровня.
    pub fn set_points(&mut self, amount: i32) {
        let limit = self.needed() as f32;
        self.progress = (amount as f32 / limit).clamp(0.0, (limit - 1.0) / limit);
    }

    /// Очки на полоске (`experience query points`).
    pub fn points(&self) -> i32 {
        (self.progress * self.needed() as f32).floor() as i32
    }

    /// Сколько опыта оставляет умерший.
    pub fn reward(&self) -> i32 {
        self.level.saturating_mul(7).clamp(0, 100)
    }

    /// После смерти без `keep_inventory` остается только зерно чар.
    pub fn forget(&mut self) {
        *self = Self {
            seed: self.seed,
            ..Self::default()
        };
    }

    pub fn load(&mut self, data: &Tag) {
        let number = |name: &str| data.get(name).and_then(Tag::as_int).unwrap_or(0);
        self.level = number("XpLevel").max(0);
        self.total = number("XpTotal").max(0);
        self.score = number("Score");
        self.seed = number("XpSeed");
        if let Some(Tag::Float(progress)) = data.get("XpP") {
            self.progress = progress.clamp(0.0, 1.0);
        }
    }

    pub fn save(&self) -> [(&'static str, Tag); 5] {
        [
            ("XpP", Tag::Float(self.progress)),
            ("XpLevel", Tag::Int(self.level)),
            ("XpTotal", Tag::Int(self.total)),
            ("XpSeed", Tag::Int(self.seed)),
            ("Score", Tag::Int(self.score)),
        ]
    }

    /// Пакет, если клиент видит другое.
    pub fn report(&mut self) -> Option<Vec<u8>> {
        let now = (self.progress.to_bits(), self.level, self.total);
        (self.sent != Some(now)).then(|| {
            self.sent = Some(now);
            play::set_experience(self.progress, self.level, self.total)
        })
    }
}

/// Опыт, который оставляет сломанный игроком блок (`spawnAfterBreak`). `silk` у инструмента с
/// шелковым касанием: кроме спавнера, с ним блоки опыта не дают.
pub(super) fn block_reward(name: &str, silk: bool, random: &mut impl Random) -> i32 {
    let name = name.trim_start_matches("minecraft:");
    if name == "spawner" {
        return 15 + random.next_int_bounded(15) + random.next_int_bounded(15);
    }
    if silk {
        return 0;
    }
    let (min, max) = match name.trim_start_matches("deepslate_") {
        "coal_ore" => (0, 2),
        "nether_gold_ore" => (0, 1),
        "lapis_ore" | "nether_quartz_ore" => (2, 5),
        "diamond_ore" | "emerald_ore" => (3, 7),
        "redstone_ore" => (1, 5),
        "sculk" => return 1,
        "sculk_catalyst" | "sculk_sensor" | "calibrated_sculk_sensor" | "sculk_shrieker" => {
            return 5;
        }
        _ => return 0,
    };
    min + random.next_int_bounded(max - min + 1)
}

impl Game<'_> {
    /// Опыт за переплавленное (`createExperience`): дробная часть выпадает с такой вероятностью.
    pub(super) fn furnace_reward(&mut self, used: &[(String, i32)], at: [f64; 3]) {
        for (recipe, count) in used {
            let total = *count as f32 * self.shared.recipes.experience(recipe);
            let mut reward = total.floor() as i32;
            let fraction = total - total.floor();
            if fraction != 0.0 && self.random.next_float() < fraction {
                reward += 1;
            }
            self.award(at, reward);
        }
    }

    pub(super) fn give_points(&mut self, id: u64, amount: i32) {
        if let Some(player) = self.players.get_mut(&id)
            && player.xp.add_points(amount)
        {
            self.ring_level(id);
        }
    }

    pub(super) fn give_levels(&mut self, id: u64, amount: i32) {
        if let Some(player) = self.players.get_mut(&id)
            && player.xp.add_levels(amount)
        {
            self.ring_level(id);
        }
    }

    fn ring_level(&mut self, id: u64) {
        let now = self.game_time;
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        if now - player.xp.rang <= LEVEL_SOUND_PAUSE {
            return;
        }
        player.xp.rang = now;
        let volume = 0.75 * (player.xp.level as f32 / 30.0).min(1.0);
        let at = player.position;
        let Ok(sound) = self
            .shared
            .registries
            .id("sound_event", "minecraft:entity.player.levelup")
        else {
            return;
        };
        let packet = play::sound(
            sound,
            PLAYERS_SOURCE,
            at,
            volume,
            1.0,
            self.random.next_long(),
        );
        let range = 16.0 * f64::from(volume.max(1.0));
        self.send_near_except(at, range, None, &packet);
    }
}

/// Шлет клиенту полоску, если она сменилась.
pub(super) fn report(player: &mut Player) {
    if let Some(packet) = player.xp.report() {
        player.out.packet(packet);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_follow_the_vanilla_table() {
        let mut xp = Experience::default();
        assert_eq!(xp.needed(), 7);
        assert!(!xp.add_points(7));
        assert_eq!((xp.level, xp.points(), xp.needed()), (1, 0, 9));
        // до 30 уровня всего 1395 очков
        let mut xp = Experience::default();
        assert!(xp.add_points(1395));
        assert_eq!((xp.level, xp.points(), xp.needed()), (30, 0, 112));
        xp.add_points(-1);
        assert_eq!((xp.level, xp.points()), (29, 106));
        assert_eq!(xp.reward(), 100);
        xp.set_points(1000);
        assert_eq!(xp.points(), xp.needed() - 1);
        xp.add_levels(-40);
        assert_eq!((xp.level, xp.progress, xp.total), (0, 0.0, 0));
    }
}
