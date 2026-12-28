//! Табло мира (`Scoreboard`): цели, счета и команды игроков. Изменения копятся пакетами,
//! их забирает и рассылает тик сервера.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use column_protocol::clientbound::play::{self, NumberFormat as Wire, TeamParameters};
use column_protocol::text::Text;
use column_worldgen::nbt::Tag;

/// Имена мест показа в порядке номеров (`DisplaySlot`).
pub const SLOTS: [&str; 19] = [
    "list",
    "sidebar",
    "below_name",
    "sidebar.team.black",
    "sidebar.team.dark_blue",
    "sidebar.team.dark_green",
    "sidebar.team.dark_aqua",
    "sidebar.team.dark_red",
    "sidebar.team.dark_purple",
    "sidebar.team.gold",
    "sidebar.team.gray",
    "sidebar.team.dark_gray",
    "sidebar.team.blue",
    "sidebar.team.green",
    "sidebar.team.aqua",
    "sidebar.team.red",
    "sidebar.team.light_purple",
    "sidebar.team.yellow",
    "sidebar.team.white",
];

/// Цвета команд в порядке номеров (`TeamColor`).
pub const COLORS: [&str; 16] = [
    "black",
    "dark_blue",
    "dark_green",
    "dark_aqua",
    "dark_red",
    "dark_purple",
    "gold",
    "gray",
    "dark_gray",
    "blue",
    "green",
    "aqua",
    "red",
    "light_purple",
    "yellow",
    "white",
];

/// `Team.Visibility` в порядке номеров.
pub const VISIBILITY: [&str; 4] = ["always", "never", "hideForOtherTeams", "hideForOwnTeam"];
/// `Team.CollisionRule` в порядке номеров.
pub const COLLISION: [&str; 4] = ["always", "never", "pushOtherTeams", "pushOwnTeam"];

/// Критерии сервера; кроме них бывают статистики `тип:предмет`.
pub const CRITERIA: [&str; 11] = [
    "dummy",
    "trigger",
    "deathCount",
    "playerKillCount",
    "totalKillCount",
    "health",
    "food",
    "air",
    "armor",
    "xp",
    "level",
];

/// Критерии, счет по которым пишет только сама игра.
pub fn read_only(criteria: &str) -> bool {
    matches!(criteria, "health" | "food" | "air" | "armor" | "xp" | "level")
}

/// Имя критерия в виде ванили или `None`, если такого нет. `known` отвечает, есть ли запись
/// в реестре.
pub fn criteria_name(input: &str, known: &dyn Fn(&str, &str) -> bool) -> Option<String> {
    if CRITERIA.contains(&input) {
        return Some(input.to_string());
    }
    for prefix in ["teamkill.", "killedByTeam."] {
        if let Some(color) = input.strip_prefix(prefix) {
            return COLORS.contains(&color).then(|| input.to_string());
        }
    }
    let (kind, key) = input.split_once(':')?;
    // `Identifier.bySeparator(.., '.')`
    let full = |part: &str| match part.split_once('.') {
        Some((space, path)) => format!("{space}:{path}"),
        None => format!("minecraft:{part}"),
    };
    let (kind, key) = (full(kind), full(key));
    let registry = match kind.as_str() {
        "minecraft:mined" => "minecraft:block",
        "minecraft:crafted" | "minecraft:used" | "minecraft:broken" | "minecraft:picked_up"
        | "minecraft:dropped" => "minecraft:item",
        "minecraft:killed" | "minecraft:killed_by" => "minecraft:entity_type",
        "minecraft:custom" => "minecraft:custom_stat",
        _ => return None,
    };
    known(registry, &key).then(|| format!("{}:{}", kind.replace(':', "."), key.replace(':', ".")))
}

/// Как клиент показывает число (`NumberFormat`).
#[derive(Debug, Clone, PartialEq)]
pub enum NumberFormat {
    Blank,
    /// Стиль компонента составным тегом.
    Styled(Tag),
    /// Компонент вместо числа.
    Fixed(Tag),
}

