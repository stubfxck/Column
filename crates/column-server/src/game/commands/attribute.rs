//! `/attribute` (`AttributeCommand`). Атрибуты ведутся у игроков; у существ их пока нет.

use column_protocol::text::Text;

use super::{Dimensions, Outcome, Source, translate};
use crate::command::pretty::java_double;
use crate::command::{AttributeAction, Selector};
use crate::effects::{self, Modifier, Operation};

impl Dimensions<'_, '_> {
    pub(super) fn attribute(
        &mut self,
        source: &Source,
        target: &Selector,
        attribute: &str,
        action: AttributeAction,
    ) -> Outcome {
        let found = self.entities(source, target)?.remove(0);
        let name = Text::literal(found.name.clone());
        if found.mob.is_some() {
            return Err(translate("commands.attribute.failed.entity", vec![name]));
        }
        let short = attribute.strip_prefix("minecraft:").unwrap_or(attribute);
        let described = Text::translate(format!("attribute.name.{short}"), Vec::new());
        let missing = || {
            let args = vec![name.clone(), described.clone()];
            translate("commands.attribute.failed.no_attribute", args)
        };
        let table = &self.shared.effects;
        let kind = table.attribute_id(attribute).ok_or_else(missing)?;
        let (_, mut usual) = table.attribute(kind).ok_or_else(missing)?;
        let game = &mut self.games[found.game];
        let player = game.players.get(&found.id).ok_or_else(missing)?;
        let base = game.attribute_base(player, kind);
        let own = game.attribute_modifiers(player, kind);
        let present = |id: &str| own.iter().any(|m| m.key == id);
        let value = |value: f64| Text::literal(java_double(value));
        let scaled = |value: f64, scale: f64| (value * scale) as i32;

        let (text, result) = match action {
            AttributeAction::Get { scale } => {
                usual.base = base;
                let amounts: Vec<_> = own.iter().map(|m| (m.operation, m.amount)).collect();
                let total = effects::value(&usual, &amounts);
                let args = vec![described, name, value(total)];
                let text = translate("commands.attribute.value.get.success", args);
                (text, scaled(total, scale))
            }
            AttributeAction::BaseGet { scale } => {
                let args = vec![described, name, value(base)];
                let text = translate("commands.attribute.base_value.get.success", args);
                (text, scaled(base, scale))
            }
            AttributeAction::BaseSet(new) => {
                if let Some(player) = game.players.get_mut(&found.id) {
                    player.attributes.bases.insert(kind, new);
                }
                let args = vec![described, name, value(new)];
                (translate("commands.attribute.base_value.set.success", args), 1)
            }
            AttributeAction::BaseReset => {
                if let Some(player) = game.players.get_mut(&found.id) {
                    player.attributes.bases.remove(&kind);
                }
                let args = vec![described, name, value(usual.base)];
                (translate("commands.attribute.base_value.reset.success", args), 1)
            }
            AttributeAction::Add {
                id,
                amount,
                operation,
            } => {
                if present(&id) {
                    let args = vec![Text::literal(id), described, name];
                    let key = "commands.attribute.failed.modifier_already_present";
                    return Err(translate(key, args));
                }
                let operation = match operation {
                    0 => Operation::Add,
                    1 => Operation::MultipliedBase,
                    _ => Operation::MultipliedTotal,
                };
                if let Some(player) = game.players.get_mut(&found.id) {
                    player.attributes.modifiers.push(Modifier {
                        key: id.clone(),
                        attribute: kind,
                        amount,
                        operation,
                    });
                }
                let args = vec![Text::literal(id), described, name];
                (translate("commands.attribute.modifier.add.success", args), 1)
            }
            AttributeAction::Remove(id) => {
                let mut removed = false;
                if let Some(player) = game.players.get_mut(&found.id) {
                    let all = &mut player.attributes.modifiers;
                    let before = all.len();
                    all.retain(|m| m.attribute != kind || m.key != id);
                    removed = all.len() != before;
                }
                if !removed {
                    let args = vec![described, name, Text::literal(id)];
                    return Err(translate("commands.attribute.failed.no_modifier", args));
                }
                let args = vec![Text::literal(id), described, name];
                (translate("commands.attribute.modifier.remove.success", args), 1)
            }
            AttributeAction::ModifierGet { id, scale } => {
                let Some(found) = own.iter().find(|m| m.key == id) else {
                    let args = vec![described, name, Text::literal(id)];
                    return Err(translate("commands.attribute.failed.no_modifier", args));
                };
                let amount = found.amount;
                let args = vec![Text::literal(id), described, name, value(amount)];
                let text = translate("commands.attribute.modifier.value.get.success", args);
                (text, scaled(amount, scale))
            }
        };
        game.refit(found.id);
        self.tell(source, text);
        Ok(result)
    }
}
