//! Команды `scoreboard`, `team`, `teammsg`, `trigger` и `bossbar`.

use std::sync::MutexGuard;

use column_protocol::clientbound::play;
use column_protocol::text::Text;
use column_worldgen::nbt::Tag;

use super::super::dimensions::Dimensions;
use super::{Found, Outcome, Source, board_key, error, list, number, translate};
use crate::bossbar::Bossbars;
use crate::command::args::java_uuid;
use crate::command::board::{
    BarChange, BarCommand, BarValue, BoardCommand, Holder, Modify, ScoreCommand, TeamChange,
    TeamCommand,
};
use crate::command::{Message, Selector};
use crate::scoreboard::{
    COLLISION, COLORS, Objective, SLOTS, Scoreboard, Team, VISIBILITY, hovered, read_only,
};

/// Участник табло, найденный доводом команды.
pub(super) struct Member {
    /// Имя в табло: у игрока ник, у существа UUID.
    key: String,
    /// Как его называют в ответах (`getFeedbackDisplayName`).
    shown: Text,
    /// Имя для показа (`getDisplayName`); есть только у сущностей.
    display: Option<Tag>,
}

impl Member {
    /// Ключ в табло и имя, под которым счет показывают.
    pub(super) fn stored(self) -> (String, Option<Tag>) {
        (self.key, self.display)
    }

    fn named(name: &str) -> Self {
        Self {
            key: name.to_string(),
            shown: Text::literal(name),
            display: None,
        }
    }
}

/// `floorDiv` и `floorMod` Java с переполнением по кругу.
fn divided(a: i32, b: i32) -> i32 {
    let quotient = a.wrapping_div(b);
    let uneven = a.wrapping_rem(b) != 0 && (a < 0) != (b < 0);
    if uneven { quotient - 1 } else { quotient }
}

fn remainder(a: i32, b: i32) -> i32 {
    let rest = a.wrapping_rem(b);
    let fits = rest == 0 || (rest < 0) == (b < 0);
    if fits { rest } else { rest + b }
}

/// Ответ об одном участнике или о нескольких: первый довод это имя или число.
fn counted(key: &str, members: &[Member]) -> (String, Text) {
    match members {
        [one] => (format!("{key}.single"), one.shown.clone()),
        _ => (format!("{key}.multiple"), number(members.len())),
    }
}

fn names(list_of: &[Member]) -> Text {
    list(list_of.iter().map(|m| m.shown.clone()))
}