impl NumberFormat {
    fn wire(&self) -> Wire<'_> {
        match self {
            Self::Blank => Wire::Blank,
            Self::Styled(style) => Wire::Styled(style),
            Self::Fixed(text) => Wire::Fixed(text),
        }
    }

    fn save(&self) -> Tag {
        let kind = |name: &str| ("type".to_string(), Tag::String(format!("minecraft:{name}")));
        Tag::Compound(match self {
            Self::Blank => vec![kind("blank")],
            Self::Styled(Tag::Compound(style)) => {
                let mut fields = vec![kind("styled")];
                fields.extend(style.iter().cloned());
                fields
            }
            Self::Styled(_) => vec![kind("styled")],
            Self::Fixed(text) => vec![kind("fixed"), ("value".into(), text.clone())],
        })
    }

    fn load(tag: &Tag) -> Option<Self> {
        match tag.get("type")?.as_str()?.trim_start_matches("minecraft:") {
            "blank" => Some(Self::Blank),
            "styled" => {
                let Tag::Compound(fields) = tag else {
                    return None;
                };
                let style = fields.iter().filter(|(name, _)| name != "type");
                Some(Self::Styled(Tag::Compound(style.cloned().collect())))
            }
            "fixed" => Some(Self::Fixed(tag.get("value")?.clone())),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Objective {
    pub name: String,
    pub criteria: String,
    pub display: Tag,
    /// Сердцами вместо числа.
    pub hearts: bool,
    pub auto_update: bool,
    pub format: Option<NumberFormat>,
}

impl Objective {
    /// `getFormattedDisplayName`: название в квадратных скобках, в подсказке внутреннее имя.
    pub fn title(&self) -> Text {
        let hover = hover_text(&self.name);
        bracketed(styled(&self.display, [hover]))
    }
}

#[derive(Debug, Clone, Default)]
pub struct Score {
    pub value: i32,
    /// Для `trigger`: пока заперт, игроку его не изменить.
    pub locked: bool,
    pub display: Option<Tag>,
    pub format: Option<NumberFormat>,
}

#[derive(Debug, Clone)]
pub struct Team {
    pub name: String,
    pub display: Tag,
    pub color: Option<usize>,
    pub friendly_fire: bool,
    pub see_invisibles: bool,
    pub prefix: Tag,
    pub suffix: Tag,
    /// Номера в [`VISIBILITY`] и [`COLLISION`].
    pub name_tag: usize,
    pub death_message: usize,
    pub collision: usize,
    pub players: BTreeSet<String>,
}

fn empty() -> Tag {
    Tag::String(String::new())
}

fn is_empty(component: &Tag) -> bool {
    matches!(component, Tag::String(text) if text.is_empty())
}

impl Team {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            display: Tag::String(name.to_string()),
            color: None,
            friendly_fire: true,
            see_invisibles: true,
            prefix: empty(),
            suffix: empty(),
            name_tag: 0,
            death_message: 0,
            collision: 0,
            players: BTreeSet::new(),
        }
    }

    /// `getFormattedDisplayName`.
    pub fn title(&self) -> Text {
        let insertion = ("insertion".to_string(), Tag::String(self.name.clone()));
        let hover = hover_text(&self.name);
        let title = bracketed(styled(&self.display, [insertion, hover]));
        match self.color {
            Some(color) => title.colored(COLORS[color]),
            None => title,
        }
    }

    /// `getFormattedName`: имя участника с приставкой, окончанием и цветом команды.
    pub fn decorate(&self, name: Text) -> Text {
        let mut text = Text::literal("")
            .append(Text::raw(self.prefix.clone()))
            .append(name)
            .append(Text::raw(self.suffix.clone()));
        if let Some(color) = self.color {
            text = text.colored(COLORS[color]);
        }
        text
    }

    fn parameters(&self) -> TeamParameters<'_> {
        TeamParameters {
            display: &self.display,
            prefix: &self.prefix,
            suffix: &self.suffix,
            name_tag: self.name_tag as i32,
            collision: self.collision as i32,
            color: self.color.map(|c| c as i32),
            options: u8::from(self.friendly_fire) | u8::from(self.see_invisibles) << 1,
        }
    }
}

