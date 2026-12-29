//! Вещи, сферы, снаряды, лодки, вагонетки и украшения для команд. Команды видят их по тем же
//! записям, какими они идут на диск.

use column_protocol::clientbound::play;
use column_worldgen::nbt::Tag;

use super::super::Game;

impl Game<'_> {
    /// Записи всех сущностей, кроме игроков, существ и дракона.
    pub(super) fn object_records(&self) -> Vec<(i32, Tag)> {
        let table = &self.shared.item_table;
        let effects = &self.shared.effects;
        let mut out = Vec::new();
        out.extend(self.drops.iter().map(|(&id, item)| (id, item.save(table))));
        out.extend(self.orbs.iter().map(|(&id, orb)| (id, orb.save())));
        out.extend(self.tnt.iter().map(|(&id, lit)| (id, lit.save())));
        out.extend(self.shots.iter().map(|(&id, shot)| (id, shot.save(table))));
        out.extend(
            self.decor
                .iter()
                .map(|(&id, decor)| (id, decor.save(table))),
        );
        out.extend(
            self.boats
                .iter()
                .map(|(&id, boat)| (id, boat.save(table, Vec::new()))),
        );
        out.extend(
            self.carts
                .iter()
                .map(|(&id, cart)| (id, cart.save(table, Vec::new()))),
        );
        out.extend(self.clouds.iter().map(|(&id, cloud)| {
            let record = cloud.save(|effect| effects.name(effect));
            (id, record)
        }));
        out.extend(self.fireballs.iter().map(|(&id, ball)| (id, ball.save())));
        out
    }

    pub(super) fn object_record(&self, entity: i32) -> Option<Tag> {
        let table = &self.shared.item_table;
        let effects = &self.shared.effects;
        None.or_else(|| self.drops.get(&entity).map(|item| item.save(table)))
            .or_else(|| self.orbs.get(&entity).map(|orb| orb.save()))
            .or_else(|| self.tnt.get(&entity).map(|lit| lit.save()))
            .or_else(|| self.shots.get(&entity).map(|shot| shot.save(table)))
            .or_else(|| self.decor.get(&entity).map(|decor| decor.save(table)))
            .or_else(|| {
                let boat = self.boats.get(&entity);
                boat.map(|boat| boat.save(table, Vec::new()))
            })
            .or_else(|| {
                let cart = self.carts.get(&entity);
                cart.map(|cart| cart.save(table, Vec::new()))
            })
            .or_else(|| {
                let cloud = self.clouds.get(&entity);
                cloud.map(|cloud| cloud.save(|effect| effects.name(effect)))
            })
            .or_else(|| self.fireballs.get(&entity).map(|ball| ball.save()))
    }

    /// Убирает сущность без добычи и отдает ее запись; пассажиры остаются на берегу.
    pub(super) fn discard_object(&mut self, entity: i32) -> Option<Tag> {
        let record = self.object_record(entity)?;
        let gone = play::remove_entities(&[entity]);
        if let Some(item) = self.drops.remove(&entity) {
            self.forget_drop(entity, &item);
        } else if let Some(orb) = self.orbs.remove(&entity) {
            self.forget_orb(entity, &orb);
        } else if let Some(lit) = self.tnt.remove(&entity) {
            self.send_to_all(&lit.watchers, &gone);
        } else if let Some(shot) = self.shots.remove(&entity) {
            self.send_to_all(&shot.watchers, &gone);
        } else if let Some(decor) = self.decor.remove(&entity) {
            self.send_to_all(&decor.watchers, &gone);
        } else if self.boats.get(&entity).is_some() {
            self.discard_boat(entity);
        } else if self.carts.get(&entity).is_some() {
            self.discard_cart(entity);
        } else if let Some(cloud) = self.clouds.remove(&entity) {
            self.send_to_all(&cloud.watchers, &gone);
        } else if let Some(ball) = self.fireballs.remove(&entity) {
            self.send_to_all(&ball.watchers, &gone);
        }
        Some(record)
    }
}
