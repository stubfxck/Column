//! Список сделок торговца (`MerchantOffers`): цена со спросом и скидкой, подбор сделки по тому,
//! что положено в окно, расчет и запись в мир.

use column_worldgen::nbt::Tag;

use crate::items::{Items, Stack};
use crate::loot::{Deal, Price};

/// Сделка вместе с тем, что с ней было.
#[derive(Clone)]
pub struct Trade {
    pub deal: Deal,
    pub uses: i32,
    pub demand: i32,
    /// Надбавка или скидка для того, кто сейчас торгует.
    pub special: i32,
    pub reward: bool,
}

impl Trade {
    pub fn new(deal: Deal) -> Self {
        Self {
            deal,
            uses: 0,
            demand: 0,
            special: 0,
            reward: true,
        }
    }

    /// `getModifiedCostCount`: спрос поднимает первую цену, скидка опускает.
    pub fn cost(&self, items: &Items) -> i32 {
        let base = self.deal.buy.count;
        let demand = (base * self.demand) as f32 * self.deal.multiplier;
        let most = items.max_stack(&Stack::new(self.deal.buy.item, 1));
        (base + (demand.floor() as i32).max(0) + self.special).clamp(1, most.max(1))
    }

    pub fn sold_out(&self) -> bool {
        self.uses >= self.deal.max_uses
    }

    /// `updateDemand`: раскупленное дорожает, нетронутое дешевеет.
    pub fn update_demand(&mut self) {
        self.demand += self.uses - (self.deal.max_uses - self.uses);
    }

    fn satisfied(&self, items: &Items, first: Option<&Stack>, second: Option<&Stack>) -> bool {
        let pays = |price: &Price, count: i32, stack: Option<&Stack>| {
            stack.is_some_and(|s| fits(price, s) && s.count >= count)
        };
        pays(&self.deal.buy, self.cost(items), first)
            && match &self.deal.buy_b {
                None => second.is_none(),
                Some(price) => pays(price, price.count, second),
            }
    }
}

/// `ItemCost.test`: тот же предмет и то же зелье, если оно названо.
pub fn fits(price: &Price, stack: &Stack) -> bool {
    price.item == stack.item
        && price.potion.as_deref().is_none_or(|wanted| {
            let saved = stack.saved.as_deref();
            let contents = saved.and_then(|c| c.get("minecraft:potion_contents"));
            contents.and_then(|c| c.get("potion")).and_then(Tag::as_str) == Some(wanted)
        })
}

/// Что окну торговли нужно от списка сделок.
pub trait Trading {
    /// Товар за то, что лежит в слотах оплаты.
    fn offered(&self, slots: &[Option<Stack>]) -> Option<Stack>;
    /// Забирают товар: уходит оплата, сделка тратится.
    fn settle(&mut self, slots: &mut [Option<Stack>]);
}

/// Сделки на время щелчка по окну торговли.
pub struct Market<'a> {
    pub items: &'a Items,
    pub trades: Vec<Trade>,
    /// Строка, выбранная в списке.
    pub selected: usize,
    /// Какие сделки прошли этим щелчком, по порядку.
    pub done: Vec<usize>,
}

impl Market<'_> {
    /// `getRecipeFor`: выбранная строка проверяется одна, нулевая значит искать по всем.
    fn find(&self, first: Option<&Stack>, second: Option<&Stack>) -> Option<usize> {
        let fits = |i: usize| self.trades[i].satisfied(self.items, first, second);
        if self.selected > 0 && self.selected < self.trades.len() {
            return fits(self.selected).then_some(self.selected);
        }
        (0..self.trades.len()).find(|&i| fits(i))
    }

    /// Какая сделка пойдет с тем, что лежит в двух слотах оплаты (`updateSellItem`).
    pub fn active(&self, first: Option<&Stack>, second: Option<&Stack>) -> Option<usize> {
        // положенное только во второй слот считается первым
        let (first, second) = match first {
            Some(first) => (Some(first), second),
            None => (second, None),
        };
        first?;
        let open = |found: Option<usize>| found.filter(|&i| !self.trades[i].sold_out());
        open(self.find(first, second)).or_else(|| open(self.find(second, first)))
    }
}