fn hover_text(value: &str) -> (String, Tag) {
    let fields = vec![
        ("action".to_string(), Tag::String("show_text".into())),
        ("value".to_string(), Tag::String(value.to_string())),
    ];
    ("hover_event".to_string(), Tag::Compound(fields))
}

/// Имя с подсказкой при наведении (`getFeedbackDisplayName`).
pub fn hovered(name: &Text, hint: &str) -> Text {
    Text::raw(styled(&name.tag(), [hover_text(hint)]))
}

/// Компонент с добавленным оформлением.
fn styled(component: &Tag, style: impl IntoIterator<Item = (String, Tag)>) -> Tag {
    let mut fields = match component {
        Tag::Compound(fields) => fields.clone(),
        Tag::List(parts) => vec![
            ("text".to_string(), empty()),
            ("extra".to_string(), Tag::List(parts.clone())),
        ],
        other => vec![("text".to_string(), other.clone())],
    };
    for (name, value) in style {
        fields.retain(|(n, _)| *n != name);
        fields.push((name, value));
    }
    Tag::Compound(fields)
}

fn bracketed(inner: Tag) -> Text {
    Text::translate("chat.square_brackets", vec![Text::raw(inner)])
}

#[derive(Default)]
pub struct Scoreboard {
    /// В порядке заведения.
    objectives: Vec<Objective>,
    /// Счета по владельцу, затем по имени цели.
    scores: BTreeMap<String, BTreeMap<String, Score>>,
    display: [Option<String>; 19],
    teams: BTreeMap<String, Team>,
    team_of: HashMap<String, String>,
    /// Пакеты, еще не разосланные игрокам.
    outbox: Vec<Vec<u8>>,
    /// Менялось после последней записи на диск.
    dirty: bool,
}

impl Scoreboard {
    pub fn objective(&self, name: &str) -> Option<&Objective> {
        self.objectives.iter().find(|o| o.name == name)
    }

    pub fn objectives(&self) -> &[Objective] {
        &self.objectives
    }

    pub fn team(&self, name: &str) -> Option<&Team> {
        self.teams.get(name)
    }

    pub fn teams(&self) -> impl ExactSizeIterator<Item = &Team> {
        self.teams.values()
    }

    /// Команда, в которой состоит участник.
    pub fn team_of(&self, member: &str) -> Option<&Team> {
        self.team_of.get(member).and_then(|name| self.teams.get(name))
    }

    pub fn score(&self, owner: &str, objective: &str) -> Option<&Score> {
        self.scores.get(owner)?.get(objective)
    }

    /// Все, у кого есть хоть один счет.
    pub fn owners(&self) -> impl ExactSizeIterator<Item = &String> {
        self.scores.keys()
    }

    /// Счета владельца: имя цели и значение.
    pub fn scores_of(&self, owner: &str) -> Vec<(&str, i32)> {
        let found = self.scores.get(owner).into_iter().flatten();
        found.map(|(name, s)| (name.as_str(), s.value)).collect()
    }

    pub fn displayed(&self, slot: usize) -> Option<&str> {
        self.display[slot].as_deref()
    }

    /// Показывается ли цель где-нибудь: только такие клиент и знает.
    fn tracked(&self, objective: &str) -> bool {
        self.display.iter().any(|d| d.as_deref() == Some(objective))
    }

