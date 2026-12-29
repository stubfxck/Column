//! Исходящие пакеты. Каждая функция возвращает готовый пакет (номер и тело) без кадра.

use column_nbt::Tag;

use crate::wire::Writer;

pub mod status {
    use super::Writer;
    use crate::ids::status_cb as id;

    pub fn response(json: &str) -> Vec<u8> {
        let mut w = Writer::packet(id::STATUS_RESPONSE);
        w.string(json);
        w.into_vec()
    }

    pub fn pong(time: i64) -> Vec<u8> {
        let mut w = Writer::packet(id::PONG_RESPONSE);
        w.i64(time);
        w.into_vec()
    }
}

/// Свойство профиля игрока (так приходят скин и плащ).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    pub name: String,
    pub value: String,
    pub signature: Option<String>,
}

fn properties(w: &mut Writer, list: &[Property]) {
    w.varint(list.len() as i32);
    for property in list {
        w.string(&property.name);
        w.string(&property.value);
        w.bool(property.signature.is_some());
        if let Some(signature) = &property.signature {
            w.string(signature);
        }
    }
}

pub mod login {
    use super::{Property, Writer, properties};
    use crate::ids::login_cb as id;

    /// Отказ во входе, `reason` в виде JSON текстового компонента.
    pub fn disconnect(reason: &str) -> Vec<u8> {
        let mut w = Writer::packet(id::LOGIN_DISCONNECT);
        w.string(reason);
        w.into_vec()
    }

    pub fn compression(threshold: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::LOGIN_COMPRESSION);
        w.varint(threshold);
        w.into_vec()
    }

    /// Просьба о шифровании: открытый ключ и проверочные байты; `authenticate` велит клиенту
    /// отметиться на сервере сессий.
    pub fn encryption_request(public_key: &[u8], token: &[u8], authenticate: bool) -> Vec<u8> {
        let mut w = Writer::packet(id::HELLO);
        w.string("");
        w.byte_array(public_key);
        w.byte_array(token);
        w.bool(authenticate);
        w.into_vec()
    }

    /// Вход принят: профиль и номер сессии.
    pub fn finished(uuid: u128, name: &str, profile: &[Property], session: u128) -> Vec<u8> {
        let mut w = Writer::packet(id::LOGIN_FINISHED);
        w.uuid(uuid);
        w.string(name);
        properties(&mut w, profile);
        w.uuid(session);
        w.into_vec()
    }
}

/// Теги реестров: имя реестра и его теги с номерами записей.
pub type RegistryTags = [(String, Vec<(String, Vec<i32>)>)];

pub mod configuration {
    use super::{RegistryTags, Tag, Writer};
    use crate::ids::configuration_cb as id;

    pub fn brand(name: &str) -> Vec<u8> {
        let mut w = Writer::packet(id::CUSTOM_PAYLOAD);
        w.string("minecraft:brand");
        w.string(name);
        w.into_vec()
    }

    pub fn disconnect(reason: &str) -> Vec<u8> {
        let mut w = Writer::packet(id::DISCONNECT);
        w.text(reason);
        w.into_vec()
    }

    pub fn finish() -> Vec<u8> {
        Writer::packet(id::FINISH_CONFIGURATION).into_vec()
    }

    /// Набор ресурсов сервера (`ClientboundResourcePackPushPacket`).
    pub fn resource_pack(
        pack: u128,
        url: &str,
        hash: &str,
        required: bool,
        prompt: Option<&Tag>,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::RESOURCE_PACK_PUSH);
        w.uuid(pack);
        w.string(url);
        w.string(hash);
        w.bool(required);
        w.bool(prompt.is_some());
        if let Some(prompt) = prompt {
            w.nbt(prompt);
        }
        w.into_vec()
    }

    pub fn disconnect_translated(key: &str) -> Vec<u8> {
        let mut w = Writer::packet(id::DISCONNECT);
        let text = Tag::Compound(vec![("translate".into(), Tag::String(key.into()))]);
        w.nbt(&text);
        w.into_vec()
    }

    pub fn keep_alive(value: i64) -> Vec<u8> {
        let mut w = Writer::packet(id::KEEP_ALIVE);
        w.i64(value);
        w.into_vec()
    }

    pub fn enabled_features(features: &[&str]) -> Vec<u8> {
        let mut w = Writer::packet(id::UPDATE_ENABLED_FEATURES);
        w.varint(features.len() as i32);
        for f in features {
            w.string(f);
        }
        w.into_vec()
    }

    pub fn select_known_packs(packs: &[(&str, &str, &str)]) -> Vec<u8> {
        let mut w = Writer::packet(id::SELECT_KNOWN_PACKS);
        w.varint(packs.len() as i32);
        for (namespace, pack, version) in packs {
            w.string(namespace);
            w.string(pack);
            w.string(version);
        }
        w.into_vec()
    }

    /// Содержимое реестра; записи без данных клиент берет из своего набора.
    pub fn registry_data(registry: &str, entries: &[(String, Option<Tag>)]) -> Vec<u8> {
        let mut w = Writer::packet(id::REGISTRY_DATA);
        w.string(registry);
        w.varint(entries.len() as i32);
        for (name, data) in entries {
            w.string(name);
            w.bool(data.is_some());
            if let Some(tag) = data {
                w.nbt(tag);
            }
        }
        w.into_vec()
    }

    /// Теги: по реестрам, для каждого тега номера его записей.
    pub fn update_tags(registries: &RegistryTags) -> Vec<u8> {
        let mut w = Writer::packet(id::UPDATE_TAGS);
        super::write_tags(&mut w, registries);
        w.into_vec()
    }
}

fn write_tags(w: &mut Writer, registries: &RegistryTags) {
    w.varint(registries.len() as i32);
    for (registry, tags) in registries {
        w.string(registry);
        w.varint(tags.len() as i32);
        for (name, ids) in tags {
            w.string(name);
            w.varint(ids.len() as i32);
            for &v in ids {
                w.varint(v);
            }
        }
    }
}

pub mod play {
    use super::{Tag, Writer};
    use crate::chunk::Light;
    use crate::ids::play_cb as id;
    use crate::item::ItemStack;
    use crate::text::Text;

    pub struct SpawnInfo<'a> {
        /// Номер в реестре типов измерений.
        pub dimension_type: i32,
        pub dimension: &'a str,
        /// Первые восемь байт SHA-256 зерна (по ним клиент сглаживает биомы).
        pub hashed_seed: i64,
        pub game_mode: u8,
        /// `-1`, если не было.
        pub previous_game_mode: i8,
        pub debug: bool,
        pub flat: bool,
        /// Где игрок в последний раз умер: измерение и блок (на него смотрит компас возврата).
        pub death: Option<(&'a str, (i32, i32, i32))>,
        pub portal_cooldown: i32,
        pub sea_level: i32,
    }

