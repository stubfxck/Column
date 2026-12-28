//! Сделки жителей (`trade_set` и `villager_trade`): предметы и числа из файлов, функции те же,
//! что у таблиц добычи, и последовательность случайных чисел набора.

use std::path::Path;

use column_worldgen::data::full_id;
use column_worldgen::fxhash::FxHashMap;
use column_worldgen::random::Random;
use serde_json::Value;

use super::{Change, Context, Draft, Function, Loot, Number, Parser, Result, names, read_json};
use crate::items::Stack;
use crate::maps::Explore;

/// Что житель просит за товар: предмет и число.
#[derive(Debug, Clone, PartialEq)]
pub struct Price {
    pub item: i32,
    pub count: i32,
    /// Зелье, без которого предмет не годится в оплату.
    pub potion: Option<String>,
}

/// Сделка, какой она легла в список жителя.
#[derive(Clone)]
pub struct Deal {
    pub buy: Price,
    pub buy_b: Option<Price>,
    pub sell: Stack,
    pub max_uses: i32,
    pub xp: i32,
    /// Насколько цена отзывается на спрос и доброе имя.
    pub multiplier: f32,
}

pub(super) struct TradeSet {
    amount: Number,
    duplicates: bool,
    sequence: String,
    trades: Vec<Trade>,
}

struct Cost {
    item: i32,
    count: Number,
    potion: Option<String>,
}

struct Trade {
    wants: Cost,
    extra: Option<Cost>,
    gives: (i32, i32),
    functions: Vec<Function>,
    /// Жители каких краев так торгуют; пусто значит любые.
    villagers: Vec<String>,
    max_uses: Number,
    discount: Number,
    xp: Number,
    /// За эти чары цена двойная.
    doubled: Vec<usize>,
}

impl Parser<'_> {
    fn cost(&self, value: &Value) -> Result<Cost> {
        let name = full_id(value["id"].as_str().unwrap_or(""));
        let item = self.items.id(&name);
        let potion = &value["components"]["minecraft:potion_contents"]["potion"];
        Ok(Cost {
            item: item.ok_or_else(|| format!("нет предмета {name}"))?,
            count: match &value["count"] {
                Value::Null => Number::Constant(1.0),
                count => self.number(count)?,
            },
            potion: potion.as_str().map(full_id),
        })
    }

    fn optional(&self, value: &Value, default: f32) -> Result<Number> {
        match value {
            Value::Null => Ok(Number::Constant(default)),
            value => self.number(value),
        }
    }

    fn trade(&self, json: &Value) -> Result<Trade> {
        let gives = &json["gives"];
        let name = full_id(gives["id"].as_str().unwrap_or(""));
        let item = self.items.id(&name);
        let item = item.ok_or_else(|| format!("нет предмета {name}"))?;
        let predicate = &json["merchant_predicate"]["predicate"]["minecraft:predicates"];
        let villagers = match &predicate["minecraft:villager/variant"] {
            Value::Null => Vec::new(),
            list => names(self.data, "villager_type", list)?,
        };
        let doubled = match &json["double_trade_price_enchantments"] {
            Value::Null => Vec::new(),
            list => self.enchantment_list(list)?,
        };
        Ok(Trade {
            wants: self.cost(&json["wants"])?,
            extra: match &json["additional_wants"] {
                Value::Null => None,
                cost => Some(self.cost(cost)?),
            },
            gives: (item, gives["count"].as_i64().unwrap_or(1) as i32),
            functions: self.listed(&json["given_item_modifiers"])?,
            villagers,
            max_uses: self.optional(&json["max_uses"], 4.0)?,
            discount: self.optional(&json["reputation_discount"], 0.0)?,
            xp: self.optional(&json["xp"], 1.0)?,
            doubled,
        })
    }

    /// Все наборы сделок по именам.
    pub(super) fn trade_sets(&self, root: &Path) -> Result<FxHashMap<String, TradeSet>> {
        let mut found = Vec::new();
        super::files(&root.join("trade_set"), "", &mut found)?;
        let mut out = FxHashMap::default();
        for path in found {
            let json = read_json(&root.join("trade_set").join(format!("{path}.json")))?;
            let name = format!("minecraft:{path}");
            let mut trades = Vec::new();
            for trade in names(self.data, "villager_trade", &json["trades"])? {
                let file = trade.strip_prefix("minecraft:").unwrap_or(&trade);
                let json = read_json(&root.join("villager_trade").join(format!("{file}.json")))?;
                trades.push(self.trade(&json).map_err(|e| format!("{trade}: {e}"))?);
            }
            let sequence = json["random_sequence"].as_str().map(full_id);
            let set = TradeSet {
                amount: self.number(&json["amount"])?,
                duplicates: json["allow_duplicates"].as_bool().unwrap_or(false),
                sequence: sequence.unwrap_or_else(|| name.clone()),
                trades,
            };
            out.insert(name, set);
        }
        Ok(out)
    }
}

