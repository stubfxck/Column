//! Табло и команды игроков в самой игре: что получает вошедший, как показаны имена, кого
//! нельзя ранить и кому виден рассказ о смерти.

use std::sync::MutexGuard;

use column_protocol::clientbound::play;
use column_protocol::text::Text;

use super::Game;
use crate::ops::format_uuid;
use crate::scoreboard::{COLORS, Score, Scoreboard};

/// Критерии, что следят за состоянием игрока, в порядке ванили.
const WATCHED: [&str; 6] = ["health", "food", "air", "armor", "xp", "level"];

/// Кому идет сообщение о смерти, когда команда погибшего скрывает его от части игроков.
pub(super) enum Audience {
    /// Товарищам по команде, кроме него самого.
    Teammates { team: String, dead: u128 },
    /// Всем, кто не в этой команде.
    Outsiders(String),
}

impl Game<'_> {
    pub(super) fn table(&self) -> MutexGuard<'_, Scoreboard> {
        self.shared.scoreboard.lock().expect("табло")
    }

    /// Табло и боссбары вошедшего игрока.
    pub(super) fn send_boards(&self, id: u64) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let board = self.table().full();
        let bars = self.shared.bossbars.lock().expect("боссбары").greet(player.uuid);
        for packet in board.into_iter().chain(bars) {
            player.out.packet(packet);
        }
    }

    /// Пакет игроку с этим UUID, если он в этом измерении.
    pub(super) fn send_to_player(&self, uuid: u128, packet: &[u8]) {
        for player in self.players.values().filter(|p| p.uuid == uuid) {
            player.out.packet(packet.to_vec());
        }
    }

    /// Имя так, как его показывает команда участника (`getDisplayName`).
    pub(super) fn team_name(&self, member: &str, name: Text) -> Text {
        self.table().shown_name(member, name)
    }

    /// `canHarmPlayer` двух игроков.
    pub(super) fn may_harm(&self, attacker: u64, victim: u64) -> bool {
        let pair = (self.players.get(&attacker), self.players.get(&victim));
        match pair {
            (Some(a), Some(v)) => self.table().may_harm(&a.name, &v.name),
            _ => true,
        }
    }

    /// Два игрока в одной команде.
    pub(super) fn allied_players(&self, one: u64, other: u64) -> bool {
        let pair = (self.players.get(&one), self.players.get(&other));
        match pair {
            (Some(a), Some(b)) => self.table().allied(&a.name, &b.name),
            _ => false,
        }
    }

    /// Сообщение о смерти: команда погибшего решает, кому его показать
    /// (`deathMessageVisibility`).
    pub(super) fn announce_death(&mut self, name: &str, uuid: u128, message: &Text) {
        let rule = self.table().team_of(name).map(|t| (t.name.clone(), t.death_message));
        let audience = match rule {
            // `always`
            None | Some((_, 0)) => {
                self.announce(message);
                return;
            }
            // `never`
            Some((_, 1)) => None,
            // `hideForOtherTeams`
            Some((team, 2)) => Some(Audience::Teammates { team, dead: uuid }),
            Some((team, _)) => Some(Audience::Outsiders(team)),
        };
        println!("{}", self.shared.language.render(message));
        if let Some(audience) = audience {
            self.notices.push((audience, play::system_chat(message, false)));
        }
    }

    /// Счет игрока по целям на здоровье, еду, воздух, броню и опыт (`ServerPlayer.doTick`):
    /// пишется только то, что изменилось.
    pub(super) fn score_vitals(&mut self, id: u64) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let vitals = &player.vitals;
        let now = [
            (vitals.health + vitals.absorption).ceil() as i32,
            vitals.food,
            vitals.air,
            self.attribute(player, "minecraft:armor") as i32,
            player.xp.total(),
            player.xp.level,
        ];
        if vitals.scored == Some(now) {
            return;
        }
        let before = vitals.scored;
        let name = player.name.clone();
        {
            let mut board = self.table();
            if board.watches_vitals() {
                let shown = board.shown_name(&name, Text::literal(name.clone())).tag();
                for (i, &criteria) in WATCHED.iter().enumerate() {
                    if before.is_none_or(|b| b[i] != now[i]) {
                        board.for_criteria(criteria, &name, Some(&shown), |s| s.value = now[i]);
                    }
                }
            }
        }
        if let Some(player) = self.players.get_mut(&id) {
            player.vitals.scored = Some(now);
        }
    }

    /// Смерть игрока: счет смертей и убийство тому, кто бил последним.
    pub(super) fn score_death(&mut self, name: &str, killer: Option<&str>) {
        let mut board = self.table();
        let shown = board.shown_name(name, Text::literal(name)).tag();
        board.for_criteria("deathCount", name, Some(&shown), increment);
        if let Some(killer) = killer {
            award_kill(&mut board, killer, name, true);
        }
    }

    /// Убийство существа игроком.
    pub(super) fn score_kill(&self, killer: u64, victim: u128) {
        if let Some(player) = self.players.get(&killer) {
            let victim = format_uuid(victim);
            award_kill(&mut self.table(), &player.name, &victim, false);
        }
    }

    /// Существо и игрок в одной команде: такого оно целью не выбирает (`TargetingConditions`).
    pub(super) fn sides_with(&self, mob: u128, player: u64) -> bool {
        let Some(player) = self.players.get(&player) else {
            return false;
        };
        let board = self.table();
        board.has_members() && board.allied(&format_uuid(mob), &player.name)
    }

    /// Пропавшее насовсем существо теряет счета и команду (`Scoreboard.entityRemoved`).
    pub(super) fn forget_scores(&self, mob: u128) {
        let owner = format_uuid(mob);
        let mut board = self.table();
        board.reset_all(&owner);
        board.leave_team(&owner);
    }

    /// Отдает пакет тем игрокам этого измерения, кому он предназначен.
    pub(super) fn notify(&self, audience: &Audience, packet: &[u8]) {
        let board = self.table();
        for player in self.players.values() {
            let team = board.team_of(&player.name).map(|t| t.name.as_str());
            let hears = match audience {
                Audience::Teammates { team: own, dead } => {
                    team == Some(own.as_str()) && player.uuid != *dead
                }
                Audience::Outsiders(own) => team != Some(own.as_str()),
            };
            if hears {
                player.out.packet(packet.to_vec());
            }
        }
    }
}

fn increment(score: &mut Score) {
    score.value = score.value.wrapping_add(1);
}

/// `ServerPlayer.awardKillScore`: убийства и убийства между командами.
fn award_kill(board: &mut Scoreboard, killer: &str, victim: &str, player: bool) {
    if killer == victim {
        return;
    }
    let shown = board.shown_name(killer, Text::literal(killer)).tag();
    board.for_criteria("totalKillCount", killer, Some(&shown), increment);
    if player {
        board.for_criteria("playerKillCount", killer, Some(&shown), increment);
    }
    // убившему по цвету команды убитого, убитому по цвету команды убившего
    if let Some(color) = board.team_of(victim).and_then(|t| t.color) {
        let criteria = format!("teamkill.{}", COLORS[color]);
        board.for_criteria(&criteria, killer, Some(&shown), increment);
    }
    if let Some(color) = board.team_of(killer).and_then(|t| t.color) {
        let criteria = format!("killedByTeam.{}", COLORS[color]);
        board.for_criteria(&criteria, victim, None, increment);
    }
}
