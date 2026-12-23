//! Таблички (`SignBlock`, `SignBlockEntity`): правка текста, краски, свечение и воск.

use super::Game;
use super::actions::{HOTBAR, OFFHAND, chunk_of_block, eye_position};
use super::survival::{ADVENTURE, SPECTATOR};
use crate::placement::{self, Pos};
use column_protocol::clientbound::play;
use column_protocol::serverbound::SignUpdate;
use column_worldgen::nbt::Tag;
use column_worldgen::service::ChunkService;
use std::sync::Arc;

/// Строк на стороне.
const LINES: usize = 4;
/// Воск лег на табличку (`levelEvent` 3003).
const WAXED: i32 = 3003;
/// Насколько дальше обычной досягаемости редактор еще считается занявшим табличку.
const EDITOR_SLACK: f64 = 4.0;
const COLORS: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];

/// Что наносит на табличку предмет в руке (`SignApplicator`).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Applicator {
    Color(&'static str),
    Glow(bool),
    Wax,
}

impl Applicator {
    fn of(item: &str) -> Option<Self> {
        let item = item.trim_start_matches("minecraft:");
        match item {
            "glow_ink_sac" => Some(Self::Glow(true)),
            "ink_sac" => Some(Self::Glow(false)),
            "honeycomb" => Some(Self::Wax),
            _ => {
                let color = item.strip_suffix("_dye")?;
                COLORS
                    .iter()
                    .find(|&&c| c == color)
                    .map(|&c| Self::Color(c))
            }
        }
    }

    fn sound(self) -> Option<&'static str> {
        match self {
            Self::Color(_) => Some("item.dye.use"),
            Self::Glow(true) => Some("item.glow_ink_sac.use"),
            Self::Glow(false) => Some("item.ink_sac.use"),
            Self::Wax => None,
        }
    }
}

/// Является ли блок такого вида табличкой.
pub(super) fn is_sign(kind: &str) -> bool {
    matches!(
        kind,
        "standing_sign" | "wall_sign" | "ceiling_hanging_sign" | "wall_hanging_sign"
    )
}

/// Данные таблички, которые видит клиент (`getUpdateTag`).
pub(crate) fn shown(nbt: Option<&Tag>) -> Tag {
    let fields = ["front_text", "back_text", "is_waxed"];
    let kept = fields.iter().filter_map(|&name| {
        let value = nbt.and_then(|n| n.get(name))?;
        Some((name.to_string(), value.clone()))
    });
    Tag::Compound(kept.collect())
}

fn side_name(front: bool) -> &'static str {
    if front { "front_text" } else { "back_text" }
}

/// Строка из списка: в разнородном списке NBT не составные значения завернуты в `{"": value}`.
fn unwrap(tag: &Tag) -> &Tag {
    match tag {
        Tag::Compound(fields) if fields.len() == 1 && fields[0].0.is_empty() => &fields[0].1,
        other => other,
    }
}

fn messages(nbt: Option<&Tag>, front: bool) -> [Tag; LINES] {
    let side = nbt.and_then(|n| n.get(side_name(front)));
    let list = match side.and_then(|s| s.get("messages")) {
        Some(Tag::List(list)) => list.as_slice(),
        _ => &[],
    };
    std::array::from_fn(|i| {
        list.get(i)
            .map_or_else(|| Tag::String(String::new()), |t| unwrap(t).clone())
    })
}

/// Список строк для NBT: элементы одного типа, поэтому среди составных строки заворачиваются.
fn message_list(messages: [Tag; LINES]) -> Tag {
    let mixed = messages.iter().any(|m| !matches!(m, Tag::String(_)));
    let list = messages.into_iter().map(|m| match m {
        Tag::Compound(fields) => Tag::Compound(fields),
        other if mixed => Tag::Compound(vec![(String::new(), other)]),
        other => other,
    });
    Tag::List(list.collect())
}