    pub struct Login<'a> {
        pub entity_id: i32,
        pub hardcore: bool,
        pub dimensions: &'a [&'a str],
        pub max_players: i32,
        pub view_distance: i32,
        pub simulation_distance: i32,
        pub reduced_debug_info: bool,
        pub show_death_screen: bool,
        pub limited_crafting: bool,
        pub spawn: SpawnInfo<'a>,
        pub online_mode: bool,
        pub enforces_secure_chat: bool,
    }

    fn spawn_info(w: &mut Writer, s: &SpawnInfo) {
        w.varint(s.dimension_type);
        w.string(s.dimension);
        w.i64(s.hashed_seed);
        w.u8(s.game_mode);
        w.i8(s.previous_game_mode);
        w.bool(s.debug);
        w.bool(s.flat);
        w.bool(s.death.is_some());
        if let Some((dimension, (x, y, z))) = s.death {
            w.string(dimension);
            w.position(x, y, z);
        }
        w.varint(s.portal_cooldown);
        w.varint(s.sea_level);
    }

    pub fn login(l: &Login) -> Vec<u8> {
        let mut w = Writer::packet(id::LOGIN);
        w.i32(l.entity_id);
        w.bool(l.hardcore);
        w.varint(l.dimensions.len() as i32);
        for d in l.dimensions {
            w.string(d);
        }
        w.varint(l.max_players);
        w.varint(l.view_distance);
        w.varint(l.simulation_distance);
        w.bool(l.reduced_debug_info);
        w.bool(l.show_death_screen);
        w.bool(l.limited_crafting);
        spawn_info(&mut w, &l.spawn);
        w.bool(l.online_mode);
        w.bool(l.enforces_secure_chat);
        w.into_vec()
    }

    /// Смена мира. `keep`: 1 атрибуты, 2 данные сущности.
    pub fn respawn(spawn: &SpawnInfo, keep: u8) -> Vec<u8> {
        let mut w = Writer::packet(id::RESPAWN);
        spawn_info(&mut w, spawn);
        w.u8(keep);
        w.into_vec()
    }

    /// Все ячейки окна сразу и стопка в руке.
    pub fn container_set_content(
        container: i32,
        state: i32,
        items: &[Option<ItemStack>],
        carried: Option<&ItemStack>,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::CONTAINER_SET_CONTENT);
        w.varint(container);
        w.varint(state);
        w.varint(items.len() as i32);
        for item in items {
            ItemStack::write(&mut w, item.as_ref());
        }
        ItemStack::write(&mut w, carried);
        w.into_vec()
    }

    pub fn container_set_slot(
        container: i32,
        state: i32,
        slot: i16,
        item: Option<&ItemStack>,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::CONTAINER_SET_SLOT);
        w.varint(container);
        w.varint(state);
        w.i16(slot);
        ItemStack::write(&mut w, item);
        w.into_vec()
    }

    /// Число, которое окно показывает полосками: у печи огонь и ход переплавки.
    pub fn container_set_data(container: i32, id: i16, value: i16) -> Vec<u8> {
        let mut w = Writer::packet(id::CONTAINER_SET_DATA);
        w.varint(container);
        w.i16(id);
        w.i16(value);
        w.into_vec()
    }

    /// Что клиенту надо знать о рецептах: какие предметы берут печи и кузнечный стол и что делает
    /// камнерез. `kind` это номер вида показа `item_stack`.
    pub fn update_recipes(
        sets: &[(&str, Vec<i32>)],
        cuts: &[(&[i32], i32, i32)],
        kind: i32,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::UPDATE_RECIPES);
        w.varint(sets.len() as i32);
        for (name, items) in sets {
            w.string(name);
            w.varint(items.len() as i32);
            for &item in items {
                w.varint(item);
            }
        }
        w.varint(cuts.len() as i32);
        for &(input, result, count) in cuts {
            // набор предметов перечислением: на единицу больше длины, ноль занят под тег
            w.varint(input.len() as i32 + 1);
            for &item in input {
                w.varint(item);
            }
            w.varint(kind);
            w.varint(result);
            w.varint(count);
            // итог без своих компонентов
            w.varint(0);
            w.varint(0);
        }
        w.into_vec()
    }

    /// Значок на карте: вид из реестра `map_decoration_type`, место в полупикселях от середины,
    /// поворот в шестнадцатых долях круга и подпись.
    pub struct MapIcon<'a> {
        pub kind: i32,
        pub x: i8,
        pub y: i8,
        pub rotation: u8,
        pub name: Option<&'a Tag>,
    }

    /// Прямоугольник изменившихся пикселей карты, по строкам.
    pub struct MapPatch {
        pub x: u8,
        pub y: u8,
        pub width: u8,
        pub height: u8,
        pub colors: Vec<u8>,
    }

    pub fn map_item_data(
        map: i32,
        scale: u8,
        locked: bool,
        icons: Option<&[MapIcon]>,
        patch: Option<&MapPatch>,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::MAP_ITEM_DATA);
        w.varint(map);
        w.u8(scale);
        w.bool(locked);
        w.bool(icons.is_some());
        if let Some(icons) = icons {
            w.varint(icons.len() as i32);
            for icon in icons {
                w.varint(icon.kind);
                w.u8(icon.x as u8);
                w.u8(icon.y as u8);
                w.u8(icon.rotation);
                w.bool(icon.name.is_some());
                if let Some(name) = icon.name {
                    w.nbt(name);
                }
            }
        }
        match patch {
            Some(patch) => {
                w.u8(patch.width);
                w.u8(patch.height);
                w.u8(patch.x);
                w.u8(patch.y);
                w.byte_array(&patch.colors);
            }
            None => w.u8(0),
        }
        w.into_vec()
    }

    /// Стопка в руке при открытом окне.
    pub fn set_cursor_item(item: Option<&ItemStack>) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_CURSOR_ITEM);
        ItemStack::write(&mut w, item);
        w.into_vec()
    }

    /// Окно хранилища: номер, вид из реестра `menu` и заголовок.
    pub fn merchant_offers(
        container: i32,
        offers: &[Offer],
        level: i32,
        xp: i32,
        progress: bool,
        restocks: bool,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::MERCHANT_OFFERS);
        w.varint(container);
        w.varint(offers.len() as i32);
        for offer in offers {
            offer.buy.write(&mut w);
            ItemStack::write(&mut w, Some(&offer.sell));
            w.bool(offer.buy_b.is_some());
            if let Some(cost) = &offer.buy_b {
                cost.write(&mut w);
            }
            w.bool(offer.sold_out);
            w.i32(offer.uses);
            w.i32(offer.max_uses);
            w.i32(offer.xp);
            w.i32(offer.special);
            w.f32(offer.multiplier);
            w.i32(offer.demand);
        }
        w.varint(level);
        w.varint(xp);
        w.bool(progress);
        w.bool(restocks);
        w.into_vec()
    }

    /// Плата в сделке: предмет, число и требуемые компоненты.
    pub struct Cost {
        pub item: i32,
        pub count: i32,
        pub components: Vec<(i32, Vec<u8>)>,
    }

    impl Cost {
        fn write(&self, w: &mut Writer) {
            w.varint(self.item);
            w.varint(self.count);
            w.varint(self.components.len() as i32);
            for (kind, value) in &self.components {
                w.varint(*kind);
                w.bytes(value);
            }
        }
    }

    /// Строка списка сделок.
    pub struct Offer {
        pub buy: Cost,
        pub sell: ItemStack,
        pub buy_b: Option<Cost>,
        pub sold_out: bool,
        pub uses: i32,
        pub max_uses: i32,
        pub xp: i32,
        pub special: i32,
        pub multiplier: f32,
        pub demand: i32,
    }

    pub fn open_screen(container: i32, menu: i32, title: &Tag) -> Vec<u8> {
        let mut w = Writer::packet(id::OPEN_SCREEN);
        w.varint(container);
        w.varint(menu);
        w.nbt(title);
        w.into_vec()
    }

    /// Окно поклажи лошади или ламы: столбцы сундука и сама сущность.
    pub fn mount_screen_open(container: i32, columns: i32, entity: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::MOUNT_SCREEN_OPEN);
        w.varint(container);
        w.varint(columns);
        w.i32(entity);
        w.into_vec()
    }

    /// Окно текста таблички.
    pub fn open_sign_editor(position: (i32, i32, i32), front: bool) -> Vec<u8> {
        let mut w = Writer::packet(id::OPEN_SIGN_EDITOR);
        w.position(position.0, position.1, position.2);
        w.bool(front);
        w.into_vec()
    }

    /// Открыть подписанную книгу из руки: 0 основная, 1 вторая.
    pub fn open_book(hand: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::OPEN_BOOK);
        w.varint(hand);
        w.into_vec()
    }

    pub fn container_close(container: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::CONTAINER_CLOSE);
        w.varint(container);
        w.into_vec()
    }

    /// Событие блока: крышка сундука и шалкера.
    pub fn block_event(position: (i32, i32, i32), action: u8, value: u8, block: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::BLOCK_EVENT);
        w.position(position.0, position.1, position.2);
        w.u8(action);
        w.u8(value);
        w.varint(block);
        w.into_vec()
    }

    /// Звук из реестра `sound_event` в точке мира. `source` это номер `SoundSource`.
    pub fn sound(
        sound: i32,
        source: i32,
        position: [f64; 3],
        volume: f32,
        pitch: f32,
        seed: i64,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::SOUND);
        // ссылка на запись реестра: номер со сдвигом, ноль означал бы встроенный звук
        w.varint(sound + 1);
        w.varint(source);
        for axis in position {
            w.i32((axis * 8.0) as i32);
        }
        w.f32(volume);
        w.f32(pitch);
        w.i64(seed);
        w.into_vec()
    }

    pub fn change_difficulty(difficulty: i32, locked: bool) -> Vec<u8> {
        let mut w = Writer::packet(id::CHANGE_DIFFICULTY);
        w.varint(difficulty);
        w.bool(locked);
        w.into_vec()
    }

    /// `flags`: 1 неуязвимость, 2 в полете, 4 можно летать, 8 мгновенная постройка.
    pub fn player_abilities(flags: u8, flying_speed: f32, walking_speed: f32) -> Vec<u8> {
        let mut w = Writer::packet(id::PLAYER_ABILITIES);
        w.u8(flags);
        w.f32(flying_speed);
        w.f32(walking_speed);
        w.into_vec()
    }

    pub fn set_held_slot(slot: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_HELD_SLOT);
        w.varint(slot);
        w.into_vec()
    }

    /// Полоска опыта, уровень и весь набранный опыт.
    pub fn set_experience(progress: f32, level: i32, total: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_EXPERIENCE);
        w.f32(progress);
        w.varint(level);
        w.varint(total);
        w.into_vec()
    }

    /// Рецепты, открывшиеся в книге: запись (`RecipeDisplayEntry`) и флаги (1 всплывающее
    /// окошко, 2 подсветка). `replace` заменяет всю книгу.
    pub fn recipe_book_add(entries: &[(Vec<u8>, u8)], replace: bool) -> Vec<u8> {
        let mut w = Writer::packet(id::RECIPE_BOOK_ADD);
        w.varint(entries.len() as i32);
        for (entry, flags) in entries {
            w.bytes(entry);
            w.u8(*flags);
        }
        w.bool(replace);
        w.into_vec()
    }

    pub fn recipe_book_remove(recipes: &[i32]) -> Vec<u8> {
        let mut w = Writer::packet(id::RECIPE_BOOK_REMOVE);
        w.varint(recipes.len() as i32);
        for &recipe in recipes {
            w.varint(recipe);
        }
        w.into_vec()
    }

    /// Открыта ли книга и включен ли отбор: верстак, печь, доменная печь, коптильня.
    pub fn recipe_book_settings(books: &[(bool, bool); 4]) -> Vec<u8> {
        let mut w = Writer::packet(id::RECIPE_BOOK_SETTINGS);
        for &(open, filtering) in books {
            w.bool(open);
            w.bool(filtering);
        }
        w.into_vec()
    }

    /// Призрак рецепта на сетке: выложить нечем.
    pub fn place_ghost_recipe(window: i32, display: &[u8]) -> Vec<u8> {
        let mut w = Writer::packet(id::PLACE_GHOST_RECIPE);
        w.varint(window);
        w.bytes(display);
        w.into_vec()
    }

    pub fn select_advancements_tab(tab: Option<&str>) -> Vec<u8> {
        let mut w = Writer::packet(id::SELECT_ADVANCEMENTS_TAB);
        match tab {
            Some(tab) => {
                w.bool(true);
                w.string(tab);
            }
            None => w.bool(false),
        }
        w.into_vec()
    }

    /// Прогресс достижения: критерии и когда они засчитаны, миллисекунды эпохи.
    pub type Progress<'a> = (&'a str, Vec<(&'a str, Option<i64>)>);

    /// Счетчики статистики: вид, номер записи в реестре вида и значение.
    pub fn award_stats(entries: &[(i32, i32, i32)]) -> Vec<u8> {
        let mut w = Writer::packet(id::AWARD_STATS);
        w.varint(entries.len() as i32);
        for &(kind, value, count) in entries {
            w.varint(kind);
            w.varint(value);
            w.varint(count);
        }
        w.into_vec()
    }

    /// Новые достижения (`AdvancementHolder` готовыми байтами), пропавшие и прогресс.
    pub fn update_advancements(
        reset: bool,
        added: &[Vec<u8>],
        removed: &[&str],
        progress: &[Progress],
        show: bool,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::UPDATE_ADVANCEMENTS);
        w.bool(reset);
        w.varint(added.len() as i32);
        for holder in added {
            w.bytes(holder);
        }
        w.varint(removed.len() as i32);
        for name in removed {
            w.string(name);
        }
        w.varint(progress.len() as i32);
        for (name, criteria) in progress {
            w.string(name);
            w.varint(criteria.len() as i32);
            for (criterion, obtained) in criteria {
                w.string(criterion);
                match obtained {
                    Some(at) => {
                        w.bool(true);
                        w.i64(*at);
                    }
                    None => w.bool(false),
                }
            }
        }
        // показывать ли всплывающие окошки о новых
        w.bool(show);
        w.into_vec()
    }

    pub fn set_health(health: f32, food: i32, saturation: f32) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_HEALTH);
        w.f32(health);
        w.varint(food);
        w.f32(saturation);
        w.into_vec()
    }

    /// Частицы взрыва. Номера берутся из реестра `particle_type`, звук из `sound_event`.
    pub struct Explosion {
        pub center: [f64; 3],
        pub radius: f32,
        /// Сколько клеток задето.
        pub blocks: i32,
        /// Толчок самому получателю.
        pub knockback: Option<[f64; 3]>,
        pub particle: i32,
        pub sound: i32,
        /// Частицы от разрушенных блоков: тип, размах, скорость и вес.
        pub debris: Vec<(i32, f32, f32, i32)>,
    }

    pub fn explode(explosion: &Explosion) -> Vec<u8> {
        let mut w = Writer::packet(id::EXPLODE);
        for axis in explosion.center {
            w.f64(axis);
        }
        w.f32(explosion.radius);
        w.i32(explosion.blocks);
        w.bool(explosion.knockback.is_some());
        for axis in explosion.knockback.into_iter().flatten() {
            w.f64(axis);
        }
        w.varint(explosion.particle);
        // ссылка на запись реестра: номер со сдвигом
        w.varint(explosion.sound + 1);
        w.varint(explosion.debris.len() as i32);
        for &(particle, scaling, speed, weight) in &explosion.debris {
            w.varint(particle);
            w.f32(scaling);
            w.f32(speed);
            w.varint(weight);
        }
        w.into_vec()
    }

    /// Урон вида `kind` из реестра `damage_type`; `source` это номер ударившей сущности, место не
    /// передается.
    pub fn damage_event(entity_id: i32, kind: i32, source: Option<i32>) -> Vec<u8> {
        let mut w = Writer::packet(id::DAMAGE_EVENT);
        w.varint(entity_id);
        w.varint(kind);
        // виновник и то, что ударило, здесь всегда одно; ноль значит никого
        let source = source.map_or(0, |id| id + 1);
        w.varint(source);
        w.varint(source);
        w.u8(0);
        w.into_vec()
    }

    /// Перезарядка группы предметов в тиках; ноль значит, что она кончилась.
    pub fn cooldown(group: &str, ticks: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::COOLDOWN);
        w.string(group);
        w.varint(ticks);
        w.into_vec()
    }

    /// Наклон камеры получившего удар: угол, с какой стороны били.
    pub fn hurt_animation(entity_id: i32, yaw: f32) -> Vec<u8> {
        let mut w = Writer::packet(id::HURT_ANIMATION);
        w.varint(entity_id);
        w.f32(yaw);
        w.into_vec()
    }

    pub fn set_entity_motion(entity_id: i32, velocity: [f64; 3]) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_ENTITY_MOTION);
        w.varint(entity_id);
        w.lp_vec3(velocity);
        w.into_vec()
    }

    /// Частицы без своих данных; номер из реестра `particle_type`.
    pub fn level_particles(
        particle: i32,
        at: [f64; 3],
        spread: [f32; 3],
        speed: f32,
        count: i32,
    ) -> Vec<u8> {
        level_particles_with(particle, &[], false, at, spread, speed, count)
    }

    /// То же с настройками частицы (`data`); `far` велит рисовать и тех, что далеко.
    pub fn level_particles_with(
        particle: i32,
        data: &[u8],
        far: bool,
        at: [f64; 3],
        spread: [f32; 3],
        speed: f32,
        count: i32,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::LEVEL_PARTICLES);
        w.bool(far);
        w.bool(false);
        for axis in at {
            w.f64(axis);
        }
        for axis in spread {
            w.f32(axis);
        }
        w.f32(speed);
        w.i32(count);
        w.varint(particle);
        w.bytes(data);
        w.into_vec()
    }

    /// Смерть самого игрока: клиент показывает экран с сообщением.
    pub fn player_combat_kill(entity_id: i32, message: &Text) -> Vec<u8> {
        let mut w = Writer::packet(id::PLAYER_COMBAT_KILL);
        w.varint(entity_id);
        w.nbt(&message.tag());
        w.into_vec()
    }

    /// Кто за кого держится поводком; ноль это никто.
    pub fn set_entity_link(source: i32, holder: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_ENTITY_LINK);
        w.i32(source);
        w.i32(holder);
        w.into_vec()
    }

    pub fn entity_event(entity_id: i32, event: u8) -> Vec<u8> {
        let mut w = Writer::packet(id::ENTITY_EVENT);
        w.i32(entity_id);
        w.u8(event);
        w.into_vec()
    }

    /// Событие игры 13: клиент ждет чанки, прежде чем убрать экран загрузки.
    pub const LEVEL_CHUNKS_LOAD_START: u8 = 13;
    /// Событие игры 3: игроку сменили режим, в значении его номер.
    pub const CHANGE_GAME_MODE: u8 = 3;
    /// Событие игры 4: конец игры, клиент показывает титры.
    pub const WIN_GAME: u8 = 4;
    /// Событие игры 11: возрождаться без экрана смерти (значение 1) или с ним.
    pub const IMMEDIATE_RESPAWN: u8 = 11;
    /// Событие игры 12: крафтить только открытые рецепты.
    pub const LIMITED_CRAFTING: u8 = 12;

    /// Значения всех правил для окна их настройки: имя и значение строкой.
    pub fn game_rule_values<'a>(
        rules: impl ExactSizeIterator<Item = (&'a str, String)>,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::GAME_RULE_VALUES);
        w.varint(rules.len() as i32);
        for (name, value) in rules {
            w.string(name);
            w.string(&value);
        }
        w.into_vec()
    }

    pub fn game_event(event: u8, value: f32) -> Vec<u8> {
        let mut w = Writer::packet(id::GAME_EVENT);
        w.u8(event);
        w.f32(value);
        w.into_vec()
    }

    pub fn set_chunk_cache_center(x: i32, z: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_CHUNK_CACHE_CENTER);
        w.varint(x);
        w.varint(z);
        w.into_vec()
    }

    pub fn set_chunk_cache_radius(radius: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_CHUNK_CACHE_RADIUS);
        w.varint(radius);
        w.into_vec()
    }

    pub fn set_simulation_distance(distance: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_SIMULATION_DISTANCE);
        w.varint(distance);
        w.into_vec()
    }

    pub fn chunk_batch_start() -> Vec<u8> {
        Writer::packet(id::CHUNK_BATCH_START).into_vec()
    }

    pub fn chunk_batch_finished(count: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::CHUNK_BATCH_FINISHED);
        w.varint(count);
        w.into_vec()
    }

    pub fn forget_level_chunk(x: i32, z: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::FORGET_LEVEL_CHUNK);
        w.i64(i64::from(x as u32) | (i64::from(z as u32) << 32));
        w.into_vec()
    }

    pub struct BlockEntity {
        /// Координаты внутри чанка (0..16).
        pub x: u8,
        pub z: u8,
        pub y: i16,
        /// Номер в реестре типов блок-сущностей.
        pub kind: i32,
        pub data: Option<Tag>,
    }

    /// Пакет чанка: координаты, карты высот (номер типа и упакованные значения), секции, блок-сущности
    /// и свет.
    pub fn level_chunk_with_light(
        x: i32,
        z: i32,
        heightmaps: &[(i32, Vec<i64>)],
        sections: &[u8],
        block_entities: &[BlockEntity],
        light: &Light,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::LEVEL_CHUNK_WITH_LIGHT);
        w.i32(x);
        w.i32(z);
        w.varint(heightmaps.len() as i32);
        for (kind, data) in heightmaps {
            w.varint(*kind);
            w.long_array(data);
        }
        w.byte_array(sections);
        w.varint(block_entities.len() as i32);
        for e in block_entities {
            w.u8((e.x << 4) | (e.z & 15));
            w.i16(e.y);
            w.varint(e.kind);
            match &e.data {
                Some(tag) => w.nbt(tag),
                None => w.u8(0),
            }
        }
        light.write(&mut w);
        w.into_vec()
    }

    /// Поза игрока: сервер переставляет клиента, клиент подтверждает номер `teleport_id`.
    pub fn player_position(
        teleport_id: i32,
        position: [f64; 3],
        velocity: [f64; 3],
        yaw: f32,
        pitch: f32,
        relative: i32,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::PLAYER_POSITION);
        w.varint(teleport_id);
        for v in position.into_iter().chain(velocity) {
            w.f64(v);
        }
        w.f32(yaw);
        w.f32(pitch);
        w.i32(relative);
        w.into_vec()
    }

    pub fn set_default_spawn_position(
        dimension: &str,
        position: (i32, i32, i32),
        yaw: f32,
        pitch: f32,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_DEFAULT_SPAWN_POSITION);
        w.string(dimension);
        w.position(position.0, position.1, position.2);
        w.f32(yaw);
        w.f32(pitch);
        w.into_vec()
    }

    /// Вся граница мира: центр, сторона сейчас и цель, тики до цели, предел и предупреждения.
    pub fn initialize_border(
        [x, z]: [f64; 2],
        (size, target, ticks): (f64, f64, i64),
        max_size: i32,
        (warning_blocks, warning_time): (i32, i32),
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::INITIALIZE_BORDER);
        w.f64(x);
        w.f64(z);
        w.f64(size);
        w.f64(target);
        w.varlong(ticks);
        w.varint(max_size);
        w.varint(warning_blocks);
        w.varint(warning_time);
        w.into_vec()
    }

    /// Игровое время и часы измерений: (номер в реестре часов, тики, скорость).
    /// Часы: номер, тиков всего, доля тика и скорость. Пустой список только сверяет время игры.
    pub fn set_time(game_time: i64, clocks: &[(i32, i64, f32, f32)]) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_TIME);
        w.i64(game_time);
        w.varint(clocks.len() as i32);
        for &(clock, ticks, partial, rate) in clocks {
            w.varint(clock);
            w.varlong(ticks);
            w.f32(partial);
            w.f32(rate);
        }
        w.into_vec()
    }

    pub fn keep_alive(value: i64) -> Vec<u8> {
        let mut w = Writer::packet(id::KEEP_ALIVE);
        w.i64(value);
        w.into_vec()
    }

    pub fn disconnect(reason: &Text) -> Vec<u8> {
        let mut w = Writer::packet(id::DISCONNECT);
        w.nbt(&reason.tag());
        w.into_vec()
    }

    /// Узел дерева команд: флаги (тип 0 корень, 1 слово, 2 довод; 4 можно выполнить, 8 есть
    /// переход, 32 ограничен правами), дети, переход, имя и разборщик с его свойствами.
    pub struct CommandNode {
        pub flags: u8,
        pub children: Vec<i32>,
        pub redirect: Option<i32>,
        pub name: Option<String>,
        /// Номер разборщика в реестре `command_argument_type` и его настройки.
        pub parser: Option<(i32, Vec<u8>)>,
        /// Чьи подсказки спрашивать (`minecraft:ask_server` и другие).
        pub suggestions: Option<String>,
    }

    /// Где метка на полоске локатора.
    pub enum Waypoint {
        /// Только убрать.
        Gone,
        Block([i32; 3]),
        Chunk(i32, i32),
        /// Направление в радианах: источник слишком далеко.
        Angle(f32),
    }

    /// `ClientboundTrackedWaypointPacket`: 0 добавить, 1 убрать, 2 поправить.
    pub fn waypoint(
        operation: i32,
        uuid: u128,
        style: &str,
        color: Option<i32>,
        at: Waypoint,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::WAYPOINT);
        w.varint(operation);
        // метка названа по UUID, а не строкой
        w.bool(true);
        w.uuid(uuid);
        w.string(style);
        w.bool(color.is_some());
        if let Some(color) = color {
            let [_, red, green, blue] = color.to_be_bytes();
            w.bytes(&[red, green, blue]);
        }
        match at {
            Waypoint::Gone => w.varint(0),
            Waypoint::Block(at) => {
                w.varint(1);
                for axis in at {
                    w.varint(axis);
                }
            }
            Waypoint::Chunk(x, z) => {
                w.varint(2);
                w.varint(x);
                w.varint(z);
            }
            Waypoint::Angle(angle) => {
                w.varint(3);
                w.f32(angle);
            }
        }
        w.into_vec()
    }

    /// Ответ на запрос подсказок: что заменить в строке (в единицах UTF-16) и чем.
    pub fn command_suggestions(
        transaction: i32,
        start: i32,
        length: i32,
        entries: &[(String, Option<Tag>)],
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::COMMAND_SUGGESTIONS);
        w.varint(transaction);
        w.varint(start);
        w.varint(length);
        w.varint(entries.len() as i32);
        for (text, tooltip) in entries {
            w.string(text);
            w.bool(tooltip.is_some());
            if let Some(tooltip) = tooltip {
                w.nbt(tooltip);
            }
        }
        w.into_vec()
    }

    /// Дерево команд с корнем в узле `root`.
    pub fn commands(nodes: &[CommandNode], root: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::COMMANDS);
        w.varint(nodes.len() as i32);
        for node in nodes {
            w.u8(node.flags);
            w.varint(node.children.len() as i32);
            for &child in &node.children {
                w.varint(child);
            }
            if let Some(redirect) = node.redirect {
                w.varint(redirect);
            }
            if let Some(name) = &node.name {
                w.string(name);
            }
            if let Some((parser, properties)) = &node.parser {
                w.varint(*parser);
                w.bytes(properties);
            }
            if let Some(suggestions) = &node.suggestions {
                w.string(suggestions);
            }
        }
        w.varint(root);
        w.into_vec()
    }

    /// Полоса босса дракона: розовая, сплошная, с музыкой и туманом.
    pub fn boss_add(uuid: u128, name: &Text, progress: f32) -> Vec<u8> {
        const PINK: i32 = 0;
        const WHOLE: i32 = 0;
        const MUSIC: u8 = 2;
        const FOG: u8 = 4;
        boss_bar(uuid, &name.tag(), progress, PINK, WHOLE, MUSIC | FOG)
    }

    /// Показывает полосу босса.
    pub fn boss_bar(
        uuid: u128,
        name: &Tag,
        progress: f32,
        color: i32,
        overlay: i32,
        flags: u8,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::BOSS_EVENT);
        w.uuid(uuid);
        w.varint(0);
        w.nbt(name);
        w.f32(progress);
        w.varint(color);
        w.varint(overlay);
        w.u8(flags);
        w.into_vec()
    }

    pub fn boss_name(uuid: u128, name: &Tag) -> Vec<u8> {
        let mut w = Writer::packet(id::BOSS_EVENT);
        w.uuid(uuid);
        w.varint(3);
        w.nbt(name);
        w.into_vec()
    }

    pub fn boss_style(uuid: u128, color: i32, overlay: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::BOSS_EVENT);
        w.uuid(uuid);
        w.varint(4);
        w.varint(color);
        w.varint(overlay);
        w.into_vec()
    }

    pub fn boss_remove(uuid: u128) -> Vec<u8> {
        let mut w = Writer::packet(id::BOSS_EVENT);
        w.uuid(uuid);
        w.varint(1);
        w.into_vec()
    }

    pub fn boss_progress(uuid: u128, progress: f32) -> Vec<u8> {
        let mut w = Writer::packet(id::BOSS_EVENT);
        w.uuid(uuid);
        w.varint(2);
        w.f32(progress);
        w.into_vec()
    }

    /// Сообщение с готовым компонентом.
    pub fn system_chat_tag(text: &Tag, overlay: bool) -> Vec<u8> {
        let mut w = Writer::packet(id::SYSTEM_CHAT);
        w.nbt(text);
        w.bool(overlay);
        w.into_vec()
    }

    fn component(id: i32, text: &Tag) -> Vec<u8> {
        let mut w = Writer::packet(id);
        w.nbt(text);
        w.into_vec()
    }

    pub fn title_text(text: &Tag) -> Vec<u8> {
        component(id::SET_TITLE_TEXT, text)
    }

    pub fn subtitle_text(text: &Tag) -> Vec<u8> {
        component(id::SET_SUBTITLE_TEXT, text)
    }

    pub fn action_bar_text(text: &Tag) -> Vec<u8> {
        component(id::SET_ACTION_BAR_TEXT, text)
    }

    /// Появление, показ и угасание заголовка в тиках.
    pub fn titles_animation(fade_in: i32, stay: i32, fade_out: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_TITLES_ANIMATION);
        w.i32(fade_in);
        w.i32(stay);
        w.i32(fade_out);
        w.into_vec()
    }

    /// Убирает заголовок; `reset` возвращает и времена.
    pub fn clear_titles(reset: bool) -> Vec<u8> {
        let mut w = Writer::packet(id::CLEAR_TITLES);
        w.bool(reset);
        w.into_vec()
    }

    pub fn stop_sound(source: Option<i32>, sound: Option<&str>) -> Vec<u8> {
        let mut w = Writer::packet(id::STOP_SOUND);
        w.u8(u8::from(source.is_some()) | u8::from(sound.is_some()) << 1);
        if let Some(source) = source {
            w.varint(source);
        }
        if let Some(sound) = sound {
            w.string(sound);
        }
        w.into_vec()
    }

    /// Звук по имени, которого нет в реестре: клиент берет его из своих ресурсов.
    pub fn named_sound(
        sound: &str,
        source: i32,
        position: [f64; 3],
        volume: f32,
        pitch: f32,
        seed: i64,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::SOUND);
        // ноль: звук описан прямо здесь, имя и без своей дальности
        w.varint(0);
        w.string(sound);
        w.bool(false);
        w.varint(source);
        for axis in position {
            w.i32((axis * 8.0) as i32);
        }
        w.f32(volume);
        w.f32(pitch);
        w.i64(seed);
        w.into_vec()
    }

    pub fn system_chat(text: &Text, overlay: bool) -> Vec<u8> {
        let mut w = Writer::packet(id::SYSTEM_CHAT);
        w.nbt(&text.tag());
        w.bool(overlay);
        w.into_vec()
    }

    pub struct PlayerInfo<'a> {
        pub uuid: u128,
        pub name: &'a str,
        pub game_mode: i32,
        pub latency: i32,
        pub properties: &'a [super::Property],
    }

    /// Добавление игроков в список: профиль, режим, видимость, пинг (все действия сразу).
    pub fn player_info_add(players: &[PlayerInfo]) -> Vec<u8> {
        let mut w = Writer::packet(id::PLAYER_INFO_UPDATE);
        w.u8(0xFF);
        w.varint(players.len() as i32);
        for p in players {
            w.uuid(p.uuid);
            w.string(p.name);
            super::properties(&mut w, p.properties);
            w.bool(false); // сессия чата
            w.varint(p.game_mode);
            w.bool(true); // в списке
            w.varint(p.latency);
            w.bool(false); // отображаемое имя
            w.varint(0); // порядок
            w.bool(true); // шляпа
        }
        w.into_vec()
    }

    /// Новый режим игрока в списке (действие `UPDATE_GAME_MODE`).
    pub fn player_info_game_mode(uuid: u128, game_mode: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::PLAYER_INFO_UPDATE);
        w.u8(0x04);
        w.varint(1);
        w.uuid(uuid);
        w.varint(game_mode);
        w.into_vec()
    }

    /// Трещины на блоке, который копает `entity_id`: стадии 0..9, остальное их убирает.
    pub fn block_destruction(entity_id: i32, pos: (i32, i32, i32), stage: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::BLOCK_DESTRUCTION);
        w.varint(entity_id);
        w.position(pos.0, pos.1, pos.2);
        w.u8(stage as u8);
        w.into_vec()
    }

    pub fn player_info_remove(uuids: &[u128]) -> Vec<u8> {
        let mut w = Writer::packet(id::PLAYER_INFO_REMOVE);
        w.varint(uuids.len() as i32);
        for &u in uuids {
            w.uuid(u);
        }
        w.into_vec()
    }

    /// Свет изменившихся секций чанка.
    pub fn light_update(x: i32, z: i32, light: &Light) -> Vec<u8> {
        let mut w = Writer::packet(id::LIGHT_UPDATE);
        w.varint(x);
        w.varint(z);
        light.write(&mut w);
        w.into_vec()
    }

    /// Звук и частицы события мира (`LevelEvent`); 2001: разрушение блока, `data` его состояние.
    /// Новые данные блока-сущности.
    pub fn block_entity_data(position: (i32, i32, i32), kind: i32, tag: &Tag) -> Vec<u8> {
        let mut w = Writer::packet(id::BLOCK_ENTITY_DATA);
        w.position(position.0, position.1, position.2);
        w.varint(kind);
        w.nbt(tag);
        w.into_vec()
    }

    /// Новые биомы готовых чанков: место и контейнеры биомов всех секций подряд.
    pub fn chunks_biomes(chunks: &[((i32, i32), Vec<u8>)]) -> Vec<u8> {
        let mut w = Writer::packet(id::CHUNKS_BIOMES);
        w.varint(chunks.len() as i32);
        for ((x, z), biomes) in chunks {
            let packed = u64::from(*x as u32) | u64::from(*z as u32) << 32;
            w.i64(packed as i64);
            w.byte_array(biomes);
        }
        w.into_vec()
    }

    /// Как клиент показывает число табло (`NumberFormat`), в порядке номеров реестра.
    #[derive(Debug, Clone, Copy)]
    pub enum NumberFormat<'a> {
        Blank,
        Styled(&'a Tag),
        Fixed(&'a Tag),
    }

    fn number_format(w: &mut Writer, format: Option<NumberFormat<'_>>) {
        w.bool(format.is_some());
        match format {
            Some(NumberFormat::Blank) => w.varint(0),
            Some(NumberFormat::Styled(style)) => {
                w.varint(1);
                w.nbt(style);
            }
            Some(NumberFormat::Fixed(text)) => {
                w.varint(2);
                w.nbt(text);
            }
            None => {}
        }
    }

    /// Цель табло: 0 завести, 1 убрать, 2 изменить.
    pub fn set_objective(
        name: &str,
        method: u8,
        display: &Tag,
        hearts: bool,
        format: Option<NumberFormat<'_>>,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_OBJECTIVE);
        w.string(name);
        w.u8(method);
        if method != 1 {
            w.nbt(display);
            w.varint(i32::from(hearts));
            number_format(&mut w, format);
        }
        w.into_vec()
    }

    /// Что показывать на месте `slot`; пустое имя убирает.
    pub fn set_display_objective(slot: i32, name: &str) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_DISPLAY_OBJECTIVE);
        w.varint(slot);
        w.string(name);
        w.into_vec()
    }

    pub fn set_score(
        owner: &str,
        objective: &str,
        value: i32,
        display: Option<&Tag>,
        format: Option<NumberFormat<'_>>,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_SCORE);
        w.string(owner);
        w.string(objective);
        w.varint(value);
        w.bool(display.is_some());
        if let Some(display) = display {
            w.nbt(display);
        }
        number_format(&mut w, format);
        w.into_vec()
    }

    /// Без цели стирает все счета владельца.
    pub fn reset_score(owner: &str, objective: Option<&str>) -> Vec<u8> {
        let mut w = Writer::packet(id::RESET_SCORE);
        w.string(owner);
        w.bool(objective.is_some());
        if let Some(objective) = objective {
            w.string(objective);
        }
        w.into_vec()
    }

    /// Свойства команды игроков.
    pub struct TeamParameters<'a> {
        pub display: &'a Tag,
        pub prefix: &'a Tag,
        pub suffix: &'a Tag,
        pub name_tag: i32,
        pub collision: i32,
        pub color: Option<i32>,
        pub options: u8,
    }

    /// Команда игроков: 0 завести, 1 убрать, 2 изменить, 3 принять участников, 4 отпустить.
    pub fn set_player_team(
        name: &str,
        method: u8,
        parameters: Option<TeamParameters<'_>>,
        players: &[&str],
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_PLAYER_TEAM);
        w.string(name);
        w.u8(method);
        if let Some(team) = parameters {
            w.nbt(team.display);
            w.nbt(team.prefix);
            w.nbt(team.suffix);
            w.varint(team.name_tag);
            w.varint(team.collision);
            w.bool(team.color.is_some());
            if let Some(color) = team.color {
                w.varint(color);
            }
            w.u8(team.options);
        }
        if matches!(method, 0 | 3 | 4) {
            w.varint(players.len() as i32);
            for player in players {
                w.string(player);
            }
        }
        w.into_vec()
    }

    pub fn level_event(event: i32, position: (i32, i32, i32), data: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::LEVEL_EVENT);
        w.i32(event);
        w.position(position.0, position.1, position.2);
        w.i32(data);
        w.bool(false);
        w.into_vec()
    }

    /// Событие, которое слышно всему серверу (`ServerLevel.globalLevelEvent`).
    pub fn global_level_event(event: i32, position: (i32, i32, i32), data: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::LEVEL_EVENT);
        w.i32(event);
        w.position(position.0, position.1, position.2);
        w.i32(data);
        w.bool(true);
        w.into_vec()
    }

    pub fn block_update(position: (i32, i32, i32), state: u32) -> Vec<u8> {
        let mut w = Writer::packet(id::BLOCK_UPDATE);
        w.position(position.0, position.1, position.2);
        w.varint(state as i32);
        w.into_vec()
    }

    /// Несколько блоков одной секции `(x, y, z)`: позиция и новое состояние каждого.
    pub fn section_blocks_update(
        (x, y, z): (i32, i32, i32),
        changes: &[((i32, i32, i32), u32)],
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::SECTION_BLOCKS_UPDATE);
        let section = (i64::from(x) & 0x3F_FFFF) << 42
            | (i64::from(z) & 0x3F_FFFF) << 20
            | (i64::from(y) & 0xF_FFFF);
        w.i64(section);
        w.varint(changes.len() as i32);
        for &((x, y, z), state) in changes {
            let at = ((x & 15) << 8) | ((z & 15) << 4) | (y & 15);
            w.varlong(i64::from(state) << 12 | i64::from(at));
        }
        w.into_vec()
    }

    pub fn block_changed_ack(sequence: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::BLOCK_CHANGED_ACK);
        w.varint(sequence);
        w.into_vec()
    }

    /// Пакеты между двумя разделителями клиент применяет за один тик.
    pub fn bundle_delimiter() -> Vec<u8> {
        Writer::packet(id::BUNDLE_DELIMITER).into_vec()
    }

    pub struct AddEntity {
        pub entity_id: i32,
        pub uuid: u128,
        /// Номер в реестре типов сущностей.
        pub kind: i32,
        pub position: [f64; 3],
        pub velocity: [f64; 3],
        /// Углы в 1/256 оборота.
        pub pitch: u8,
        pub yaw: u8,
        pub head_yaw: u8,
        /// Поле данных появления: у падающего блока номер его состояния.
        pub data: i32,
    }

    pub fn add_entity(e: &AddEntity) -> Vec<u8> {
        let mut w = Writer::packet(id::ADD_ENTITY);
        w.varint(e.entity_id);
        w.uuid(e.uuid);
        w.varint(e.kind);
        for v in e.position {
            w.f64(v);
        }
        w.lp_vec3(e.velocity);
        w.u8(e.pitch);
        w.u8(e.yaw);
        w.u8(e.head_yaw);
        w.varint(e.data);
        w.into_vec()
    }

    /// Смещение от прошлой разосланной точки в долях 1/4096 блока и поворот, если они менялись.
    pub fn move_entity(
        entity_id: i32,
        delta: Option<[i16; 3]>,
        rotation: Option<(u8, u8)>,
        on_ground: bool,
    ) -> Vec<u8> {
        let mut w = Writer::packet(match (delta, rotation) {
            (Some(_), Some(_)) => id::MOVE_ENTITY_POS_ROT,
            (Some(_), None) => id::MOVE_ENTITY_POS,
            (None, _) => id::MOVE_ENTITY_ROT,
        });
        w.varint(entity_id);
        for v in delta.into_iter().flatten() {
            w.i16(v);
        }
        if let Some((yaw, pitch)) = rotation {
            w.u8(yaw);
            w.u8(pitch);
        }
        w.bool(on_ground);
        w.into_vec()
    }

    /// Место и поворот целиком (когда смещение не помещается в пакет и время от времени).
    pub fn entity_position_sync(
        entity_id: i32,
        position: [f64; 3],
        speed: [f64; 3],
        rotation: (f32, f32),
        on_ground: bool,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::ENTITY_POSITION_SYNC);
        w.varint(entity_id);
        for v in position.into_iter().chain(speed) {
            w.f64(v);
        }
        w.f32(rotation.0);
        w.f32(rotation.1);
        w.bool(on_ground);
        w.into_vec()
    }

    pub fn rotate_head(entity_id: i32, yaw: u8) -> Vec<u8> {
        let mut w = Writer::packet(id::ROTATE_HEAD);
        w.varint(entity_id);
        w.u8(yaw);
        w.into_vec()
    }

    /// `action`: 0 взмах главной рукой, 3 второй.
    pub fn animate(entity_id: i32, action: u8) -> Vec<u8> {
        let mut w = Writer::packet(id::ANIMATE);
        w.varint(entity_id);
        w.u8(action);
        w.into_vec()
    }

    /// Поворачивает самого игрока.
    pub fn player_rotation(yaw: f32, pitch: f32) -> Vec<u8> {
        let mut w = Writer::packet(id::PLAYER_ROTATION);
        w.f32(yaw);
        w.bool(false);
        w.f32(pitch);
        w.bool(false);
        w.into_vec()
    }

    pub fn set_border_center(x: f64, z: f64) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_BORDER_CENTER);
        w.f64(x);
        w.f64(z);
        w.into_vec()
    }

    pub fn set_border_size(size: f64) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_BORDER_SIZE);
        w.f64(size);
        w.into_vec()
    }

    pub fn set_border_lerp_size(from: f64, to: f64, ticks: i64) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_BORDER_LERP_SIZE);
        w.f64(from);
        w.f64(to);
        w.varlong(ticks);
        w.into_vec()
    }

    pub fn set_border_warning_delay(time: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_BORDER_WARNING_DELAY);
        w.varint(time);
        w.into_vec()
    }

    pub fn set_border_warning_distance(blocks: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_BORDER_WARNING_DISTANCE);
        w.varint(blocks);
        w.into_vec()
    }

    pub fn ticking_state(rate: f32, frozen: bool) -> Vec<u8> {
        let mut w = Writer::packet(id::TICKING_STATE);
        w.f32(rate);
        w.bool(frozen);
        w.into_vec()
    }

    pub fn ticking_step(steps: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::TICKING_STEP);
        w.varint(steps);
        w.into_vec()
    }

    /// Чьими глазами смотрит клиент.
    pub fn set_camera(entity_id: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_CAMERA);
        w.varint(entity_id);
        w.into_vec()
    }

    /// Переход на другой сервер.
    pub fn transfer(host: &str, port: u16) -> Vec<u8> {
        let mut w = Writer::packet(id::TRANSFER);
        w.string(host);
        w.varint(i32::from(port));
        w.into_vec()
    }

    pub fn set_passengers(vehicle: i32, riders: &[i32]) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_PASSENGERS);
        w.varint(vehicle);
        w.varint(riders.len() as i32);
        for &rider in riders {
            w.varint(rider);
        }
        w.into_vec()
    }

    /// Поправка клиенту, правящему транспортом: где тот на самом деле.
    pub fn move_vehicle(position: [f64; 3], yaw: f32, pitch: f32) -> Vec<u8> {
        let mut w = Writer::packet(id::MOVE_VEHICLE);
        for v in position {
            w.f64(v);
        }
        w.f32(yaw);
        w.f32(pitch);
        w.into_vec()
    }

    pub fn remove_entities(ids: &[i32]) -> Vec<u8> {
        let mut w = Writer::packet(id::REMOVE_ENTITIES);
        w.varint(ids.len() as i32);
        for &i in ids {
            w.varint(i);
        }
        w.into_vec()
    }

    /// Предмет на земле достался тому, кто его коснулся: клиент показывает, как он летит в игрока.
    pub fn take_item_entity(item: i32, collector: i32, count: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::TAKE_ITEM_ENTITY);
        w.varint(item);
        w.varint(collector);
        w.varint(count);
        w.into_vec()
    }

    /// `flags`: фоновый (1), с частицами (2), со значком (4), только что наложен (8).
    pub fn update_mob_effect(
        entity_id: i32,
        effect: i32,
        amplifier: i32,
        duration: i32,
        flags: u8,
    ) -> Vec<u8> {
        let mut w = Writer::packet(id::UPDATE_MOB_EFFECT);
        w.varint(entity_id);
        w.varint(effect);
        w.varint(amplifier);
        w.varint(duration);
        w.u8(flags);
        w.into_vec()
    }

    pub fn remove_mob_effect(entity_id: i32, effect: i32) -> Vec<u8> {
        let mut w = Writer::packet(id::REMOVE_MOB_EFFECT);
        w.varint(entity_id);
        w.varint(effect);
        w.into_vec()
    }

    /// Атрибут целиком: основа и все добавки (имя, величина, действие).
    pub struct Attribute<'a> {
        pub id: i32,
        pub base: f64,
        pub modifiers: Vec<(&'a str, f64, u8)>,
    }

    pub fn update_attributes(entity_id: i32, attributes: &[Attribute]) -> Vec<u8> {
        let mut w = Writer::packet(id::UPDATE_ATTRIBUTES);
        w.varint(entity_id);
        w.varint(attributes.len() as i32);
        for attribute in attributes {
            w.varint(attribute.id);
            w.f64(attribute.base);
            w.varint(attribute.modifiers.len() as i32);
            for &(name, amount, operation) in &attribute.modifiers {
                w.string(name);
                w.f64(amount);
                w.varint(i32::from(operation));
            }
        }
        w.into_vec()
    }

    /// Поля данных сущностей (`SynchedEntityData`).
    pub enum EntityData {
        /// Транспорт: сколько тиков качается, в какую сторону и как сильно побит.
        HurtTime(i32),
        HurtDir(i32),
        Damage(f32),
        /// Горит ли печная вагонетка.
        CartFuel(bool),
        /// Весло лодки: 0 левое, 1 правое.
        Paddle(u8, bool),
        /// Приседание (0x02), бег (0x08) и прочие флаги.
        SharedFlags(u8),
        Pose(i32),
        /// `HumanoidArm`: 0 левая, 1 правая.
        MainHand(i32),
        /// Видимые слои скина.
        SkinParts(u8),
        /// Клетка, где начал падать падающий блок.
        FallStart((i32, i32, i32)),
        /// Что лежит на земле.
        Item(ItemStack),
        /// Запас воздуха.
        Air(i32),
        /// Рука занята предметом (0x01), и это вторая рука (0x02).
        Living(u8),
        Health(f32),
        /// Частицы эффектов: номер частицы и ее цвет, если она цветная.
        EffectParticles(Vec<(i32, Option<i32>)>),
        /// Все видимые эффекты фоновые.
        EffectAmbient(bool),
        /// Желтые сердца игрока.
        Absorption(f32),
        /// Тиков до взрыва динамита.
        Fuse(i32),
        /// Сколько опыта в сфере.
        Experience(i32),
        /// Крипер взводится (1) или остывает (-1).
        SwellDirection(i32),
        /// Заряженный крипер.
        Powered(bool),
        /// Зомби трясется: превращается в утопленника или кадавр в зомби.
        Converting(bool),
        /// Флаги лошади: приручена (0x02).
        HorseFlags(u8),
        /// Насколько приоткрыт шалкер, 0..100.
        Peek(u8),
        /// В кого упирается луч стража, номер сущности; 0 гасит.
        Beam(i32),
        /// Цвет шерсти овцы и бит стрижки.
        Wool(u8),
        /// Изголовье кровати, в которой лежат.
        SleepingPos(Option<(i32, i32, i32)>),
        /// Крит стрелы (0x01).
        ArrowFlags(u8),
        /// Стрела воткнулась в блок.
        ArrowInGround(bool),
        /// Сколько существ стрела прошивает насквозь.
        ArrowPierce(u8),
        /// "Верность" летящего трезубца.
        TridentLoyalty(u8),
        /// Блеск зачарованного трезубца.
        TridentFoil(bool),
        /// Куда тянется луч кристалла Края.
        CrystalBeam(Option<(i32, i32, i32)>),
        /// Стоит ли кристалл на подставке из коренной породы.
        CrystalBottom(bool),
        /// Детеныш.
        Baby(bool),
        /// Детеныш пиглина: у него это поле на одно дальше.
        PiglinBaby(bool),
        /// Есть ли сундук у ослика, мула или ламы.
        Chested(bool),
        /// Пчела: жало и нектар.
        BeeFlags(u8),
        /// Свинья или лавомерка: на сколько тиков рывок.
        BoostTime(i32),
        /// До какого тика злится пчела.
        BeeAnger(i64),
        /// Сила ламы: столько столбцов в ее сундуке.
        Strength(i32),
        /// Размер слизня или магмового куба.
        CubeSize(i32),
        /// Гаст раскрыл пасть перед выстрелом.
        Charging(bool),
        /// Всполох разгорелся (0x01).
        BlazeFlags(u8),
        /// Цель головы иссушителя (номер сущности, 0 нет).
        WitherTarget(u8, i32),
        /// Сколько иссушитель еще копит силы.
        WitherCharge(i32),
        /// Синий череп.
        Dangerous(bool),
        /// Тыква снежного голема (0x10) или «построен игроком» у железного (0x01).
        GolemFlags(u8),
        /// Блок в руках эндермена, ноль значит пусто.
        Carried(i32),
        /// Эндермен с целью кричит и разевает рот.
        Creepy(bool),
        /// Эндермену посмотрели в глаза.
        StaredAt(bool),
        /// Ведьма пьет.
        Drinking(bool),
        /// Прирученный: 1 сидит, 4 приручен.
        TameFlags(u8),
        Owner(Option<u128>),
        /// Цвет ошейника в поле этого номера.
        Collar(u8, i32),
        /// До какого тика волк злится.
        AngerEnd(i64),
        /// Окрас из реестра вариантов: номера поля и сериализатора зависят от вида.
        Variant {
            field: u8,
            serializer: i32,
            id: i32,
        },
        /// Сколько тиков житель мотает головой.
        Unhappy(i32),
        /// Насколько раздута фугу: 0, 1 или 2.
        PuffState(i32),
        /// Болотник без грибов.
        Sheared(bool),
        /// Зомби-житель: лечится ли и чей на нем наряд.
        Curing(bool),
        ZombieVillager {
            kind: i32,
            profession: i32,
            level: i32,
        },
        /// Край, ремесло и ступень жителя.
        Villager {
            kind: i32,
            profession: i32,
            level: i32,
        },
        /// Имя с бирки.
        CustomName(Option<Tag>),
        NameVisible(bool),
        /// Номер пойманной на крючок сущности плюс один, ноль значит никого.
        HookedEntity(i32),
        /// Клюет.
        Biting(bool),
        /// Куда смотрит рамка или картина.
        HangingDirection(i32),
        /// Что вставлено в рамку.
        Framed(Option<ItemStack>),
        FrameRotation(i32),
        /// Номер картины в реестре.
        Painting(i32),
        /// Мелкая (0x01), с руками (0x04), без плиты (0x08), метка (0x10).
        StandFlags(u8),
        /// Часть тела стойки и ее углы.
        StandPose(u8, [f32; 3]),
        /// Цвет пыли у стрелы с зельем.
        ArrowColor(i32),
        /// Флаги моба: без разума (0x01), левша (0x02), нападает (0x04).
        MobFlags(u8),
        /// Фаза дракона Края.
        DragonPhase(i32),
        /// К кому прицеплена ракета.
        RocketRider(Option<i32>),
        /// Ракета выпущена под углом, а не вверх.
        RocketAngled(bool),
        /// Радиус облака эффектов.
        CloudRadius(f32),
        /// Облако еще не действует.
        CloudWaiting(bool),
        /// Частица облака: номер, цвет или сила дыхания.
        CloudParticle {
            kind: i32,
            color: Option<i32>,
            power: Option<f32>,
        },
    }

    pub fn set_entity_data(entity_id: i32, values: &[EntityData]) -> Vec<u8> {
        // Номера типов из `EntityDataSerializers`.
        const BYTE: i32 = 0;
        const INT: i32 = 1;
        const FLOAT: i32 = 3;
        const LONG: i32 = 2;
        const VILLAGER_DATA: i32 = 18;
        const OPTIONAL_LIVING_ENTITY: i32 = 13;
        const OPTIONAL_COMPONENT: i32 = 6;
        const BOOLEAN: i32 = 8;
        const ROTATIONS: i32 = 9;
        const DIRECTION: i32 = 12;
        const PAINTING_VARIANT: i32 = 34;
        const PARTICLE: i32 = 16;
        const PARTICLES: i32 = 17;
        const ITEM_STACK: i32 = 7;
        const BLOCK_POS: i32 = 10;
        const OPTIONAL_BLOCK_POS: i32 = 11;
        const POSE: i32 = 20;
        const OPTIONAL_UNSIGNED_INT: i32 = 19;
        const HUMANOID_ARM: i32 = 42;
        // номера полей из `SynchedEntityData`, проверяются `PacketCheck`
        const CREEPER_SWELL: u8 = 16;
        const CREEPER_POWERED: u8 = 17;
        const ZOMBIE_CONVERTING: u8 = 18;
        const SHULKER_PEEK: u8 = 17;
        const HORSE_FLAGS: u8 = 18;
        const HORSE_CHEST: u8 = 19;
        const LLAMA_STRENGTH: u8 = 20;
        const GUARDIAN_TARGET: u8 = 17;
        const SHEEP_WOOL: u8 = 18;
        const CUBE_SIZE: u8 = 18;
        const GHAST_CHARGING: u8 = 16;
        const BLAZE_FLAGS: u8 = 16;
        const GOLEM_FLAGS: u8 = 16;
        const WITHER_TARGET: u8 = 16;
        const ENDERMAN_CARRIED: u8 = 16;
        const ENDERMAN_CREEPY: u8 = 17;
        const ENDERMAN_STARED: u8 = 18;
        const WITCH_DRINKING: u8 = 17;
        const HOOKED_ENTITY: u8 = 8;
        const BITING: u8 = 9;
        const OPTIONAL_BLOCK_STATE: i32 = 15;
        let mut w = Writer::packet(id::SET_ENTITY_DATA);
        w.varint(entity_id);
        for value in values {
            match *value {
                EntityData::RocketRider(rider) => {
                    w.u8(9);
                    w.varint(OPTIONAL_UNSIGNED_INT);
                    w.varint(rider.map_or(0, |id| id + 1));
                }
                EntityData::RocketAngled(angled) => {
                    w.u8(10);
                    w.varint(BOOLEAN);
                    w.bool(angled);
                }
                EntityData::DragonPhase(phase) => {
                    w.u8(16);
                    w.varint(INT);
                    w.varint(phase);
                }
                EntityData::CloudRadius(radius) => {
                    w.u8(8);
                    w.varint(FLOAT);
                    w.f32(radius);
                }
                EntityData::CloudWaiting(waiting) => {
                    w.u8(9);
                    w.varint(BOOLEAN);
                    w.bool(waiting);
                }
                EntityData::CloudParticle { kind, color, power } => {
                    w.u8(10);
                    w.varint(PARTICLE);
                    w.varint(kind);
                    if let Some(color) = color {
                        w.i32(color);
                    }
                    if let Some(power) = power {
                        w.f32(power);
                    }
                }
                EntityData::Experience(value) => {
                    w.u8(8);
                    w.varint(INT);
                    w.varint(value);
                }
                EntityData::Item(ref stack) => {
                    w.u8(8);
                    w.varint(ITEM_STACK);
                    ItemStack::write(&mut w, Some(stack));
                }
                EntityData::ArrowFlags(flags) => {
                    w.u8(8);
                    w.varint(BYTE);
                    w.u8(flags);
                }
                EntityData::TridentLoyalty(level) => {
                    w.u8(11);
                    w.varint(BYTE);
                    w.u8(level);
                }
                EntityData::TridentFoil(foil) => {
                    w.u8(12);
                    w.varint(BOOLEAN);
                    w.bool(foil);
                }
                EntityData::ArrowPierce(level) => {
                    w.u8(9);
                    w.varint(BYTE);
                    w.u8(level);
                }
                EntityData::ArrowInGround(stuck) => {
                    w.u8(10);
                    w.varint(BOOLEAN);
                    w.bool(stuck);
                }
                EntityData::HangingDirection(side) => {
                    w.u8(8);
                    w.varint(DIRECTION);
                    w.varint(side);
                }
                EntityData::TameFlags(flags) => {
                    w.u8(18);
                    w.varint(BYTE);
                    w.u8(flags);
                }
                EntityData::Owner(owner) => {
                    w.u8(19);
                    w.varint(OPTIONAL_LIVING_ENTITY);
                    w.bool(owner.is_some());
                    if let Some(owner) = owner {
                        w.uuid(owner);
                    }
                }
                EntityData::Collar(field, color) => {
                    w.u8(field);
                    w.varint(INT);
                    w.varint(color);
                }
                EntityData::AngerEnd(until) => {
                    w.u8(22);
                    w.varint(LONG);
                    w.varlong(until);
                }
                EntityData::Variant {
                    field,
                    serializer,
                    id,
                } => {
                    w.u8(field);
                    w.varint(serializer);
                    w.varint(id);
                }
                EntityData::Sheared(on) => {
                    w.u8(16);
                    w.varint(BOOLEAN);
                    w.bool(on);
                }
                EntityData::PuffState(state) => {
                    w.u8(17);
                    w.varint(INT);
                    w.varint(state);
                }
                EntityData::Curing(on) => {
                    w.u8(19);
                    w.varint(BOOLEAN);
                    w.bool(on);
                }
                EntityData::ZombieVillager {
                    kind,
                    profession,
                    level,
                } => {
                    w.u8(20);
                    w.varint(VILLAGER_DATA);
                    w.varint(kind);
                    w.varint(profession);
                    w.varint(level);
                }
                EntityData::Unhappy(ticks) => {
                    w.u8(18);
                    w.varint(INT);
                    w.varint(ticks);
                }
                EntityData::Villager {
                    kind,
                    profession,
                    level,
                } => {
                    w.u8(19);
                    w.varint(VILLAGER_DATA);
                    w.varint(kind);
                    w.varint(profession);
                    w.varint(level);
                }
                EntityData::CustomName(ref name) => {
                    w.u8(2);
                    w.varint(OPTIONAL_COMPONENT);
                    w.bool(name.is_some());
                    if let Some(name) = name {
                        w.nbt(name);
                    }
                }
                EntityData::NameVisible(visible) => {
                    w.u8(3);
                    w.varint(BOOLEAN);
                    w.bool(visible);
                }
                EntityData::Framed(ref stack) => {
                    w.u8(9);
                    w.varint(ITEM_STACK);
                    ItemStack::write(&mut w, stack.as_ref());
                }
                EntityData::FrameRotation(turns) => {
                    w.u8(10);
                    w.varint(INT);
                    w.varint(turns);
                }
                EntityData::Painting(variant) => {
                    w.u8(9);
                    w.varint(PAINTING_VARIANT);
                    // ссылка на реестр: номер со сдвигом на единицу
                    w.varint(variant + 1);
                }
                EntityData::StandFlags(flags) => {
                    w.u8(15);
                    w.varint(BYTE);
                    w.u8(flags);
                }
                EntityData::StandPose(part, angles) => {
                    w.u8(16 + part);
                    w.varint(ROTATIONS);
                    for angle in angles {
                        w.f32(angle);
                    }
                }
                EntityData::HurtTime(ticks) => {
                    w.u8(8);
                    w.varint(INT);
                    w.varint(ticks);
                }
                EntityData::HurtDir(side) => {
                    w.u8(9);
                    w.varint(INT);
                    w.varint(side);
                }
                EntityData::Damage(damage) => {
                    w.u8(10);
                    w.varint(FLOAT);
                    w.f32(damage);
                }
                EntityData::CartFuel(burning) => {
                    w.u8(13);
                    w.varint(BOOLEAN);
                    w.bool(burning);
                }
                EntityData::Paddle(side, rowing) => {
                    w.u8(11 + side);
                    w.varint(BOOLEAN);
                    w.bool(rowing);
                }
                EntityData::PiglinBaby(baby) => {
                    w.u8(17);
                    w.varint(BOOLEAN);
                    w.bool(baby);
                }
                EntityData::Baby(baby) => {
                    w.u8(16);
                    w.varint(BOOLEAN);
                    w.bool(baby);
                }
                EntityData::Charging(charging) => {
                    w.u8(GHAST_CHARGING);
                    w.varint(BOOLEAN);
                    w.bool(charging);
                }
                EntityData::GolemFlags(flags) => {
                    w.u8(GOLEM_FLAGS);
                    w.varint(BYTE);
                    w.u8(flags);
                }
                EntityData::WitherTarget(head, entity) => {
                    w.u8(WITHER_TARGET + head);
                    w.varint(INT);
                    w.varint(entity);
                }
                EntityData::WitherCharge(ticks) => {
                    w.u8(WITHER_TARGET + 3);
                    w.varint(INT);
                    w.varint(ticks);
                }
                EntityData::Dangerous(blue) => {
                    w.u8(8);
                    w.varint(BOOLEAN);
                    w.bool(blue);
                }
                EntityData::BlazeFlags(flags) => {
                    w.u8(BLAZE_FLAGS);
                    w.varint(BYTE);
                    w.u8(flags);
                }
                EntityData::Carried(state) => {
                    w.u8(ENDERMAN_CARRIED);
                    w.varint(OPTIONAL_BLOCK_STATE);
                    w.varint(state);
                }
                EntityData::Creepy(creepy) => {
                    w.u8(ENDERMAN_CREEPY);
                    w.varint(BOOLEAN);
                    w.bool(creepy);
                }
                EntityData::StaredAt(stared) => {
                    w.u8(ENDERMAN_STARED);
                    w.varint(BOOLEAN);
                    w.bool(stared);
                }
                EntityData::Drinking(drinking) => {
                    w.u8(WITCH_DRINKING);
                    w.varint(BOOLEAN);
                    w.bool(drinking);
                }
                EntityData::HookedEntity(entity) => {
                    w.u8(HOOKED_ENTITY);
                    w.varint(INT);
                    w.varint(entity);
                }
                EntityData::Biting(biting) => {
                    w.u8(BITING);
                    w.varint(BOOLEAN);
                    w.bool(biting);
                }
                EntityData::CubeSize(size) => {
                    w.u8(CUBE_SIZE);
                    w.varint(INT);
                    w.varint(size);
                }
                EntityData::MobFlags(flags) => {
                    w.u8(15);
                    w.varint(BYTE);
                    w.u8(flags);
                }
                EntityData::ArrowColor(color) => {
                    w.u8(11);
                    w.varint(INT);
                    w.varint(color);
                }
                EntityData::BoostTime(ticks) => {
                    w.u8(18);
                    w.varint(INT);
                    w.varint(ticks);
                }
                EntityData::BeeFlags(flags) => {
                    w.u8(18);
                    w.varint(BYTE);
                    w.u8(flags);
                }
                EntityData::BeeAnger(until) => {
                    w.u8(19);
                    w.varint(LONG);
                    w.varlong(until);
                }
                EntityData::Chested(chested) => {
                    w.u8(HORSE_CHEST);
                    w.varint(BOOLEAN);
                    w.bool(chested);
                }
                EntityData::Strength(strength) => {
                    w.u8(LLAMA_STRENGTH);
                    w.varint(INT);
                    w.varint(strength);
                }
                EntityData::HorseFlags(flags) => {
                    w.u8(HORSE_FLAGS);
                    w.varint(BYTE);
                    w.u8(flags);
                }
                EntityData::Peek(peek) => {
                    w.u8(SHULKER_PEEK);
                    w.varint(BYTE);
                    w.u8(peek);
                }
                EntityData::Beam(target) => {
                    w.u8(GUARDIAN_TARGET);
                    w.varint(INT);
                    w.varint(target);
                }
                EntityData::Converting(converting) => {
                    w.u8(ZOMBIE_CONVERTING);
                    w.varint(BOOLEAN);
                    w.bool(converting);
                }
                EntityData::Powered(powered) => {
                    w.u8(CREEPER_POWERED);
                    w.varint(BOOLEAN);
                    w.bool(powered);
                }
                EntityData::SwellDirection(direction) => {
                    w.u8(CREEPER_SWELL);
                    w.varint(INT);
                    w.varint(direction);
                }
                EntityData::Wool(wool) => {
                    w.u8(SHEEP_WOOL);
                    w.varint(BYTE);
                    w.u8(wool);
                }
                EntityData::SharedFlags(flags) => {
                    w.u8(0);
                    w.varint(BYTE);
                    w.u8(flags);
                }
                EntityData::Pose(pose) => {
                    w.u8(6);
                    w.varint(POSE);
                    w.varint(pose);
                }
                EntityData::MainHand(arm) => {
                    w.u8(15);
                    w.varint(HUMANOID_ARM);
                    w.varint(arm);
                }
                EntityData::SkinParts(parts) => {
                    w.u8(16);
                    w.varint(BYTE);
                    w.u8(parts);
                }
                EntityData::Air(air) => {
                    w.u8(1);
                    w.varint(INT);
                    w.varint(air);
                }
                EntityData::Living(flags) => {
                    w.u8(8);
                    w.varint(BYTE);
                    w.u8(flags);
                }
                EntityData::Fuse(ticks) => {
                    w.u8(8);
                    w.varint(INT);
                    w.varint(ticks);
                }
                EntityData::Health(health) => {
                    w.u8(9);
                    w.varint(FLOAT);
                    w.f32(health);
                }
                EntityData::EffectParticles(ref particles) => {
                    w.u8(10);
                    w.varint(PARTICLES);
                    w.varint(particles.len() as i32);
                    for &(kind, color) in particles {
                        w.varint(kind);
                        if let Some(color) = color {
                            w.i32(color);
                        }
                    }
                }
                EntityData::EffectAmbient(ambient) => {
                    w.u8(11);
                    w.varint(BOOLEAN);
                    w.bool(ambient);
                }
                EntityData::Absorption(amount) => {
                    w.u8(17);
                    w.varint(FLOAT);
                    w.f32(amount);
                }
                EntityData::FallStart((x, y, z)) => {
                    w.u8(8);
                    w.varint(BLOCK_POS);
                    w.position(x, y, z);
                }
                EntityData::CrystalBeam(pos) => {
                    w.u8(8);
                    w.varint(OPTIONAL_BLOCK_POS);
                    w.bool(pos.is_some());
                    if let Some((x, y, z)) = pos {
                        w.position(x, y, z);
                    }
                }
                EntityData::CrystalBottom(bottom) => {
                    w.u8(9);
                    w.varint(BOOLEAN);
                    w.bool(bottom);
                }
                EntityData::SleepingPos(pos) => {
                    w.u8(14);
                    w.varint(OPTIONAL_BLOCK_POS);
                    w.bool(pos.is_some());
                    if let Some((x, y, z)) = pos {
                        w.position(x, y, z);
                    }
                }
            }
        }
        w.u8(0xFF);
        w.into_vec()
    }

    /// Вещи в руках: (`EquipmentSlot`, номер предмета и количество).
    pub fn set_equipment(entity_id: i32, slots: &[(u8, Option<ItemStack>)]) -> Vec<u8> {
        let mut w = Writer::packet(id::SET_EQUIPMENT);
        w.varint(entity_id);
        for (i, (slot, item)) in slots.iter().enumerate() {
            let more = if i + 1 < slots.len() { 0x80 } else { 0 };
            w.u8(slot | more);
            ItemStack::write(&mut w, item.as_ref());
        }
        w.into_vec()
    }
}