impl Trading for Market<'_> {
    fn offered(&self, slots: &[Option<Stack>]) -> Option<Stack> {
        let found = self.active(slots[0].as_ref(), slots[1].as_ref())?;
        Some(self.trades[found].deal.sell.clone())
    }

    fn settle(&mut self, slots: &mut [Option<Stack>]) {
        let [first, second, ..] = slots else {
            return;
        };
        let Some(found) = self.active(first.as_ref(), second.as_ref()) else {
            return;
        };
        let trade = &self.trades[found];
        let (cost, extra) = (trade.cost(self.items), trade.deal.buy_b.as_ref());
        let extra = extra.map_or(0, |p| p.count);
        let straight = trade.satisfied(self.items, first.as_ref(), second.as_ref());
        let (main, other) = if straight {
            (first, second)
        } else {
            (second, first)
        };
        shrink(main, cost);
        shrink(other, extra);
        self.trades[found].uses += 1;
        self.done.push(found);
    }
}

fn shrink(slot: &mut Option<Stack>, amount: i32) {
    if let Some(stack) = slot {
        stack.count -= amount;
        if stack.count <= 0 {
            *slot = None;
        }
    }
}

fn price_tag(items: &Items, price: &Price) -> Tag {
    let mut fields = vec![
        ("id".to_string(), Tag::String(items.name(price.item).into())),
        ("count".to_string(), Tag::Int(price.count)),
    ];
    if let Some(potion) = &price.potion {
        let contents = vec![("potion".to_string(), Tag::String(potion.clone()))];
        let components = vec![(
            "minecraft:potion_contents".to_string(),
            Tag::Compound(contents),
        )];
        fields.push(("components".to_string(), Tag::Compound(components)));
    }
    Tag::Compound(fields)
}

fn read_price(items: &Items, tag: &Tag) -> Option<Price> {
    let item = items.id(tag.get("id")?.as_str()?)?;
    let contents = tag
        .get("components")
        .and_then(|c| c.get("minecraft:potion_contents"));
    let potion = contents.and_then(|c| c.get("potion")).and_then(Tag::as_str);
    Some(Price {
        item,
        count: tag.get("count").and_then(Tag::as_int).unwrap_or(1),
        potion: potion.map(str::to_string),
    })
}

/// `Offers` записи торговца.
pub fn write(items: &Items, trades: &[Trade]) -> Tag {
    let list = trades.iter().map(|trade| {
        let mut fields = vec![("buy".to_string(), price_tag(items, &trade.deal.buy))];
        if let Some(price) = &trade.deal.buy_b {
            fields.push(("buyB".to_string(), price_tag(items, price)));
        }
        let numbers = [
            ("uses", Tag::Int(trade.uses)),
            ("maxUses", Tag::Int(trade.deal.max_uses)),
            ("rewardExp", Tag::Byte(i8::from(trade.reward))),
            ("specialPrice", Tag::Int(trade.special)),
            ("demand", Tag::Int(trade.demand)),
            ("priceMultiplier", Tag::Float(trade.deal.multiplier)),
            ("xp", Tag::Int(trade.deal.xp)),
        ];
        fields.push(("sell".to_string(), items.write_item(&trade.deal.sell)));
        fields.extend(numbers.map(|(name, value)| (name.to_string(), value)));
        Tag::Compound(fields)
    });
    let recipes = Tag::List(list.collect());
    Tag::Compound(vec![("Recipes".to_string(), recipes)])
}

pub fn read(items: &Items, offers: &Tag) -> Vec<Trade> {
    let Some(Tag::List(list)) = offers.get("Recipes") else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|tag| {
            let number =
                |name: &str, default: i32| tag.get(name).and_then(Tag::as_int).unwrap_or(default);
            let multiplier = match tag.get("priceMultiplier") {
                Some(Tag::Float(value)) => *value,
                _ => 0.0,
            };
            Some(Trade {
                deal: Deal {
                    buy: read_price(items, tag.get("buy")?)?,
                    buy_b: tag.get("buyB").and_then(|p| read_price(items, p)),
                    sell: items.read(tag.get("sell")?)?.1,
                    max_uses: number("maxUses", 4),
                    xp: number("xp", 1),
                    multiplier,
                },
                uses: number("uses", 0),
                demand: number("demand", 0),
                special: number("specialPrice", 0),
                reward: number("rewardExp", 1) != 0,
            })
        })
        .collect()
}