/// Простой ли это текст: только такие таблички открываются на правку (`hasEditableText`).
fn plain(message: &Tag) -> bool {
    match message {
        Tag::String(_) => true,
        Tag::Compound(_) => message.get("text").is_some(),
        _ => false,
    }
}

fn written(message: &Tag) -> bool {
    match message {
        Tag::String(text) => !text.is_empty(),
        Tag::Compound(_) => {
            let text = message.get("text").and_then(Tag::as_str);
            text.is_none_or(|t| !t.is_empty()) || message.get("extra").is_some()
        }
        _ => true,
    }
}

/// Новый текст строки с прежним оформлением (`Component.literal(line).setStyle(old)`).
fn restyled(old: &Tag, line: &str) -> Tag {
    const STYLE: [&str; 11] = [
        "color",
        "shadow_color",
        "bold",
        "italic",
        "underlined",
        "strikethrough",
        "obfuscated",
        "click_event",
        "hover_event",
        "insertion",
        "font",
    ];
    let style: Vec<_> = match old {
        Tag::Compound(fields) => fields
            .iter()
            .filter(|(name, _)| STYLE.contains(&name.as_str()))
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    if style.is_empty() {
        return Tag::String(line.to_string());
    }
    let mut fields = vec![("text".to_string(), Tag::String(line.to_string()))];
    fields.extend(style);
    Tag::Compound(fields)
}

/// `ChatFormatting.stripFormatting`: коды из знака параграфа и одного символа.
fn strip_formatting(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{a7}'
            && chars
                .peek()
                .is_some_and(|n| "0123456789abcdefklmnor".contains(n.to_ascii_lowercase()))
        {
            chars.next();
            continue;
        }
        out.push(c);
    }
    out
}

fn set_field(tag: &mut Tag, name: &str, value: Tag) {
    let Tag::Compound(fields) = tag else {
        return;
    };
    match fields.iter_mut().find(|(n, _)| n == name) {
        Some(field) => field.1 = value,
        None => fields.push((name.to_string(), value)),
    }
}

/// Сторона таблички как составной тег со всеми обязательными полями.
fn side(nbt: Option<&Tag>, front: bool) -> Tag {
    let mut side = match nbt.and_then(|n| n.get(side_name(front))) {
        Some(tag @ Tag::Compound(_)) => tag.clone(),
        _ => Tag::Compound(Vec::new()),
    };
    if side.get("messages").is_none() {
        set_field(&mut side, "messages", message_list(messages(None, front)));
    }
    if side.get("color").is_none() {
        set_field(&mut side, "color", Tag::String("black".into()));
    }
    if side.get("has_glowing_text").is_none() {
        set_field(&mut side, "has_glowing_text", Tag::Byte(0));
    }
    side
}

fn waxed(nbt: Option<&Tag>) -> bool {
    nbt.and_then(|n| n.get("is_waxed"))
        .and_then(Tag::as_long)
        .is_some_and(|v| v != 0)
}

/// Данные блока после действия предмета; `None`, если менять нечего.
fn applied(nbt: Option<&Tag>, front: bool, what: Applicator) -> Option<Tag> {
    let mut data = match nbt {
        Some(tag @ Tag::Compound(_)) => tag.clone(),
        _ => Tag::Compound(Vec::new()),
    };
    // воск кладется и на пустую, остальному нужен текст на этой стороне
    if what != Applicator::Wax && !messages(nbt, front).iter().any(written) {
        return None;
    }
    let mut text = side(nbt, front);
    match what {
        Applicator::Wax => {
            if waxed(nbt) {
                return None;
            }
            set_field(&mut data, "is_waxed", Tag::Byte(1));
            return Some(data);
        }
        Applicator::Color(color) => {
            if text.get("color").and_then(Tag::as_str) == Some(color) {
                return None;
            }
            set_field(&mut text, "color", Tag::String(color.into()));
        }
        Applicator::Glow(glow) => {
            let was = text.get("has_glowing_text").and_then(Tag::as_long);
            if was == Some(i64::from(glow)) {
                return None;
            }
            set_field(&mut text, "has_glowing_text", Tag::Byte(i8::from(glow)));
        }
    }
    set_field(&mut data, side_name(front), text);
    Some(data)
}