impl Loot {
    /// Новые сделки набора для жителя этого края.
    /// Есть ли в наборе сделки с картами к постройкам: их составление ищет по миру.
    pub fn set_explores(&self, set: &str) -> bool {
        self.trade_sets.get(set).is_some_and(|set| {
            let functions = set.trades.iter().flat_map(|t| &t.functions);
            functions
                .into_iter()
                .any(|f| matches!(f.change, Change::Explore(_)))
        })
    }

    pub fn deals(
        &self,
        set: &str,
        villager: &str,
        world_seed: i64,
        explore: Option<&Explore>,
    ) -> Vec<Deal> {
        let Some(set) = self.trade_sets.get(set) else {
            return Vec::new();
        };
        self.sequences.draw(&set.sequence, world_seed, |random| {
            self.draw(set, villager, explore, random)
        })
    }

    /// Те же сделки из своего генератора: так их сверяют с ванилью.
    #[cfg(test)]
    pub(super) fn deals_from(&self, set: &str, villager: &str, seed: i64) -> Vec<Deal> {
        let mut random = column_worldgen::random::LegacyRandom::new(seed);
        let set = self.trade_sets.get(set);
        set.map_or_else(Vec::new, |set| self.draw(set, villager, None, &mut random))
    }

    /// `AbstractVillager.addOffersFromTradeSet`.
    fn draw<R: Random>(
        &self,
        set: &TradeSet,
        villager: &str,
        explore: Option<&Explore>,
        random: &mut R,
    ) -> Vec<Deal> {
        let mut context = Context {
            random,
            luck: 0.0,
            open_water: None,
            biome: None,
            broken: None,
            slain: None,
            explore,
        };
        let count = set.amount.int(context.random);
        let mut left: Vec<&Trade> = set.trades.iter().collect();
        let mut out = Vec::new();
        while out.len() < count as usize && !left.is_empty() {
            let at = context.random.next_int_bounded(left.len() as i32) as usize;
            let trade = if set.duplicates {
                left[at]
            } else {
                left.remove(at)
            };
            match self.offer(trade, villager, &mut context) {
                Some(deal) => out.push(deal),
                None if set.duplicates => {
                    left.remove(at);
                }
                None => {}
            }
        }
        out
    }

    fn offer<R: Random>(
        &self,
        trade: &Trade,
        villager: &str,
        context: &mut Context<R>,
    ) -> Option<Deal> {
        if !trade.villagers.is_empty() && !trade.villagers.iter().any(|v| v == villager) {
            return None;
        }
        let mut draft = Draft::new(trade.gives.0);
        draft.count = trade.gives.1;
        draft.priced = true;
        for function in &trade.functions {
            if super::pass(&function.conditions, context) {
                self.apply(&function.change, &mut draft, context);
            }
            if draft.count <= 0 {
                return None;
            }
        }
        let mut surcharge = draft.surcharge;
        if draft.item == self.enchanted_book
            && draft
                .enchantments
                .iter()
                .any(|e| trade.doubled.contains(&e.0))
        {
            surcharge *= 2;
        }
        let price = |cost: &Cost, extra: i32, context: &mut Context<R>| {
            let most = self.info(cost.item).stack;
            let count = (cost.count.int(context.random) + extra).clamp(0, most);
            Price {
                item: cost.item,
                count,
                potion: cost.potion.clone(),
            }
        };
        let buy = price(&trade.wants, surcharge, context);
        if buy.count < 1 {
            return None;
        }
        let buy_b = trade.extra.as_ref().map(|c| price(c, 0, context));
        if buy_b.as_ref().is_some_and(|p| p.count < 1) {
            return None;
        }
        Some(Deal {
            buy,
            buy_b,
            sell: self.stack(draft),
            max_uses: trade.max_uses.int(context.random).max(1),
            xp: trade.xp.int(context.random).max(0),
            multiplier: trade.discount.float(context.random).max(0.0),
        })
    }
}

/// Отбор товара по условию на компонент.
pub(super) fn need(predicate: &str) -> Option<Need> {
    Some(match predicate {
        "minecraft:enchantments" | "minecraft:stored_enchantments" => Need::Enchanted,
        "minecraft:dyed_color" => Need::Dyed,
        "minecraft:map_id" => Need::Map,
        _ => return None,
    })
}

/// Что обязано получиться у товара, чтобы сделка состоялась.
#[derive(Clone, Copy)]
pub(super) enum Need {
    Enchanted,
    Dyed,
    Map,
}
