//! `/waypoint`: значки на полоске локатора.

use column_protocol::text::Text;
use column_worldgen::nbt::Tag;

use super::{Outcome, Source, list, translate};
use crate::command::{Selector, WaypointAction, WaypointColor};
use crate::game::dimensions::Dimensions;
use crate::game::waypoints::{Icon, TEAM_RGB};
use crate::scoreboard;

impl Dimensions<'_, '_> {
    /// `/waypoint`.
    pub(super) fn waypoint(&mut self, source: &Source, action: WaypointAction) -> Outcome {
        match action {
            WaypointAction::List => Ok(self.list_waypoints(source)),
            WaypointAction::Color(target, color) => {
                let shown = color.map(|color| match color {
                    WaypointColor::Team(named) => {
                        let name = scoreboard::COLORS[named];
                        (TEAM_RGB[named], Text::literal(name).colored(name))
                    }
                    WaypointColor::Hex(rgb) => {
                        let hex = format!("{rgb:06X}");
                        let styled = vec![
                            ("text".to_string(), Tag::String(hex.clone())),
                            ("color".to_string(), Tag::String(format!("#{hex}"))),
                        ];
                        (rgb, Text::raw(Tag::Compound(styled)))
                    }
                });
                let rgb = shown.as_ref().map(|s| s.0);
                self.edit_waypoint(source, &target, |icon| icon.color = rgb)?;
                let message = match shown {
                    Some((_, name)) => translate("commands.waypoint.modify.color", vec![name]),
                    None => translate("commands.waypoint.modify.color.reset", Vec::new()),
                };
                self.tell(source, message);
                Ok(0)
            }
            WaypointAction::Style(target, style) => {
                let style = style.filter(|s| s != "minecraft:default");
                self.edit_waypoint(source, &target, |icon| icon.style = style)?;
                self.tell(
                    source,
                    translate("commands.waypoint.modify.style", Vec::new()),
                );
                Ok(0)
            }
        }
    }

    /// Меняет значок: меткой может быть только живое существо.
    fn edit_waypoint(
        &mut self,
        source: &Source,
        target: &Selector,
        change: impl FnOnce(&mut Icon),
    ) -> Result<(), Text> {
        let found = self.entities(source, target)?.remove(0);
        // у мобов своей дальности нет, на полоске их значок не виден
        if found.mob.is_some() {
            return Ok(());
        }
        let Some(player) = self.games[found.game].players.get_mut(&found.id) else {
            return Err(translate("argument.waypoint.invalid", Vec::new()));
        };
        change(&mut player.icon);
        self.forget_waypoint(found.id);
        Ok(())
    }

    fn list_waypoints(&mut self, source: &Source) -> i32 {
        let dimension = self.games[source.game].dimension.id;
        let walkers = self.walkers();
        let listed = walkers
            .iter()
            .filter(|w| w.game == source.game && w.transmit > 0.0);
        let mut names = Vec::new();
        for walker in listed {
            let game = &self.games[walker.game];
            let Some(player) = game.players.get(&walker.id) else {
                continue;
            };
            let name = game.team_name(&player.name, Text::literal(player.name.clone()));
            // без своего цвета имя в списке белое, цвет команды здесь не в счет
            let color = format!("#{:06X}", player.icon.color.unwrap_or(-1) & 0x00FF_FFFF);
            let mut fields = match name.tag() {
                Tag::Compound(fields) => fields,
                plain => vec![("text".to_string(), plain)],
            };
            fields.retain(|(key, _)| key != "color");
            fields.push(("color".to_string(), Tag::String(color)));
            let [x, y, z] = walker.block;
            let command = format!("/execute in {dimension} run tp @s {x} {y} {z}");
            let hint = translate("chat.coordinates.tooltip", Vec::new());
            names.push(Text::raw(Tag::Compound(fields)).suggests(command, hint));
        }
        let count = names.len() as i32;
        let dimension = Text::literal(dimension);
        let message = if names.is_empty() {
            translate("commands.waypoint.list.empty", vec![dimension])
        } else {
            let shown = Text::literal(count.to_string());
            let args = vec![shown, dimension, list(names)];
            translate("commands.waypoint.list.success", args)
        };
        self.tell(source, message);
        count
    }
}
