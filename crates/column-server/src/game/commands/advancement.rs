//! Команды `advancement` и `recipe`.

use column_protocol::text::Text;
use column_worldgen::data::full_id;

use super::super::advancements::advancement_name;
use super::super::dimensions::Dimensions;
use super::{Outcome, Source, number, translate};
use crate::advancements::Advancements;
use crate::command::{AdvancementMode, Selector};

/// Достижения, которые затрагивает команда вокруг названного (`getAdvancements`).
fn around(all: &Advancements, target: usize, mode: AdvancementMode) -> Vec<usize> {
    let above = matches!(mode, AdvancementMode::Until | AdvancementMode::Through);
    let below = matches!(mode, AdvancementMode::From | AdvancementMode::Through);
    let mut found = Vec::new();
    if above {
        let mut at = target;
        while let Some(parent) = all.list[at].parent {
            found.push(parent);
            at = parent;
        }
    }
    found.push(target);
    if below {
        let mut queue = vec![target];
        while let Some(at) = queue.pop() {
            found.extend(&all.list[at].children);
            queue.extend(&all.list[at].children);
        }
    }
    found
}

impl Dimensions<'_, '_> {
    pub(super) fn advancement(
        &mut self,
        source: &Source,
        targets: &Selector,
        grant: bool,
        mode: AdvancementMode,
        (name, criterion): (Option<&str>, Option<&str>),
    ) -> Outcome {
        let targets = self.players(source, targets)?;
        let all = &self.shared.advancements;
        let named = match name {
            Some(name) => {
                let full = full_id(name);
                let found = all.by_name.get(&full).copied();
                Some(found.ok_or_else(|| {
                    translate("advancement.advancementNotFound", vec![full.into()])
                })?)
            }
            None => None,
        };
        let verb = if grant { "grant" } else { "revoke" };
        let one = match targets.as_slice() {
            [one] => Some(Text::from(one.name.clone())),
            _ => None,
        };
        if let (Some(at), Some(criterion)) = (named, criterion) {
            let advancement = &all.list[at];
            let title = advancement_name(advancement);
            let found = advancement
                .criteria
                .iter()
                .position(|c| c.name == criterion);
            let Some(found) = found else {
                let args = vec![title, criterion.into()];
                return Err(translate("commands.advancement.criterionNotFound", args));
            };
            let mut changed = 0;
            for target in &targets {
                let game = &mut self.games[target.game];
                let done = if grant {
                    game.award_criterion(target.id, (at, found))
                } else {
                    game.revoke_criterion(target.id, (at, found))
                };
                changed += i32::from(done);
            }
            let mut args = vec![criterion.into(), title];
            let many = if changed == 0 {
                number(targets.len())
            } else {
                number(changed)
            };
            let (who, count) = match one {
                Some(one) => (one, "one"),
                None => (many, "many"),
            };
            args.push(who);
            let result = if changed == 0 { "failure" } else { "success" };
            let key = format!("commands.advancement.{verb}.criterion.to.{count}.{result}");
            if changed == 0 {
                return Err(translate(&key, args));
            }
            self.report(source, translate(&key, args));
            return Ok(changed);
        }
        let chosen = match named {
            Some(at) => around(all, at, mode),
            None => (0..all.list.len()).collect(),
        };
        // при выдаче всего разом окошки о новых не всплывают
        let quiet = mode == AdvancementMode::Everything;
        let mut changed = 0;
        let mut players = 0;
        for target in &targets {
            let game = &mut self.games[target.game];
            if quiet {
                game.flush_advancements(target.id, true);
            }
            let mut own = 0;
            for &at in &chosen {
                own += i32::from(game.set_advancement(target.id, at, grant));
            }
            if quiet {
                game.flush_advancements(target.id, false);
            }
            players += i32::from(own > 0);
            changed += own;
        }
        let single = (chosen.len() == 1).then(|| advancement_name(&all.list[chosen[0]]));
        let what = match &single {
            Some(title) => title.clone(),
            None if changed == 0 => number(chosen.len()),
            None => number(changed),
        };
        let amount = if single.is_some() { "one" } else { "many" };
        let (who, count) = match one {
            Some(one) => (one, "one"),
            None if changed == 0 => (number(targets.len()), "many"),
            None => (number(players), "many"),
        };
        let result = if changed == 0 { "failure" } else { "success" };
        let key = format!("commands.advancement.{verb}.{amount}.to.{count}.{result}");
        let text = translate(&key, vec![what, who]);
        if changed == 0 {
            return Err(text);
        }
        self.report(source, text);
        Ok(changed)
    }

    pub(super) fn recipe(
        &mut self,
        source: &Source,
        targets: &Selector,
        give: bool,
        recipe: Option<&str>,
    ) -> Outcome {
        let targets = self.players(source, targets)?;
        let recipes = &self.shared.recipes;
        let names = match recipe {
            Some(name) => {
                let full = full_id(name);
                if !recipes.all.contains(&full) {
                    return Err(translate("recipe.notFound", vec![full.into()]));
                }
                vec![full]
            }
            None => recipes.all.clone(),
        };
        let mut changed = 0;
        for target in &targets {
            let game = &mut self.games[target.game];
            changed += if give {
                game.award_recipes(target.id, &names)
            } else {
                game.take_recipes(target.id, &names)
            };
        }
        let verb = if give { "give" } else { "take" };
        if changed == 0 {
            let key = format!("commands.recipe.{verb}.failed");
            return Err(translate(&key, Vec::new()));
        }
        let (who, count) = match targets.as_slice() {
            [one] => (Text::from(one.name.clone()), "single"),
            many => (number(many.len()), "multiple"),
        };
        let key = format!("commands.recipe.{verb}.success.{count}");
        self.report(source, translate(&key, vec![number(names.len()), who]));
        Ok(i32::try_from(changed).unwrap_or(i32::MAX))
    }
}