impl Dimensions<'_, '_> {
    pub(super) fn board(&self) -> MutexGuard<'_, Scoreboard> {
        self.shared.scoreboard.lock().expect("табло")
    }

    pub(super) fn bars(&self) -> MutexGuard<'_, Bossbars> {
        self.shared.bossbars.lock().expect("боссбары")
    }

    pub(super) fn board_command(&mut self, source: &Source, command: BoardCommand) -> Outcome {
        let result = match command {
            BoardCommand::Score(command) => self.score_command(source, command),
            BoardCommand::Team(command) => self.team_command(source, command),
            BoardCommand::TeamMessage(message) => self.team_message(source, &message),
            BoardCommand::Trigger(objective, change) => self.trigger(source, &objective, change),
            BoardCommand::Bar(command) => self.bar_command(source, command),
        };
        self.settle();
        result
    }

    /// Имя игрока с приставкой и цветом его команды.
    pub(super) fn player_name(&self, name: &str) -> Text {
        let plain = Text::literal(name);
        match self.board().team_of(name) {
            Some(team) => team.decorate(plain),
            None => plain,
        }
    }

    fn member_of(&self, found: &Found) -> Member {
        let key = board_key(found);
        let display = self.display(found);
        Member {
            shown: hovered(&display, &key),
            display: Some(display.tag()),
            key,
        }
    }

    /// Кого называет довод; `*` это все, у кого есть счета.
    pub(super) fn members(&mut self, source: &Source, holder: &Holder) -> Result<Vec<Member>, Text> {
        let found = match holder {
            Holder::All => {
                let all: Vec<Member> = self.board().owners().map(|n| Member::named(n)).collect();
                if all.is_empty() {
                    return Err(error("argument.scoreHolder.empty"));
                }
                return Ok(all);
            }
            Holder::Selected(selector) => self.entities(source, selector)?,
            // с `#` начинаются имена, за которыми никого нет
            Holder::Name(name) if name.starts_with('#') => return Ok(vec![Member::named(name)]),
            Holder::Name(name) => {
                let found = match java_uuid(name) {
                    Some(uuid) => self.select(source, &Selector::Uuid(uuid)),
                    None => {
                        let mut online = self.select(source, &Selector::Name(name.clone()));
                        online.truncate(1);
                        online
                    }
                };
                if found.is_empty() {
                    return Ok(vec![Member::named(name)]);
                }
                found
            }
        };
        Ok(found.iter().map(|f| self.member_of(f)).collect())
    }

    pub(super) fn member(&mut self, source: &Source, holder: &Holder) -> Result<Member, Text> {
        let mut found = self.members(source, holder)?;
        Ok(found.swap_remove(0))
    }

    pub(super) fn objective(&self, name: &str) -> Result<Objective, Text> {
        let found = self.board().objective(name).cloned();
        found.ok_or_else(|| translate("arguments.objective.notFound", vec![name.into()]))
    }

    /// Цель, счет по которой командам можно менять.
    fn writable(&self, name: &str) -> Result<Objective, Text> {
        let found = self.objective(name)?;
        if read_only(&found.criteria) {
            return Err(translate("arguments.objective.readonly", vec![name.into()]));
        }
        Ok(found)
    }

    fn score_command(&mut self, source: &Source, command: ScoreCommand) -> Outcome {
        let mut result = 0;
        match command {
            ScoreCommand::ListObjectives => {
                let titles: Vec<Text> = self.board().objectives().iter().map(Objective::title).collect();
                result = titles.len() as i32;
                if titles.is_empty() {
                    self.tell(source, error("commands.scoreboard.objectives.list.empty"));
                } else {
                    let args = vec![number(titles.len()), list(titles)];
                    let key = "commands.scoreboard.objectives.list.success";
                    self.tell(source, translate(key, args));
                }
            }
            ScoreCommand::Add {
                name,
                criteria,
                display,
            } => {
                if self.board().objective(&name).is_some() {
                    return Err(error("commands.scoreboard.objectives.add.duplicate"));
                }
                let display = match display {
                    Some(display) => self.resolved(source, &display),
                    None => Tag::String(name.clone()),
                };
                let objective = Objective {
                    hearts: criteria == "health",
                    name,
                    criteria,
                    display,
                    auto_update: false,
                    format: None,
                };
                let title = objective.title();
                self.board().add_objective(objective);
                result = self.board().objectives().len() as i32;
                let key = "commands.scoreboard.objectives.add.success";
                self.report(source, translate(key, vec![title]));
            }
            ScoreCommand::Modify { objective, change } => {
                self.modify_objective(source, &objective, change)?;
            }
            ScoreCommand::Remove(name) => {
                let title = self.objective(&name)?.title();
                self.board().remove_objective(&name);
                result = self.board().objectives().len() as i32;
                let key = "commands.scoreboard.objectives.remove.success";
                self.report(source, translate(key, vec![title]));
            }
            ScoreCommand::SetDisplay { slot, objective } => {
                let shown = self.board().displayed(slot).map(str::to_string);
                let Some(name) = objective else {
                    if shown.is_none() {
                        return Err(error("commands.scoreboard.objectives.display.alreadyEmpty"));
                    }
                    self.board().set_display(slot, None);
                    let key = "commands.scoreboard.objectives.display.cleared";
                    self.report(source, translate(key, vec![SLOTS[slot].into()]));
                    return Ok(0);
                };
                let found = self.objective(&name)?;
                if shown.as_deref() == Some(name.as_str()) {
                    return Err(error("commands.scoreboard.objectives.display.alreadySet"));
                }
                self.board().set_display(slot, Some(&name));
                let args = vec![SLOTS[slot].into(), Text::raw(found.display)];
                let key = "commands.scoreboard.objectives.display.set";
                self.report(source, translate(key, args));
            }
            ScoreCommand::ListPlayers(None) => {
                let owners: Vec<Text> = self.board().owners().map(Text::literal).collect();
                result = owners.len() as i32;
                if owners.is_empty() {
                    self.tell(source, error("commands.scoreboard.players.list.empty"));
                } else {
                    let args = vec![number(owners.len()), list(owners)];
                    let key = "commands.scoreboard.players.list.success";
                    self.tell(source, translate(key, args));
                }
            }
            ScoreCommand::ListPlayers(Some(target)) => {
                let target = self.member(source, &target)?;
                let entries: Vec<(Text, i32)> = {
                    let board = self.board();
                    let scores = board.scores_of(&target.key);
                    let titled = scores.iter().filter_map(|&(name, value)| {
                        Some((board.objective(name)?.title(), value))
                    });
                    titled.collect()
                };
                result = entries.len() as i32;
                if entries.is_empty() {
                    let key = "commands.scoreboard.players.list.entity.empty";
                    self.tell(source, translate(key, vec![target.shown]));
                } else {
                    let args = vec![target.shown, number(entries.len())];
                    let key = "commands.scoreboard.players.list.entity.success";
                    self.tell(source, translate(key, args));
                    for (title, value) in entries {
                        let key = "commands.scoreboard.players.list.entity.entry";
                        self.tell(source, translate(key, vec![title, number(value)]));
                    }
                }
            }
            ScoreCommand::Get { target, objective } => {
                let target = self.member(source, &target)?;
                let found = self.objective(&objective)?;
                let value = self.board().score(&target.key, &objective).map(|s| s.value);
                let Some(value) = value else {
                    let args = vec![objective.into(), target.shown];
                    return Err(translate("commands.scoreboard.players.get.null", args));
                };
                let args = vec![target.shown, number(value), found.title()];
                let key = "commands.scoreboard.players.get.success";
                self.tell(source, translate(key, args));
                result = value;
            }
            ScoreCommand::Set {
                targets,
                objective,
                value,
            } => {
                let targets = self.members(source, &targets)?;
                let title = self.writable(&objective)?.title();
                for target in &targets {
                    let name = target.display.as_ref();
                    let mut board = self.board();
                    board.edit_score(&target.key, &objective, name, |s| s.value = value);
                }
                result = value.wrapping_mul(targets.len() as i32);
                let (key, who) = counted("commands.scoreboard.players.set.success", &targets);
                self.report(source, translate(&key, vec![title, who, number(value)]));
            }
            ScoreCommand::Change {
                targets,
                objective,
                value,
                remove,
            } => {
                let targets = self.members(source, &targets)?;
                let title = self.writable(&objective)?.title();
                let by = if remove { value.wrapping_neg() } else { value };
                let mut total = 0i32;
                for target in &targets {
                    let name = target.display.as_ref();
                    let new = self.board().edit_score(&target.key, &objective, name, |s| {
                        s.value = s.value.wrapping_add(by);
                    });
                    total = total.wrapping_add(new);
                }
                result = total;
                let word = if remove { "remove" } else { "add" };
                let key = format!("commands.scoreboard.players.{word}.success");
                let (key, who) = counted(&key, &targets);
                let mut args = vec![number(value), title, who];
                if targets.len() == 1 {
                    args.push(number(total));
                }
                self.report(source, translate(&key, args));
            }
            ScoreCommand::Reset { targets, objective } => {
                let targets = self.members(source, &targets)?;
                let title = match &objective {
                    Some(name) => Some(self.objective(name)?.title()),
                    None => None,
                };
                for target in &targets {
                    match &objective {
                        Some(name) => self.board().reset_one(&target.key, name),
                        None => self.board().reset_all(&target.key),
                    }
                }
                result = targets.len() as i32;
                let kind = if title.is_some() { "specific" } else { "all" };
                let key = format!("commands.scoreboard.players.reset.{kind}");
                let (key, who) = counted(&key, &targets);
                let mut args = vec![who];
                if let Some(title) = title {
                    args.insert(0, title);
                }
                self.report(source, translate(&key, args));
            }
            ScoreCommand::Enable { targets, objective } => {
                let targets = self.members(source, &targets)?;
                let found = self.objective(&objective)?;
                if found.criteria != "trigger" {
                    return Err(error("commands.scoreboard.players.enable.invalid"));
                }
                let mut opened = 0;
                for target in &targets {
                    let mut board = self.board();
                    // заведенный только что счет тоже заперт
                    let locked = board
                        .score(&target.key, &objective)
                        .is_none_or(|s| s.locked);
                    if locked {
                        board.edit_score(&target.key, &objective, None, |s| s.locked = false);
                        opened += 1;
                    }
                }
                if opened == 0 {
                    return Err(error("commands.scoreboard.players.enable.failed"));
                }
                result = opened;
                let (key, who) = counted("commands.scoreboard.players.enable.success", &targets);
                self.report(source, translate(&key, vec![found.title(), who]));
            }
            ScoreCommand::Name {
                targets,
                objective,
                name,
            } => {
                let targets = self.members(source, &targets)?;
                let title = self.objective(&objective)?.title();
                let name = name.map(|n| self.resolved(source, &n));
                for target in &targets {
                    let shown = name.clone();
                    let mut board = self.board();
                    board.edit_score(&target.key, &objective, None, |s| s.display = shown);
                }
                result = targets.len() as i32;
                let word = if name.is_some() { "set" } else { "clear" };
                let key = format!("commands.scoreboard.players.display.name.{word}.success");
                let (key, who) = counted(&key, &targets);
                let mut args = vec![who, title];
                if let Some(name) = name {
                    args.insert(0, Text::raw(name));
                }
                self.report(source, translate(&key, args));
            }
            ScoreCommand::Format {
                targets,
                objective,
                format,
            } => {
                let targets = self.members(source, &targets)?;
                let title = self.objective(&objective)?.title();
                for target in &targets {
                    let format = format.clone();
                    let mut board = self.board();
                    board.edit_score(&target.key, &objective, None, |s| s.format = format);
                }
                result = targets.len() as i32;
                let word = if format.is_some() { "set" } else { "clear" };
                let key = format!("commands.scoreboard.players.display.numberFormat.{word}.success");
                let (key, who) = counted(&key, &targets);
                self.report(source, translate(&key, vec![who, title]));
            }
            ScoreCommand::Operation {
                targets,
                target,
                operation,
                sources,
                source: from,
            } => {
                let targets = self.members(source, &targets)?;
                let title = self.writable(&target)?.title();
                let sources = self.members(source, &sources)?;
                self.objective(&from)?;
                let total = self.operate(&targets, &target, &operation, &sources, &from)?;
                result = total;
                let (key, who) = counted("commands.scoreboard.players.operation.success", &targets);
                let mut args = vec![title, who];
                if targets.len() == 1 {
                    args.push(number(total));
                }
                self.report(source, translate(&key, args));
            }
        }
        Ok(result)
    }

    /// `OperationArgument`: действия идут по порядку, счет источника заводится, если его не было.
    fn operate(
        &mut self,
        targets: &[Member],
        target: &str,
        operation: &str,
        sources: &[Member],
        from: &str,
    ) -> Result<i32, Text> {
        let mut total = 0i32;
        for member in targets {
            let name = member.display.as_ref();
            let mut board = self.board();
            board.ensure_score(&member.key, target);
            for other in sources {
                board.ensure_score(&other.key, from);
                let value = |board: &Scoreboard, key: &str, objective: &str| {
                    board.score(key, objective).map_or(0, |s| s.value)
                };
                let a = value(&board, &member.key, target);
                let b = value(&board, &other.key, from);
                if b == 0 && matches!(operation, "/=" | "%=") {
                    return Err(error("arguments.operation.div0"));
                }
                let new = match operation {
                    "=" => b,
                    "+=" => a.wrapping_add(b),
                    "-=" => a.wrapping_sub(b),
                    "*=" => a.wrapping_mul(b),
                    "/=" => divided(a, b),
                    "%=" => remainder(a, b),
                    "<" => a.min(b),
                    ">" => a.max(b),
                    // `><` меняет счета местами
                    _ => b,
                };
                board.edit_score(&member.key, target, name, |s| s.value = new);
                if operation == "><" {
                    let name = other.display.as_ref();
                    board.edit_score(&other.key, from, name, |s| s.value = a);
                }
            }
            total = total.wrapping_add(board.score(&member.key, target).map_or(0, |s| s.value));
        }
        Ok(total)
    }

    fn modify_objective(&mut self, source: &Source, name: &str, change: Modify) -> Outcome {
        let found = self.objective(name)?;
        let prefix = "commands.scoreboard.objectives.modify";
        match change {
            Modify::Display(display) => {
                let display = self.resolved(source, &display);
                if found.display != display {
                    self.board()
                        .change_objective(name, |o| o.display = display.clone());
                    let title = Objective { display, ..found }.title();
                    let args = vec![name.into(), title];
                    self.report(source, translate(&format!("{prefix}.displayname"), args));
                }
            }
            Modify::Hearts(hearts) => {
                if found.hearts != hearts {
                    self.board().change_objective(name, |o| o.hearts = hearts);
                    let args = vec![found.title()];
                    self.report(source, translate(&format!("{prefix}.rendertype"), args));
                }
            }
            Modify::AutoUpdate(on) => {
                if found.auto_update != on {
                    self.board().change_objective(name, |o| o.auto_update = on);
                    let word = if on { "enable" } else { "disable" };
                    let key = format!("{prefix}.displayAutoUpdate.{word}");
                    let args = vec![name.into(), found.title()];
                    self.report(source, translate(&key, args));
                }
            }
            Modify::Format(format) => {
                let word = if format.is_some() { "set" } else { "clear" };
                self.board().change_objective(name, |o| o.format = format);
                let key = format!("{prefix}.objectiveFormat.{word}");
                self.report(source, translate(&key, vec![name.into()]));
            }
        }
        Ok(0)
    }

    fn team(&self, name: &str) -> Result<Team, Text> {
        let found = self.board().team(name).cloned();
        found.ok_or_else(|| translate("team.notFound", vec![name.into()]))
    }

    fn team_command(&mut self, source: &Source, command: TeamCommand) -> Outcome {
        let result;
        match command {
            TeamCommand::List(None) => {
                let titles: Vec<Text> = self.board().teams().map(Team::title).collect();
                result = titles.len() as i32;
                if titles.is_empty() {
                    self.tell(source, error("commands.team.list.teams.empty"));
                } else {
                    let args = vec![number(titles.len()), list(titles)];
                    self.tell(source, translate("commands.team.list.teams.success", args));
                }
            }
            TeamCommand::List(Some(name)) => {
                let team = self.team(&name)?;
                result = team.players.len() as i32;
                if team.players.is_empty() {
                    let args = vec![team.title()];
                    self.tell(source, translate("commands.team.list.members.empty", args));
                } else {
                    let members = team.players.iter();
                    let members = members.map(|p| Text::literal(p.clone()).colored("green"));
                    let args = vec![team.title(), number(team.players.len()), list(members)];
                    self.tell(source, translate("commands.team.list.members.success", args));
                }
            }
            TeamCommand::Add { name, display } => {
                if self.board().team(&name).is_some() {
                    return Err(error("commands.team.add.duplicate"));
                }
                let display = match display {
                    Some(display) => self.resolved(source, &display),
                    None => Tag::String(name.clone()),
                };
                self.board().add_team(&name, display);
                let title = self.team(&name)?.title();
                result = self.board().teams().count() as i32;
                self.report(source, translate("commands.team.add.success", vec![title]));
            }
            TeamCommand::Remove(name) => {
                let title = self.team(&name)?.title();
                self.board().remove_team(&name);
                result = self.board().teams().count() as i32;
                self.report(source, translate("commands.team.remove.success", vec![title]));
            }
            TeamCommand::Empty(name) => {
                let team = self.team(&name)?;
                if team.players.is_empty() {
                    return Err(error("commands.team.empty.unchanged"));
                }
                for player in &team.players {
                    self.board().leave_team(player);
                }
                result = team.players.len() as i32;
                let args = vec![number(team.players.len()), team.title()];
                self.report(source, translate("commands.team.empty.success", args));
            }
            TeamCommand::Join { team, members } => {
                let title = self.team(&team)?.title();
                let members = match members {
                    Some(holder) => self.members(source, &holder)?,
                    None if source.entity.is_some() => {
                        self.members(source, &Holder::Selected(Selector::Source))?
                    }
                    None => return Err(error("permissions.requires.entity")),
                };
                for member in &members {
                    self.board().join_team(&member.key, &team);
                }
                result = members.len() as i32;
                let (key, who) = counted("commands.team.join.success", &members);
                self.report(source, translate(&key, vec![who, title]));
            }
            TeamCommand::Leave(holder) => {
                let members = self.members(source, &holder)?;
                for member in &members {
                    self.board().leave_team(&member.key);
                }
                result = members.len() as i32;
                let (key, who) = counted("commands.team.leave.success", &members);
                self.report(source, translate(&key, vec![who]));
            }
            TeamCommand::Modify { team, change } => {
                result = self.modify_team(source, &team, change)?;
            }
        }
        Ok(result)
    }

    fn modify_team(&mut self, source: &Source, name: &str, change: TeamChange) -> Outcome {
        let team = self.team(name)?;
        let option = "commands.team.option";
        let unchanged = |word: &str| error(&format!("{option}.{word}.unchanged"));
        let (key, args) = match change {
            TeamChange::Display(display) => {
                let display = self.resolved(source, &display);
                if team.display == display {
                    return Err(unchanged("name"));
                }
                self.board().change_team(name, |t| t.display = display);
                ("name.success".to_string(), vec![self.team(name)?.title()])
            }
            TeamChange::Color(color) => {
                if team.color == color {
                    return Err(unchanged("color"));
                }
                self.board().change_team(name, |t| t.color = color);
                let title = self.team(name)?.title();
                match color {
                    Some(color) => (
                        "color.success".to_string(),
                        vec![title, COLORS[color].into()],
                    ),
                    None => ("color.clear.success".to_string(), vec![title]),
                }
            }
            TeamChange::FriendlyFire(on) | TeamChange::SeeInvisibles(on) => {
                let fire = matches!(change, TeamChange::FriendlyFire(_));
                let word = if fire {
                    "friendlyfire"
                } else {
                    "seeFriendlyInvisibles"
                };
                let now = if fire {
                    team.friendly_fire
                } else {
                    team.see_invisibles
                };
                if now == on {
                    let state = if on { "alreadyEnabled" } else { "alreadyDisabled" };
                    return Err(error(&format!("{option}.{word}.{state}")));
                }
                self.board().change_team(name, |t| {
                    if fire {
                        t.friendly_fire = on;
                    } else {
                        t.see_invisibles = on;
                    }
                });
                let state = if on { "enabled" } else { "disabled" };
                (format!("{word}.{state}"), vec![team.title()])
            }
            TeamChange::NameTag(rule) | TeamChange::DeathMessage(rule) => {
                let tag = matches!(change, TeamChange::NameTag(_));
                let word = if tag {
                    "nametagVisibility"
                } else {
                    "deathMessageVisibility"
                };
                let now = if tag { team.name_tag } else { team.death_message };
                if now == rule {
                    return Err(unchanged(word));
                }
                self.board().change_team(name, |t| {
                    if tag {
                        t.name_tag = rule;
                    } else {
                        t.death_message = rule;
                    }
                });
                let shown = error(&format!("team.visibility.{}", VISIBILITY[rule]));
                (format!("{word}.success"), vec![team.title(), shown])
            }
            TeamChange::Collision(rule) => {
                if team.collision == rule {
                    return Err(unchanged("collisionRule"));
                }
                self.board().change_team(name, |t| t.collision = rule);
                let shown = error(&format!("team.collision.{}", COLLISION[rule]));
                (
                    "collisionRule.success".to_string(),
                    vec![team.title(), shown],
                )
            }
            TeamChange::Prefix(ref text) | TeamChange::Suffix(ref text) => {
                let prefix = matches!(change, TeamChange::Prefix(_));
                let text = self.resolved(source, text);
                let shown = Text::raw(text.clone());
                self.board().change_team(name, |t| {
                    if prefix {
                        t.prefix = text;
                    } else {
                        t.suffix = text;
                    }
                });
                let word = if prefix { "prefix" } else { "suffix" };
                let key = format!("{option}.{word}.success");
                // ваниль не рассказывает об этом другим операторам
                self.tell(source, translate(&key, vec![shown]));
                return Ok(1);
            }
        };
        self.report(source, translate(&format!("{option}.{key}"), args));
        Ok(0)
    }

    /// `teammsg`: сообщение своей команде.
    fn team_message(&mut self, source: &Source, message: &Message) -> Outcome {
        if source.entity.is_none() {
            return Err(error("permissions.requires.entity"));
        }
        let speaker = self.entities(source, &Selector::Source)?.remove(0);
        let Some(team) = self.board().team_of(&board_key(&speaker)).cloned() else {
            return Err(error("commands.teammsg.failed.noteam"));
        };
        let text = self.message(source, message);
        let sender = self.display(&speaker);
        let receivers: Vec<Found> = self
            .roster_found()
            .into_iter()
            .filter(|p| Some(p.id) == source.entity || team.players.contains(&p.name))
            .collect();
        let count = receivers.len() as i32;
        for receiver in receivers {
            let key = if Some(receiver.id) == source.entity {
                "chat.type.team.sent"
            } else {
                "chat.type.team.text"
            };
            let args = vec![team.title(), sender.clone(), text.clone()];
            let packet = play::system_chat(&translate(key, args), false);
            if let Some(player) = self.games[receiver.game].players.get(&receiver.id) {
                player.out.packet(packet);
            }
        }
        Ok(count)
    }

    fn trigger(
        &mut self,
        source: &Source,
        objective: &str,
        change: Option<(bool, i32)>,
    ) -> Outcome {
        if source.player.is_none() {
            return Err(error("permissions.requires.player"));
        }
        let found = self.objective(objective)?;
        if found.criteria != "trigger" {
            return Err(error("commands.trigger.failed.invalid"));
        }
        let display = self.player_name(&source.name).tag();
        let mut score = 0;
        {
            let mut board = self.board();
            let open = board
                .score(&source.name, objective)
                .is_some_and(|s| !s.locked);
            if !open {
                return Err(error("commands.trigger.failed.unprimed"));
            }
            board.edit_score(&source.name, objective, Some(&display), |s| {
                s.locked = true;
                match change {
                    Some((true, value)) => s.value = value,
                    Some((false, value)) => s.value = s.value.wrapping_add(value),
                    None => s.value = s.value.wrapping_add(1),
                }
                score = s.value;
            });
        }
        let title = found.title();
        let text = match change {
            None => translate("commands.trigger.simple.success", vec![title]),
            Some((set, value)) => {
                let word = if set { "set" } else { "add" };
                let key = format!("commands.trigger.{word}.success");
                translate(&key, vec![title, number(value)])
            }
        };
        self.report(source, text);
        // `set` возвращает названное число, остальное новый счет
        Ok(match change {
            Some((true, value)) => value,
            _ => score,
        })
    }

    /// Название полосы с таким именем или отказ.
    fn bar_title(&self, id: &str) -> Result<Text, Text> {
        let found = self.bars().get(id).map(|bar| bar.title(id));
        found.ok_or_else(|| translate("commands.bossbar.unknown", vec![id.into()]))
    }

    fn bar_command(&mut self, source: &Source, command: BarCommand) -> Outcome {
        let result;
        match command {
            BarCommand::Add { id, name } => {
                if self.bars().get(&id).is_some() {
                    return Err(translate("commands.bossbar.create.failed", vec![id.into()]));
                }
                let name = self.resolved(source, &name);
                let uuid = self.games[source.game].new_uuid();
                self.bars().create(&id, uuid, name);
                result = self.bars().bars().count() as i32;
                let args = vec![self.bar_title(&id)?];
                self.report(source, translate("commands.bossbar.create.success", args));
            }
            BarCommand::Remove(id) => {
                let title = self.bar_title(&id)?;
                self.bars().remove(&id);
                result = self.bars().bars().count() as i32;
                let args = vec![title];
                self.report(source, translate("commands.bossbar.remove.success", args));
            }
            BarCommand::List => {
                let titles: Vec<Text> = self.bars().bars().map(|(id, b)| b.title(id)).collect();
                result = titles.len() as i32;
                if titles.is_empty() {
                    self.tell(source, error("commands.bossbar.list.bars.none"));
                } else {
                    let args = vec![number(titles.len()), list(titles)];
                    self.tell(source, translate("commands.bossbar.list.bars.some", args));
                }
            }
            BarCommand::Set { id, change } => result = self.set_bar(source, &id, change)?,
            BarCommand::Get { id, value } => {
                let title = self.bar_title(&id)?;
                let bar = self.bars().get(&id).cloned().expect("полоса только что была");
                let got;
                let text = match value {
                    BarValue::Value => {
                        got = bar.value;
                        let args = vec![title, number(bar.value)];
                        translate("commands.bossbar.get.value", args)
                    }
                    BarValue::Max => {
                        got = bar.max;
                        let args = vec![title, number(bar.max)];
                        translate("commands.bossbar.get.max", args)
                    }
                    BarValue::Visible => {
                        got = i32::from(bar.visible);
                        let word = if bar.visible { "visible" } else { "hidden" };
                        let key = format!("commands.bossbar.get.visible.{word}");
                        translate(&key, vec![title])
                    }
                    BarValue::Players => {
                        let mut online = self.roster_found();
                        online.retain(|p| bar.players.contains(&p.uuid));
                        got = online.len() as i32;
                        if online.is_empty() {
                            translate("commands.bossbar.get.players.none", vec![title])
                        } else {
                            let members: Vec<Member> =
                                online.iter().map(|p| self.member_of(p)).collect();
                            let args = vec![title, number(members.len()), names(&members)];
                            translate("commands.bossbar.get.players.some", args)
                        }
                    }
                };
                self.report(source, text);
                result = got;
            }
        }
        Ok(result)
    }

    fn set_bar(&mut self, source: &Source, id: &str, change: BarChange) -> Outcome {
        self.bar_title(id)?;
        let bar = self.bars().get(id).cloned().expect("полоса только что была");
        let prefix = "commands.bossbar.set";
        let same = |word: &str| error(&format!("{prefix}.{word}.unchanged"));
        let mut result = 0;
        let (key, extra) = match change {
            BarChange::Name(name) => {
                let name = self.resolved(source, &name);
                if bar.name == name {
                    return Err(same("name"));
                }
                self.bars().change(id, |b| b.name = name);
                ("name.success".to_string(), Vec::new())
            }
            BarChange::Color(color) => {
                if bar.color == color {
                    return Err(same("color"));
                }
                self.bars().change(id, |b| b.color = color);
                ("color.success".to_string(), Vec::new())
            }
            BarChange::Style(overlay) => {
                if bar.overlay == overlay {
                    return Err(same("style"));
                }
                self.bars().change(id, |b| b.overlay = overlay);
                ("style.success".to_string(), Vec::new())
            }
            BarChange::Value(value) => {
                if bar.value == value {
                    return Err(same("value"));
                }
                self.bars().change(id, |b| b.value = value);
                result = value;
                ("value.success".to_string(), vec![number(value)])
            }
            BarChange::Max(max) => {
                if bar.max == max {
                    return Err(same("max"));
                }
                self.bars().change(id, |b| b.max = max);
                result = max;
                ("max.success".to_string(), vec![number(max)])
            }
            BarChange::Visible(visible) => {
                let word = if visible { "visible" } else { "hidden" };
                if bar.visible == visible {
                    let key = format!("{prefix}.visibility.unchanged.{word}");
                    return Err(error(&key));
                }
                self.bars().change(id, |b| b.visible = visible);
                (format!("visible.success.{word}"), Vec::new())
            }
            BarChange::Players(targets) => {
                let found = match targets {
                    Some(selector) => {
                        let mut found = self.select(source, &selector);
                        found.retain(|f| f.mob.is_none());
                        found
                    }
                    None => Vec::new(),
                };
                let players = found.iter().map(|p| p.uuid).collect();
                if bar.players == players {
                    return Err(same("players"));
                }
                self.bars().change(id, |b| b.players = players);
                result = found.len() as i32;
                if found.is_empty() {
                    ("players.success.none".to_string(), Vec::new())
                } else {
                    let members: Vec<Member> = found.iter().map(|p| self.member_of(p)).collect();
                    let extra = vec![number(members.len()), names(&members)];
                    ("players.success.some".to_string(), extra)
                }
            }
        };
        let mut args = vec![self.bar_title(id)?];
        args.extend(extra);
        self.report(source, translate(&format!("{prefix}.{key}"), args));
        Ok(result)
    }
}