/// Данные блока после правки строк игроком (`updateSignText`).
fn retyped(nbt: Option<&Tag>, front: bool, lines: &[String; LINES]) -> Tag {
    let mut data = match nbt {
        Some(tag @ Tag::Compound(_)) => tag.clone(),
        _ => Tag::Compound(Vec::new()),
    };
    let old = messages(nbt, front);
    let new = std::array::from_fn(|i| restyled(&old[i], &strip_formatting(&lines[i])));
    let mut text = side(nbt, front);
    set_field(&mut text, "messages", message_list(new));
    if let Tag::Compound(fields) = &mut text {
        fields.retain(|(name, _)| name != "filtered_messages");
    }
    set_field(&mut data, side_name(front), text);
    for front in [true, false] {
        if data.get(side_name(front)).is_none() {
            let empty = side(None, front);
            set_field(&mut data, side_name(front), empty);
        }
    }
    if data.get("is_waxed").is_none() {
        set_field(&mut data, "is_waxed", Tag::Byte(0));
    }
    data
}

/// Куда смотрит лицо таблички и где ее середина по горизонтали (`isFacingFrontText`).
fn faces(kind: &str, rotation: Option<&str>, facing: Option<&str>) -> (f32, [f64; 2]) {
    if let Some(step) = rotation.and_then(|r| r.parse::<f32>().ok()) {
        return (step * 22.5, [0.5, 0.5]);
    }
    let (yaw, out) = match facing {
        Some("west") => (90.0, [-1.0, 0.0]),
        Some("north") => (180.0, [0.0, -1.0]),
        Some("east") => (270.0, [1.0, 0.0]),
        _ => (0.0, [0.0, 1.0]),
    };
    // настенная табличка прижата к стене за спиной, подвесная висит посередине
    let back = if kind == "wall_sign" { 0.4375 } else { 0.0 };
    (yaw, out.map(|v: f64| 0.5 - v * back))
}

/// Смотрит ли игрок на лицевую сторону.
fn front_for(player: [f64; 3], pos: Pos, yaw: f32, center: [f64; 2]) -> bool {
    let dx = player[0] - (f64::from(pos.0) + center[0]);
    let dz = player[2] - (f64::from(pos.2) + center[1]);
    let toward = (dz.atan2(dx).to_degrees() as f32) - 90.0;
    let gap = (yaw - toward).rem_euclid(360.0);
    gap.min(360.0 - gap) <= 90.0
}