    pub fn take_packets(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.outbox)
    }

    fn objective_packet(o: &Objective, method: u8) -> Vec<u8> {
        let format = o.format.as_ref().map(NumberFormat::wire);
        play::set_objective(&o.name, method, &o.display, o.hearts, format)
    }

    fn score_packet(owner: &str, objective: &str, score: &Score) -> Vec<u8> {
        let format = score.format.as_ref().map(NumberFormat::wire);
        let display = score.display.as_ref();
        play::set_score(owner, objective, score.value, display, format)
    }

    /// Пакеты, заводящие цель у клиента: она сама, места показа и счета.
    fn tracking_packets(&self, name: &str) -> Vec<Vec<u8>> {
        let Some(objective) = self.objective(name) else {
            return Vec::new();
        };
        let mut packets = vec![Self::objective_packet(objective, 0)];
        for (slot, shown) in self.display.iter().enumerate() {
            if shown.as_deref() == Some(name) {
                packets.push(play::set_display_objective(slot as i32, name));
            }
        }
        for (owner, scores) in &self.scores {
            if let Some(score) = scores.get(name) {
                packets.push(Self::score_packet(owner, name, score));
            }
        }
        packets
    }

    /// Все, что получает вошедший игрок (`PlayerList.updateEntireScoreboard`).
    pub fn full(&self) -> Vec<Vec<u8>> {
        let mut packets: Vec<Vec<u8>> = self
            .teams
            .values()
            .map(|t| {
                let players: Vec<&str> = t.players.iter().map(String::as_str).collect();
                play::set_player_team(&t.name, 0, Some(t.parameters()), &players)
            })
            .collect();
        let mut sent = BTreeSet::new();
        for name in self.display.iter().flatten() {
            if sent.insert(name.as_str()) {
                packets.extend(self.tracking_packets(name));
            }
        }
        packets
    }

    pub fn add_objective(&mut self, objective: Objective) {
        self.objectives.push(objective);
        self.dirty = true;
    }

    /// Меняет свойства цели и сообщает о них.
    pub fn change_objective(&mut self, name: &str, change: impl FnOnce(&mut Objective)) {
        let shown = self.tracked(name);
        let Some(objective) = self.objectives.iter_mut().find(|o| o.name == name) else {
            return;
        };
        change(objective);
        if shown {
            self.outbox.push(Self::objective_packet(objective, 2));
        }
        self.dirty = true;
    }

    pub fn remove_objective(&mut self, name: &str) {
        for slot in 0..SLOTS.len() {
            if self.display[slot].as_deref() == Some(name) {
                self.set_display(slot, None);
            }
        }
        self.objectives.retain(|o| o.name != name);
        for scores in self.scores.values_mut() {
            scores.remove(name);
        }
        self.dirty = true;
    }

    /// `ServerScoreboard.setDisplayObjective`: клиент узнает о цели, когда ее начинают
    /// показывать, и забывает, когда перестают.
    pub fn set_display(&mut self, slot: usize, objective: Option<&str>) {
        let old = std::mem::replace(&mut self.display[slot], objective.map(str::to_string));
        if let Some(old) = old.as_deref()
            && objective != Some(old)
        {
            if self.tracked(old) {
                let name = objective.unwrap_or("");
                self.outbox
                    .push(play::set_display_objective(slot as i32, name));
            } else {
                if let Some(found) = self.objective(old) {
                    let packet = Self::objective_packet(found, 1);
                    self.outbox.push(packet);
                }
            }
        }
        if let Some(name) = objective {
            let elsewhere = (0..SLOTS.len())
                .any(|i| i != slot && self.display[i].as_deref() == Some(name));
            let known = elsewhere || old.as_deref() == Some(name);
            if known {
                self.outbox
                    .push(play::set_display_objective(slot as i32, name));
            } else {
                let packets = self.tracking_packets(name);
                self.outbox.extend(packets);
            }
        }
        self.dirty = true;
    }

    /// Меняет счет, заводя его при первом обращении; клиентам уходит новое значение, если что-то
    /// изменилось. `name` имя владельца для показа, его берут цели с `display_auto_update`.
    pub fn edit_score(
        &mut self,
        owner: &str,
        objective: &str,
        name: Option<&Tag>,
        change: impl FnOnce(&mut Score),
    ) -> i32 {
        let Some(found) = self.objective(objective) else {
            return 0;
        };
        let auto = found.auto_update;
        let shown = self.tracked(objective);
        let scores = self.scores.entry(owner.to_string()).or_default();
        let fresh = !scores.contains_key(objective);
        // новый счет заперт: игроку его открывает `players enable`
        let score = scores.entry(objective.to_string()).or_insert_with(|| Score {
            locked: true,
            ..Score::default()
        });
        let before = (score.value, score.display.clone(), score.format.clone());
        change(score);
        if auto && let Some(name) = name {
            score.display = Some(name.clone());
        }
        let changed = before != (score.value, score.display.clone(), score.format.clone());
        if shown && (fresh || changed) {
            self.outbox
                .push(Self::score_packet(owner, objective, score));
        }
        self.dirty = true;
        score.value
    }

    /// Есть ли цели, за счетом которых надо следить каждый тик (здоровье, опыт и прочее).
    pub fn watches_vitals(&self) -> bool {
        self.objectives.iter().any(|o| read_only(&o.criteria))
    }

    /// Есть ли цели по статистике: имя их критерия это `вид:запись`.
    pub fn watches_stats(&self) -> bool {
        self.objectives.iter().any(|o| o.criteria.contains(':'))
    }

    /// Меняет счет по всем целям с этим критерием (`forAllObjectives`).
    pub fn for_criteria(
        &mut self,
        criteria: &str,
        owner: &str,
        name: Option<&Tag>,
        change: impl Fn(&mut Score),
    ) {
        let wanted: Vec<String> = self
            .objectives
            .iter()
            .filter(|o| o.criteria == criteria)
            .map(|o| o.name.clone())
            .collect();
        for objective in wanted {
            self.edit_score(owner, &objective, name, &change);
        }
    }

    /// Заводит счет, не сообщая о нем: его еще не меняли (`getOrCreatePlayerScore`).
    pub fn ensure_score(&mut self, owner: &str, objective: &str) {
        let scores = self.scores.entry(owner.to_string()).or_default();
        if !scores.contains_key(objective) {
            let score = Score {
                locked: true,
                ..Score::default()
            };
            scores.insert(objective.to_string(), score);
            self.dirty = true;
        }
    }

    /// Имя участника с приставкой, цветом и припиской его команды.
    pub fn shown_name(&self, member: &str, name: Text) -> Text {
        match self.team_of(member) {
            Some(team) => team.decorate(name),
            None => name,
        }
    }

    /// В одной команде (`isAlliedTo`).
    pub fn allied(&self, one: &str, other: &str) -> bool {
        let team = self.team_of(one).map(|t| &t.name);
        team.is_some() && team == self.team_of(other).map(|t| &t.name)
    }

    /// `canHarmPlayer`: товарища по команде ранят, только если она это разрешает.
    pub fn may_harm(&self, attacker: &str, victim: &str) -> bool {
        !self.allied(attacker, victim)
            || self.team_of(attacker).is_none_or(|t| t.friendly_fire)
    }

    /// Состоит ли хоть кто-нибудь в какой-нибудь команде.
    pub fn has_members(&self) -> bool {
        self.teams.values().any(|t| !t.players.is_empty())
    }

    /// Толкают ли друг друга двое (`EntitySelector.pushableBy`).
    pub fn pushes(&self, one: &str, other: &str) -> bool {
        let (own, theirs) = (self.team_of(one), self.team_of(other));
        let rule = |team: Option<&Team>| team.map_or(0, |t| t.collision);
        let (a, b) = (rule(own), rule(theirs));
        // `never`
        if a == 1 || b == 1 {
            return false;
        }
        let same = own.is_some_and(|o| theirs.is_some_and(|t| t.name == o.name));
        // `pushOwnTeam` у своих не толкает, `pushOtherTeams` толкает только своих
        if (a == 3 || b == 3) && same {
            return false;
        }
        a != 2 && b != 2 || same
    }

    /// Стирает все счета владельца.
    pub fn reset_all(&mut self, owner: &str) {
        if self.scores.remove(owner).is_some() {
            self.outbox.push(play::reset_score(owner, None));
            self.dirty = true;
        }
    }

    pub fn reset_one(&mut self, owner: &str, objective: &str) {
        let Some(scores) = self.scores.get_mut(owner) else {
            return;
        };
        let removed = scores.remove(objective).is_some();
        if scores.is_empty() {
            self.scores.remove(owner);
            self.outbox.push(play::reset_score(owner, None));
            self.dirty = true;
        } else if removed {
            if self.tracked(objective) {
                self.outbox.push(play::reset_score(owner, Some(objective)));
            }
            self.dirty = true;
        }
    }

    pub fn add_team(&mut self, name: &str, display: Tag) {
        let mut team = Team::new(name);
        self.outbox.push(play::set_player_team(
            name,
            0,
            Some(team.parameters()),
            &[],
        ));
        team.display = display;
        self.teams.insert(name.to_string(), team);
        self.change_team(name, |_| {});
    }

    /// Меняет свойства команды и сообщает о них.
    pub fn change_team(&mut self, name: &str, change: impl FnOnce(&mut Team)) {
        let Some(team) = self.teams.get_mut(name) else {
            return;
        };
        change(team);
        self.outbox.push(play::set_player_team(
            name,
            2,
            Some(team.parameters()),
            &[],
        ));
        self.dirty = true;
    }

    pub fn remove_team(&mut self, name: &str) {
        if let Some(team) = self.teams.remove(name) {
            for player in &team.players {
                self.team_of.remove(player);
            }
            self.outbox.push(play::set_player_team(name, 1, None, &[]));
            self.dirty = true;
        }
    }

    pub fn join_team(&mut self, member: &str, team: &str) {
        if !self.teams.contains_key(team) {
            return;
        }
        if self.team_of.get(member).is_some_and(|t| t == team) {
            // ваниль сначала убирает из команды и добавляет заново
            self.leave_team(member);
        }
        self.leave_team(member);
        self.team_of.insert(member.to_string(), team.to_string());
        if let Some(found) = self.teams.get_mut(team) {
            found.players.insert(member.to_string());
        }
        self.outbox
            .push(play::set_player_team(team, 3, None, &[member]));
        self.dirty = true;
    }

    /// `false`, если участник ни в какой команде.
    pub fn leave_team(&mut self, member: &str) -> bool {
        let Some(name) = self.team_of.remove(member) else {
            return false;
        };
        if let Some(team) = self.teams.get_mut(&name) {
            team.players.remove(member);
        }
        self.outbox
            .push(play::set_player_team(&name, 4, None, &[member]));
        self.dirty = true;
        true
    }

    /// Данные для `scoreboard.dat`, если с прошлого раза что-то менялось.
    pub fn save_if_changed(&mut self) -> Option<Tag> {
        std::mem::take(&mut self.dirty).then(|| self.save())
    }

    fn save(&self) -> Tag {
        let text = |v: &str| Tag::String(v.to_string());
        let flag = |v: bool| Tag::Byte(i8::from(v));
        let compound = |fields: Vec<(&str, Tag)>| {
            Tag::Compound(fields.into_iter().map(|(n, v)| (n.to_string(), v)).collect())
        };
        let objectives = self.objectives.iter().map(|o| {
            let mut fields = vec![
                ("Name", text(&o.name)),
                ("CriteriaName", text(&o.criteria)),
                ("DisplayName", o.display.clone()),
            ];
            if o.hearts {
                fields.push(("RenderType", text("hearts")));
            }
            if o.auto_update {
                fields.push(("display_auto_update", flag(true)));
            }
            if let Some(format) = &o.format {
                fields.push(("format", format.save()));
            }
            compound(fields)
        });
        let scores = self.scores.iter().flat_map(|(owner, scores)| {
            scores.iter().map(move |(objective, score)| {
                let mut fields = vec![("Name", text(owner)), ("Objective", text(objective))];
                fields.push(("Score", Tag::Int(score.value)));
                if score.locked {
                    fields.push(("Locked", flag(true)));
                }
                if let Some(display) = &score.display {
                    fields.push(("display", display.clone()));
                }
                if let Some(format) = &score.format {
                    fields.push(("format", format.save()));
                }
                compound(fields)
            })
        });
        let slots = SLOTS.iter().zip(&self.display);
        let slots = slots
            .filter_map(|(slot, shown)| Some((slot.to_string(), text(shown.as_deref()?))))
            .collect();
        let teams = self.teams.values().map(|t| {
            let mut fields = vec![("Name", text(&t.name)), ("DisplayName", t.display.clone())];
            if let Some(color) = t.color {
                fields.push(("TeamColor", text(COLORS[color])));
            }
            if !t.friendly_fire {
                fields.push(("AllowFriendlyFire", flag(false)));
            }
            if !t.see_invisibles {
                fields.push(("SeeFriendlyInvisibles", flag(false)));
            }
            if !is_empty(&t.prefix) {
                fields.push(("MemberNamePrefix", t.prefix.clone()));
            }
            if !is_empty(&t.suffix) {
                fields.push(("MemberNameSuffix", t.suffix.clone()));
            }
            if t.name_tag != 0 {
                fields.push(("NameTagVisibility", text(VISIBILITY[t.name_tag])));
            }
            if t.death_message != 0 {
                fields.push(("DeathMessageVisibility", text(VISIBILITY[t.death_message])));
            }
            if t.collision != 0 {
                fields.push(("CollisionRule", text(COLLISION[t.collision])));
            }
            if !t.players.is_empty() {
                let players = t.players.iter().map(|p| text(p)).collect();
                fields.push(("Players", Tag::List(players)));
            }
            compound(fields)
        });
        compound(vec![
            ("Objectives", Tag::List(objectives.collect())),
            ("PlayerScores", Tag::List(scores.collect())),
            ("DisplaySlots", Tag::Compound(slots)),
            ("Teams", Tag::List(teams.collect())),
        ])
    }

    pub fn load(data: &Tag) -> Self {
        let mut board = Self::default();
        let list = |name: &str| data.get(name).and_then(Tag::as_list).unwrap_or(&[]);
        let text = |tag: &Tag, name: &str| tag.get(name).and_then(Tag::as_str).map(str::to_string);
        let flag = |tag: &Tag, name: &str, default: bool| match tag.get(name) {
            Some(&Tag::Byte(v)) => v != 0,
            _ => default,
        };
        let index = |tag: &Tag, name: &str, names: &[&str]| {
            let found = text(tag, name);
            found.and_then(|v| names.iter().position(|&n| n == v))
        };
        for tag in list("Objectives") {
            let (Some(name), Some(display)) = (text(tag, "Name"), tag.get("DisplayName")) else {
                continue;
            };
            board.objectives.push(Objective {
                name,
                criteria: text(tag, "CriteriaName").unwrap_or_else(|| "dummy".into()),
                display: display.clone(),
                hearts: text(tag, "RenderType").as_deref() == Some("hearts"),
                auto_update: flag(tag, "display_auto_update", false),
                format: tag.get("format").and_then(NumberFormat::load),
            });
        }
        for tag in list("PlayerScores") {
            let (Some(owner), Some(objective)) = (text(tag, "Name"), text(tag, "Objective"))
            else {
                continue;
            };
            if board.objective(&objective).is_none() {
                continue;
            }
            let score = Score {
                value: match tag.get("Score") {
                    Some(&Tag::Int(v)) => v,
                    _ => 0,
                },
                locked: flag(tag, "Locked", false),
                display: tag.get("display").cloned(),
                format: tag.get("format").and_then(NumberFormat::load),
            };
            let scores = board.scores.entry(owner).or_default();
            scores.insert(objective, score);
        }
        if let Some(Tag::Compound(slots)) = data.get("DisplaySlots") {
            for (slot, name) in slots {
                let at = SLOTS.iter().position(|s| s == slot);
                let name = name.as_str().filter(|n| board.objective(n).is_some());
                if let Some(at) = at {
                    board.display[at] = name.map(str::to_string);
                }
            }
        }
        for tag in list("Teams") {
            let Some(name) = text(tag, "Name") else {
                continue;
            };
            let mut team = Team::new(&name);
            if let Some(display) = tag.get("DisplayName") {
                team.display = display.clone();
            }
            team.color = index(tag, "TeamColor", &COLORS);
            team.friendly_fire = flag(tag, "AllowFriendlyFire", true);
            team.see_invisibles = flag(tag, "SeeFriendlyInvisibles", true);
            team.prefix = tag.get("MemberNamePrefix").cloned().unwrap_or_else(empty);
            team.suffix = tag.get("MemberNameSuffix").cloned().unwrap_or_else(empty);
            team.name_tag = index(tag, "NameTagVisibility", &VISIBILITY).unwrap_or(0);
            team.death_message = index(tag, "DeathMessageVisibility", &VISIBILITY).unwrap_or(0);
            team.collision = index(tag, "CollisionRule", &COLLISION).unwrap_or(0);
            let players = tag.get("Players").and_then(Tag::as_list).unwrap_or(&[]);
            for player in players.iter().filter_map(Tag::as_str) {
                team.players.insert(player.to_string());
                board.team_of.insert(player.to_string(), name.clone());
            }
            board.teams.insert(name, team);
        }
        board
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn objective(name: &str) -> Objective {
        Objective {
            name: name.to_string(),
            criteria: "dummy".into(),
            display: Tag::String(name.to_string()),
            hearts: false,
            auto_update: false,
            format: None,
        }
    }

    #[test]
    fn clients_learn_only_about_shown_objectives() {
        let mut board = Scoreboard::default();
        board.add_objective(objective("a"));
        board.edit_score("Steve", "a", None, |s| s.value = 3);
        assert!(board.take_packets().is_empty());
        board.set_display(1, Some("a"));
        // цель, место показа и счет
        assert_eq!(board.take_packets().len(), 3);
        board.set_display(0, Some("a"));
        assert_eq!(board.take_packets().len(), 1);
        board.set_display(1, None);
        assert_eq!(board.take_packets().len(), 1);
        board.set_display(0, None);
        assert_eq!(board.take_packets().len(), 1);
    }

    #[test]
    fn survives_saving() {
        let mut board = Scoreboard::default();
        board.add_objective(Objective {
            hearts: true,
            format: Some(NumberFormat::Blank),
            ..objective("a")
        });
        board.set_display(2, Some("a"));
        board.edit_score("Steve", "a", None, |s| s.value = -7);
        board.add_team("red", Tag::String("Reds".into()));
        board.change_team("red", |t| {
            t.color = Some(12);
            t.collision = 3;
        });
        board.join_team("Steve", "red");
        let saved = board.save_if_changed().expect("менялось");
        assert!(board.save_if_changed().is_none());
        let loaded = Scoreboard::load(&saved);
        assert_eq!(loaded.save(), saved);
        assert_eq!(loaded.team_of("Steve").map(|t| t.color), Some(Some(12)));
        assert_eq!(loaded.score("Steve", "a").map(|s| s.value), Some(-7));
        assert_eq!(loaded.displayed(2), Some("a"));
    }

    #[test]
    fn names_statistics_like_vanilla() {
        let known = |registry: &str, name: &str| {
            registry == "minecraft:item" && name == "minecraft:stone"
        };
        let name = |input| criteria_name(input, &known);
        let stat = Some("minecraft.used:minecraft.stone".to_string());
        assert_eq!(name("used:stone"), stat);
        assert_eq!(name("minecraft.used:minecraft.stone"), stat);
        assert_eq!(name("used:dirt"), None);
        assert_eq!(name("teamkill.red"), Some("teamkill.red".into()));
        assert_eq!(name("teamkill.pink"), None);
        assert_eq!(name("health"), Some("health".into()));
        assert_eq!(name(""), None);
    }
}