impl Game<'_> {
    fn sign_side(&self, id: u64, pos: Pos) -> bool {
        let state = self.block(pos);
        let data = &self.shared.world.blocks;
        let (yaw, center) = faces(
            placement::kind(data, state),
            data.reg.property(state, "rotation"),
            data.reg.property(state, "facing"),
        );
        let position = self.players.get(&id).map(|p| p.position);
        position.is_none_or(|p| front_for(p, pos, yaw, center))
    }

    /// Занята ли табличка другим игроком, который все еще рядом с ней.
    fn sign_taken(&self, pos: Pos, by: u64) -> bool {
        let Some(&editor) = self.sign_editors.get(&pos) else {
            return false;
        };
        editor != by && self.near_sign(editor, pos)
    }

    fn near_sign(&self, id: u64, pos: Pos) -> bool {
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let eyes = eye_position(player);
        let gap = [(eyes[0], pos.0), (eyes[1], pos.1), (eyes[2], pos.2)].map(|(eye, block)| {
            let low = f64::from(block);
            (low - eye).max(eye - low - 1.0).max(0.0)
        });
        let reach = if player.creative() { 5.0 } else { 4.5 } + EDITOR_SLACK;
        gap.iter().map(|g| g * g).sum::<f64>() <= reach * reach
    }

    /// Открывает игроку окно текста этой стороны.
    pub(super) fn open_sign_editor(&mut self, id: u64, pos: Pos, front: bool) {
        self.sign_editors.insert(pos, id);
        let state = self.block(pos);
        if let Some(player) = self.players.get(&id) {
            player.out.packet(play::block_update(pos, u32::from(state)));
            player.out.packet(play::open_sign_editor(pos, front));
        }
    }

    /// Щелчок по табличке. `true`, если он на нее и потрачен.
    pub(super) fn use_sign(
        &mut self,
        id: u64,
        pos: Pos,
        face: i32,
        hand: i32,
        service: &ChunkService,
    ) -> bool {
        let state = self.block(pos);
        let data = &self.shared.world.blocks;
        let kind = placement::kind(data, state);
        if !is_sign(kind) {
            return false;
        }
        let Some(player) = self.players.get(&id) else {
            return false;
        };
        let holding =
            player.inventory[HOTBAR + player.held].is_some() || player.inventory[OFFHAND].is_some();
        if player.game_mode == SPECTATOR || (player.sneaking && holding) {
            return false;
        }
        let may_build = player.game_mode != ADVENTURE;
        let slot = match hand {
            0 => HOTBAR + player.held,
            _ => OFFHAND,
        };
        let item = player.inventory[slot].as_ref().map(|s| s.item);
        let name = item.map(|i| self.shared.item_table.name(i).to_string());
        // подвесной табличкой по низу или боку подвесной же вешают еще одну
        let chains = name
            .as_deref()
            .is_some_and(|n| n.ends_with("_hanging_sign"))
            && match kind {
                // 0: грань снизу; 2..5: север, юг, запад, восток
                "ceiling_hanging_sign" => face == 0,
                "wall_hanging_sign" => {
                    let along =
                        matches!(data.reg.property(state, "facing"), Some("north" | "south"));
                    face != if along { 2 } else { 4 } && face != if along { 3 } else { 5 }
                }
                _ => false,
            };
        if chains {
            return false;
        }
        let nbt = self.block_entity_at(pos).flatten();
        let front = self.sign_side(id, pos);
        let taken = self.sign_taken(pos, id);
        let applicator = name.as_deref().and_then(Applicator::of);
        if let Some(what) = applicator.filter(|_| may_build && !taken && !waxed(nbt.as_deref()))
            && let Some(next) = applied(nbt.as_deref(), front, what)
        {
            self.store_sign(pos, next, service);
            match what.sound() {
                Some(sound) => self.block_sound(pos, sound),
                None => {
                    let event = play::level_event(WAXED, pos, 0);
                    self.send_to_viewers(chunk_of_block(pos), &event, None);
                }
            }
            self.consume(id, slot);
            return true;
        }
        // дальше пустой рукой, это делает только основная
        if hand != 0 {
            return false;
        }
        if waxed(nbt.as_deref()) {
            self.block_sound(pos, "block.sign.waxed_interact_fail");
            return true;
        }
        if taken || !may_build || !messages(nbt.as_deref(), front).iter().all(plain) {
            return false;
        }
        self.open_sign_editor(id, pos, front);
        true
    }

    /// Строки из окна правки.
    pub(super) fn sign_update(&mut self, id: u64, update: &SignUpdate, service: &ChunkService) {
        let pos = update.position;
        if self.sign_editors.get(&pos) != Some(&id) || !self.near_sign(id, pos) {
            return;
        }
        let state = self.block(pos);
        if !is_sign(placement::kind(&self.shared.world.blocks, state)) {
            return;
        }
        let nbt = self.block_entity_at(pos).flatten();
        if waxed(nbt.as_deref()) {
            return;
        }
        self.sign_editors.remove(&pos);
        let next = retyped(nbt.as_deref(), update.front, &update.lines);
        self.store_sign(pos, next, service);
    }

    /// Записывает данные таблички и показывает их смотрящим.
    fn store_sign(&mut self, pos: Pos, nbt: Tag, service: &ChunkService) {
        let nbt = Arc::new(nbt);
        let stored = nbt.clone();
        let result = service.edit(chunk_of_block(pos), |view| {
            view.set_block_entity(pos, stored)
        });
        let Some(((), edited)) = result else {
            return;
        };
        self.publish(edited);
        let state = self.block(pos);
        let data = &self.shared.world.blocks;
        if let Some(kind) = self.shared.encoder.block_entity_kind(data, state) {
            let packet = play::block_entity_data(pos, kind, &shown(Some(&nbt)));
            self.send_to_viewers(chunk_of_block(pos), &packet, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: [&str; LINES]) -> [String; LINES] {
        text.map(str::to_string)
    }

    #[test]
    fn typed_text_keeps_style_and_loses_formatting_codes() {
        let typed = retyped(None, true, &lines(["one", "\u{a7}cred", "", ""]));
        let front = messages(Some(&typed), true);
        assert_eq!(front[0], Tag::String("one".into()));
        assert_eq!(front[1], Tag::String("red".into()));
        assert_eq!(typed.get("is_waxed"), Some(&Tag::Byte(0)));
        assert!(typed.get("back_text").is_some());

        let styled = Tag::Compound(vec![
            ("text".into(), Tag::String("old".into())),
            ("bold".into(), Tag::Byte(1)),
        ]);
        let next = restyled(&styled, "new");
        assert_eq!(next.get("text").and_then(Tag::as_str), Some("new"));
        assert_eq!(next.get("bold"), Some(&Tag::Byte(1)));
        // разнородный список: строки заворачиваются и разворачиваются обратно
        let list = message_list([
            next.clone(),
            Tag::String("a".into()),
            next,
            Tag::String(String::new()),
        ]);
        let Tag::List(items) = &list else {
            panic!("не список");
        };
        assert!(items.iter().all(|t| matches!(t, Tag::Compound(_))));
        assert_eq!(unwrap(&items[1]), &Tag::String("a".into()));
    }

    #[test]
    fn dyes_need_text_and_wax_does_not() {
        assert_eq!(applied(None, true, Applicator::Color("red")), None);
        assert!(applied(None, true, Applicator::Wax).is_some());
        let typed = retyped(None, true, &lines(["x", "", "", ""]));
        let red = applied(Some(&typed), true, Applicator::Color("red")).unwrap();
        assert_eq!(applied(Some(&red), true, Applicator::Color("red")), None);
        // на пустой обратной стороне красить нечего
        assert_eq!(applied(Some(&red), false, Applicator::Glow(true)), None);
        assert_eq!(applied(Some(&red), true, Applicator::Glow(false)), None);
        let glow = applied(Some(&red), true, Applicator::Glow(true)).unwrap();
        let side = glow.get("front_text").unwrap();
        assert_eq!(side.get("color").and_then(Tag::as_str), Some("red"));
        assert_eq!(side.get("has_glowing_text"), Some(&Tag::Byte(1)));
    }

    #[test]
    fn front_side_follows_rotation() {
        let (yaw, center) = faces("standing_sign", Some("0"), None);
        // лицом на юг: стоящий южнее видит лицо
        assert!(front_for([0.5, 64.0, 3.0], (0, 64, 0), yaw, center));
        assert!(!front_for([0.5, 64.0, -3.0], (0, 64, 0), yaw, center));
        let (yaw, center) = faces("wall_sign", None, Some("east"));
        assert!(front_for([3.0, 64.0, 0.5], (0, 64, 0), yaw, center));
        assert!(!front_for([-3.0, 64.0, 0.5], (0, 64, 0), yaw, center));
    }
}
