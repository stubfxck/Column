//! Карты (`MapItemSavedData`): пиксели 128x128, значки, баннеры и рамки. Карты общие на все
//! измерения и лежат в `data/minecraft/maps`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use column_protocol::clientbound::play::{self, MapIcon, MapPatch};
use column_storage::WorldDir;
use column_worldgen::nbt::Tag;

use crate::items::{Items, Stack};

/// Сторона карты в пикселях.
pub const SIZE: usize = 128;
/// Сколько значков, занимающих место, помещается на карте.
const ICON_LIMIT: usize = 256;

/// Вид значка из реестра `map_decoration_type`.
pub struct Kind {
    pub name: &'static str,
    /// Цвет предмета карты с такой меткой.
    pub color: Option<i32>,
    /// Занимает место в пределе значков.
    counted: bool,
}

const fn kind(name: &'static str, color: Option<i32>, counted: bool) -> Kind {
    Kind {
        name,
        color,
        counted,
    }
}

const LIGHT_GRAY: Option<i32> = Some(10066329);

/// В порядке регистрации: номер в списке и есть номер в реестре.
pub static KINDS: [Kind; 35] = [
    kind("player", None, true),
    kind("frame", None, true),
    kind("red_marker", None, true),
    kind("blue_marker", None, true),
    kind("target_x", None, false),
    kind("target_point", None, false),
    kind("player_off_map", None, true),
    kind("player_off_limits", None, true),
    kind("mansion", Some(5393476), false),
    kind("monument", Some(3830373), false),
    kind("banner_white", None, true),
    kind("banner_orange", None, true),
    kind("banner_magenta", None, true),
    kind("banner_light_blue", None, true),
    kind("banner_yellow", None, true),
    kind("banner_lime", None, true),
    kind("banner_pink", None, true),
    kind("banner_gray", None, true),
    kind("banner_light_gray", None, true),
    kind("banner_cyan", None, true),
    kind("banner_purple", None, true),
    kind("banner_blue", None, true),
    kind("banner_brown", None, true),
    kind("banner_green", None, true),
    kind("banner_red", None, true),
    kind("banner_black", None, true),
    kind("red_x", None, false),
    kind("village_desert", LIGHT_GRAY, false),
    kind("village_plains", LIGHT_GRAY, false),
    kind("village_savanna", LIGHT_GRAY, false),
    kind("village_snowy", LIGHT_GRAY, false),
    kind("village_taiga", LIGHT_GRAY, false),
    kind("jungle_temple", LIGHT_GRAY, false),
    kind("swamp_hut", LIGHT_GRAY, false),
    kind("trial_chambers", Some(12741452), false),
];

pub const PLAYER: usize = 0;
const FRAME: usize = 1;
const PLAYER_OFF_MAP: usize = 6;
const PLAYER_OFF_LIMITS: usize = 7;
const FIRST_BANNER: usize = 10;

/// Цвета красителей в порядке их номеров.
pub const DYES: [&str; 16] = [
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

pub fn kind_of(name: &str) -> Option<usize> {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    KINDS.iter().position(|k| k.name == name)
}

#[derive(Clone, PartialEq)]
struct Icon {
    kind: usize,
    x: i8,
    y: i8,
    rotation: u8,
    name: Option<Tag>,
}

#[derive(Clone, PartialEq)]
pub struct Banner {
    pub pos: (i32, i32, i32),
    /// Номер красителя в [`DYES`].
    pub color: usize,
    pub name: Option<Tag>,
}

impl Banner {
    fn key(&self) -> String {
        let (x, y, z) = self.pos;
        format!("banner-{x},{y},{z}")
    }
}

#[derive(Clone, PartialEq)]
pub struct Frame {
    pub pos: (i32, i32, i32),
    pub rotation: i32,
    pub entity: i32,
}

impl Frame {
    fn key(pos: (i32, i32, i32)) -> String {
        format!("frame-{},{},{}", pos.0, pos.1, pos.2)
    }
}

/// Кому карта рассылается и что он еще не получил.
struct Holder {
    /// Прямоугольник изменившихся пикселей: левый верхний и правый нижний.
    dirty: Option<[u8; 4]>,
    icons_dirty: bool,
    icon_sends: u32,
    step: u32,
}

impl Default for Holder {
    fn default() -> Self {
        let last = (SIZE - 1) as u8;
        Self {
            dirty: Some([0, 0, last, last]),
            icons_dirty: true,
            icon_sends: 0,
            step: 0,
        }
    }
}

pub struct Map {
    pub dimension: String,
    pub center: [i32; 2],
    pub scale: u8,
    pub tracking: bool,
    pub unlimited: bool,
    pub locked: bool,
    pub colors: Vec<u8>,
    banners: BTreeMap<String, Banner>,
    frames: BTreeMap<String, Frame>,
    /// Значки в порядке появления.
    icons: Vec<(String, Icon)>,
    holders: BTreeMap<u64, Holder>,
    changed: bool,
}

impl Map {
    fn empty(dimension: &str, center: [i32; 2], scale: u8) -> Self {
        Self {
            dimension: dimension.to_string(),
            center,
            scale,
            tracking: true,
            unlimited: false,
            locked: false,
            colors: vec![0; SIZE * SIZE],
            banners: BTreeMap::new(),
            frames: BTreeMap::new(),
            icons: Vec::new(),
            holders: BTreeMap::new(),
            changed: true,
        }
    }

    /// `createFresh`: карта выравнивается по сетке своего масштаба.
    pub fn fresh(
        dimension: &str,
        x: f64,
        z: f64,
        scale: u8,
        tracking: bool,
        unlimited: bool,
    ) -> Self {
        let size = SIZE as i32 * (1 << scale);
        let center = [x, z].map(|v| {
            let area = ((v + 64.0) / f64::from(size)).floor() as i32;
            area * size + size / 2 - 64
        });
        Self {
            tracking,
            unlimited,
            ..Self::empty(dimension, center, scale)
        }
    }

    /// Та же местность вдвое мельче: пустая, чертится заново.
    pub fn scaled(&self) -> Self {
        let [x, z] = self.center.map(f64::from);
        let scale = (self.scale + 1).min(4);
        Self::fresh(&self.dimension, x, z, scale, self.tracking, self.unlimited)
    }

    /// Копия, которая больше не меняется.
    pub fn locked_copy(&self) -> Self {
        Self {
            tracking: self.tracking,
            unlimited: self.unlimited,
            locked: true,
            colors: self.colors.clone(),
            banners: self.banners.clone(),
            icons: self.icons.clone(),
            ..Self::empty(&self.dimension, self.center, self.scale)
        }
    }

    pub fn set_color(&mut self, x: usize, y: usize, color: u8) {
        self.colors[x + y * SIZE] = color;
        self.changed = true;
        let (x, y) = (x as u8, y as u8);
        for holder in self.holders.values_mut() {
            holder.dirty = Some(match holder.dirty {
                Some([a, b, c, d]) => [a.min(x), b.min(y), c.max(x), d.max(y)],
                None => [x, y, x, y],
            });
        }
    }

    pub fn update_color(&mut self, x: usize, y: usize, color: u8) -> bool {
        let differs = self.colors[x + y * SIZE] != color;
        if differs {
            self.set_color(x, y, color);
        }
        differs
    }

    pub fn hold(&mut self, holder: u64) {
        self.holders.entry(holder).or_default();
    }

    /// Игрок больше не держит карту.
    pub fn release(&mut self, holder: u64, name: &str) {
        self.holders.remove(&holder);
        self.remove_icon(name);
    }

    /// Есть ли на карте метка постройки (`isExplorationMap`): такие значки цветные.
    pub fn has_target(&self) -> bool {
        let mut icons = self.icons.iter();
        icons.any(|(_, i)| KINDS[i.kind].color.is_some())
    }

    pub fn holders(&self) -> usize {
        self.holders.len()
    }

    /// Очередной шаг черчения этого игрока: чертится каждая шестнадцатая колонка.
    pub fn step(&mut self, holder: u64) -> u32 {
        let holder = self.holders.entry(holder).or_default();
        holder.step = holder.step.wrapping_add(1);
        holder.step
    }

    fn icons_changed(&mut self) {
        for holder in self.holders.values_mut() {
            holder.icons_dirty = true;
        }
    }

    pub fn remove_icon(&mut self, key: &str) {
        if let Some(at) = self.icons.iter().position(|(k, _)| k == key) {
            self.icons.remove(at);
            self.icons_changed();
        }
    }

    pub fn has_icon(&self, key: &str) -> bool {
        self.icons.iter().any(|(k, _)| k == key)
    }

    pub fn over_limit(&self) -> bool {
        let counted = self.icons.iter().filter(|(_, i)| KINDS[i.kind].counted);
        counted.count() >= ICON_LIMIT
    }

    /// Поворот значка в шестнадцатых долях круга. В Нижнем мире стрелка крутится сама.
    fn rotation(&self, yaw: f64, time: Option<i64>) -> u8 {
        match time {
            Some(time) if self.dimension == "minecraft:the_nether" => {
                let s = (time / 10) as i32;
                let mixed = s
                    .wrapping_mul(s)
                    .wrapping_mul(34187121)
                    .wrapping_add(s.wrapping_mul(121));
                ((mixed >> 15) & 15) as u8
            }
            _ => {
                let turned = if yaw < 0.0 { yaw - 8.0 } else { yaw + 8.0 };
                ((turned * 16.0 / 360.0) as i32 as u8) & 15
            }
        }
    }

    /// `addDecoration`: значок в мировых координатах, вне карты прижимается к краю или
    /// пропадает. `time` нет у значков, прочитанных с диска.
    #[allow(clippy::too_many_arguments)]
    pub fn add_icon(
        &mut self,
        key: &str,
        kind: usize,
        x: f64,
        z: f64,
        yaw: f64,
        name: Option<Tag>,
        time: Option<i64>,
    ) {
        let scaling = f64::from(1u32 << self.scale);
        let dx = ((x - f64::from(self.center[0])) as f32) / scaling as f32;
        let dz = ((z - f64::from(self.center[1])) as f32) / scaling as f32;
        let clamp = |d: f32| match d {
            d if d <= -63.0 => -128,
            d if d >= 63.0 => 127,
            d => (f64::from(d * 2.0) + 0.5) as i8,
        };
        let inside = dx.abs() <= 63.0 && dz.abs() <= 63.0;
        let shown = if kind == PLAYER {
            if inside {
                Some((PLAYER, self.rotation(yaw, time)))
            } else if dx.abs() < 320.0 && dz.abs() < 320.0 {
                Some((PLAYER_OFF_MAP, 0))
            } else {
                self.unlimited.then_some((PLAYER_OFF_LIMITS, 0))
            }
        } else {
            (inside || self.unlimited).then(|| (kind, self.rotation(yaw, time)))
        };
        let Some((kind, rotation)) = shown else {
            self.remove_icon(key);
            return;
        };
        let icon = Icon {
            kind,
            x: clamp(dx),
            y: clamp(dz),
            rotation,
            name,
        };
        match self.icons.iter_mut().find(|(k, _)| k == key) {
            Some((_, old)) if *old == icon => return,
            Some((_, old)) => *old = icon,
            None => self.icons.push((key.to_string(), icon)),
        }
        self.icons_changed();
    }

    /// Щелчок картой по баннеру ставит или снимает его метку; `false`: ничего не вышло.
    pub fn toggle_banner(&mut self, banner: Banner, time: i64) -> bool {
        let (x, z) = (f64::from(banner.pos.0) + 0.5, f64::from(banner.pos.2) + 0.5);
        let scaling = f64::from(1u32 << self.scale);
        let inside = [(x, self.center[0]), (z, self.center[1])]
            .iter()
            .all(|&(v, c)| ((v - f64::from(c)) / scaling).abs() <= 63.0);
        if !inside {
            return false;
        }
        let key = banner.key();
        if self.banners.get(&key) == Some(&banner) {
            self.banners.remove(&key);
            self.remove_icon(&key);
        } else if !self.over_limit() {
            let kind = FIRST_BANNER + banner.color;
            self.add_icon(&key, kind, x, z, 180.0, banner.name.clone(), Some(time));
            self.banners.insert(key, banner);
        } else {
            return false;
        }
        self.changed = true;
        true
    }

    /// Метки баннеров в колонке `(x, z)`, которых там больше нет или которые изменились.
    pub fn check_banners(
        &mut self,
        x: i32,
        z: i32,
        now: impl Fn((i32, i32, i32)) -> Option<Banner>,
    ) {
        if self.banners.is_empty() {
            return;
        }
        let gone: Vec<String> = self
            .banners
            .iter()
            .filter(|(_, b)| b.pos.0 == x && b.pos.2 == z && now(b.pos).as_ref() != Some(*b))
            .map(|(key, _)| key.clone())
            .collect();
        for key in gone {
            self.banners.remove(&key);
            self.remove_icon(&key);
            self.changed = true;
        }
    }

    /// Рамка с этой картой: ее метка на самой карте.
    pub fn framed(&mut self, frame: Frame, time: i64) {
        if !self.tracking {
            return;
        }
        let spot = Frame::key(frame.pos);
        if let Some(old) = self.frames.get(&spot)
            && old.entity != frame.entity
        {
            let old = format!("frame-{}", old.entity);
            self.remove_icon(&old);
        }
        let key = format!("frame-{}", frame.entity);
        let (x, z) = (f64::from(frame.pos.0), f64::from(frame.pos.2));
        self.add_icon(
            &key,
            FRAME,
            x,
            z,
            f64::from(frame.rotation),
            None,
            Some(time),
        );
        if self.frames.get(&spot) != Some(&frame) {
            self.frames.insert(spot, frame);
            self.changed = true;
        }
    }

    pub fn unframed(&mut self, pos: (i32, i32, i32), entity: i32) {
        self.remove_icon(&format!("frame-{entity}"));
        if self.frames.remove(&Frame::key(pos)).is_some() {
            self.changed = true;
        }
    }

    /// Пакет с тем, чего этот игрок еще не видел.
    pub fn packet(&mut self, holder: u64, id: i32) -> Option<Vec<u8>> {
        let holder = self.holders.get_mut(&holder)?;
        let patch = holder.dirty.take().map(|[left, top, right, bottom]| {
            let (width, height) = (right - left + 1, bottom - top + 1);
            let mut colors = Vec::with_capacity(usize::from(width) * usize::from(height));
            for y in top..=bottom {
                let row = usize::from(y) * SIZE + usize::from(left);
                colors.extend_from_slice(&self.colors[row..row + usize::from(width)]);
            }
            MapPatch {
                x: left,
                y: top,
                width,
                height,
                colors,
            }
        });
        // значки шлются не чаще раза в пять проверок
        let mut send_icons = false;
        if holder.icons_dirty {
            send_icons = holder.icon_sends % 5 == 0;
            holder.icon_sends += 1;
            holder.icons_dirty = !send_icons;
        }
        if patch.is_none() && !send_icons {
            return None;
        }
        let icons: Option<Vec<MapIcon>> = send_icons.then(|| {
            let icons = self.icons.iter().map(|(_, i)| MapIcon {
                kind: i.kind as i32,
                x: i.x,
                y: i.y,
                rotation: i.rotation,
                name: i.name.as_ref(),
            });
            icons.collect()
        });
        Some(play::map_item_data(
            id,
            self.scale,
            self.locked,
            icons.as_deref(),
            patch.as_ref(),
        ))
    }

    fn save(&self) -> Tag {
        let text = |v: &str| Tag::String(v.to_string());
        let spot = |p: (i32, i32, i32)| Tag::IntArray(vec![p.0, p.1, p.2]);
        let field = |n: &str, v: Tag| (n.to_string(), v);
        let flag = |v: bool| Tag::Byte(i8::from(v));
        let banners = self.banners.values().map(|b| {
            let mut fields = vec![
                field("pos", spot(b.pos)),
                field("color", text(DYES[b.color])),
            ];
            fields.extend(b.name.clone().map(|n| field("name", n)));
            Tag::Compound(fields)
        });
        let frames = self.frames.values().map(|f| {
            Tag::Compound(vec![
                field("pos", spot(f.pos)),
                field("rotation", Tag::Int(f.rotation)),
                field("entity_id", Tag::Int(f.entity)),
            ])
        });
        Tag::Compound(vec![
            field("dimension", text(&self.dimension)),
            field("xCenter", Tag::Int(self.center[0])),
            field("zCenter", Tag::Int(self.center[1])),
            field("scale", Tag::Byte(self.scale as i8)),
            field("colors", Tag::ByteArray(self.colors.clone())),
            field("trackingPosition", flag(self.tracking)),
            field("unlimitedTracking", flag(self.unlimited)),
            field("locked", flag(self.locked)),
            field("banners", Tag::List(banners.collect())),
            field("frames", Tag::List(frames.collect())),
        ])
    }

    fn load(data: &Tag) -> Option<Self> {
        let int = |name: &str| data.get(name).and_then(Tag::as_int);
        let flag = |name: &str, default: bool| int(name).map_or(default, |v| v != 0);
        let spot = |tag: &Tag| match tag.get("pos") {
            Some(Tag::IntArray(p)) if p.len() == 3 => Some((p[0], p[1], p[2])),
            _ => None,
        };
        let center = [int("xCenter")?, int("zCenter")?];
        let scale = int("scale").unwrap_or(0).clamp(0, 4) as u8;
        let dimension = data.get("dimension")?.as_str()?;
        let mut map = Self::empty(dimension, center, scale);
        map.tracking = flag("trackingPosition", true);
        map.unlimited = flag("unlimitedTracking", false);
        map.locked = flag("locked", false);
        if let Some(Tag::ByteArray(colors)) = data.get("colors")
            && colors.len() == SIZE * SIZE
        {
            map.colors.clone_from(colors);
        }
        let list = |name: &str| data.get(name).and_then(Tag::as_list).unwrap_or_default();
        for entry in list("banners") {
            let Some(pos) = spot(entry) else {
                continue;
            };
            let color = entry.get("color").and_then(Tag::as_str);
            let color = DYES.iter().position(|&d| Some(d) == color).unwrap_or(0);
            let banner = Banner {
                pos,
                color,
                name: entry.get("name").cloned(),
            };
            let (x, z) = (f64::from(pos.0), f64::from(pos.2));
            let kind = FIRST_BANNER + color;
            map.add_icon(&banner.key(), kind, x, z, 180.0, banner.name.clone(), None);
            map.banners.insert(banner.key(), banner);
        }
        for entry in list("frames") {
            let (Some(pos), Some(entity)) = (spot(entry), entry.get("entity_id")) else {
                continue;
            };
            let Some(entity) = entity.as_int() else {
                continue;
            };
            let rotation = entry.get("rotation").and_then(Tag::as_int).unwrap_or(0);
            let (x, z) = (f64::from(pos.0), f64::from(pos.2));
            let key = format!("frame-{entity}");
            map.add_icon(&key, FRAME, x, z, f64::from(rotation), None, None);
            let frame = Frame {
                pos,
                rotation,
                entity,
            };
            map.frames.insert(Frame::key(pos), frame);
        }
        map.changed = false;
        Some(map)
    }
}

/// Условия функции добычи `exploration_map`.
pub struct Exploration {
    /// Тег построек без `#`.
    pub destination: String,
    /// Вид значка из [`KINDS`].
    pub decoration: usize,
    pub zoom: u8,
    /// Дальность поиска в кольцах.
    pub radius: i32,
    /// Пропускать постройки, к которым карта уже есть.
    pub skip_known: bool,
}

/// Готовая карта клада и место найденной постройки.
pub struct Explored {
    pub map: i32,
    pub x: i32,
    pub z: i32,
}

/// Как добыча получает карту клада: мир она сама не видит.
pub type Explore<'a> = dyn Fn(&Exploration) -> Option<Explored> + 'a;

/// Цвета предпросмотра (`MapColor`).
const ORANGE: u8 = 15;
const BROWN: u8 = 26;

/// `renderBiomePreviewMap`: береговые очертания по биомам, пока местность не почерчена.
/// `wet` построчно, 128x128.
pub fn preview(map: &mut Map, wet: &[bool]) {
    const LOW: u8 = 0;
    const NORMAL: u8 = 1;
    const HIGH: u8 = 2;
    const LOWEST: u8 = 3;
    let at = |x: usize, y: usize| wet[y * SIZE + x];
    for x in 1..SIZE - 1 {
        for y in 1..SIZE - 1 {
            let mut around = 0;
            for dx in 0..3 {
                for dy in 0..3 {
                    around += u32::from((dx, dy) != (1, 1) && at(x + dx - 1, y + dy - 1));
                }
            }
            let mut color = 0;
            let mut brightness = LOWEST;
            if at(x, y) {
                color = ORANGE;
                if around > 7 && y % 2 == 0 {
                    let wave = (column_worldgen::jmath::mth_sin(y as f64) * 7.0) as i32;
                    brightness = match (x as i32 + wave) / 8 % 5 {
                        0 | 4 => LOW,
                        1 | 3 => NORMAL,
                        2 => HIGH,
                        _ => LOWEST,
                    };
                } else if around > 7 {
                    color = 0;
                } else if around > 5 {
                    brightness = NORMAL;
                } else if around > 1 {
                    brightness = LOW;
                }
            } else if around > 0 {
                color = BROWN;
                brightness = if around > 3 { NORMAL } else { LOWEST };
            }
            if color != 0 {
                map.set_color(x, y, color << 2 | brightness);
            }
        }
    }
}

/// `MapPostProcessing`: что сделать с картой, когда ее забирают со стола или верстака.
pub const LOCK: i32 = 0;
pub const SCALE: i32 = 1;

/// Что верстаку и картографическому столу надо знать о карте.
pub struct Sheet {
    pub scale: u8,
    pub locked: bool,
    /// На карте метка постройки: такую на верстаке не увеличить.
    pub exploration: bool,
}

/// Номер карты в предмете (`minecraft:map_id`).
pub fn map_id(items: &Items, stack: &Stack) -> Option<i32> {
    let kind = items.component_kind("minecraft:map_id")?;
    match items.component(stack, kind) {
        (Some(wire), _) => column_protocol::wire::Reader::new(wire).varint().ok(),
        (None, saved) => saved?.as_int(),
    }
}

pub fn set_map_id(items: &Items, stack: &mut Stack, number: i32) {
    if let Some(kind) = items.component_kind("minecraft:map_id") {
        let mut wire = column_protocol::wire::Writer::default();
        wire.varint(number);
        items.set_component(stack, kind, Some((wire.into_vec(), Tag::Int(number))));
    }
}

/// Карты мира вместе с предметами: для окон, где их копируют, увеличивают и запирают.
#[derive(Clone, Copy)]
pub struct Atlas<'a> {
    pub items: &'a Items,
    pub maps: &'a Mutex<Maps>,
    pub dir: Option<&'a WorldDir>,
}

impl Atlas<'_> {
    pub fn sheet(&self, stack: &Stack) -> Option<Sheet> {
        let number = map_id(self.items, stack)?;
        let mut maps = self.maps.lock().expect("карты");
        let map = maps.get(self.dir, number)?;
        Some(Sheet {
            scale: map.scale,
            locked: map.locked,
            exploration: map.has_target(),
        })
    }

    /// `onCraftedPostProcess`: взятая карта получает новый номер, крупнее или запертой.
    pub fn finish(&self, stack: &mut Stack) {
        let Some(kind) = self.items.component_kind("minecraft:map_post_processing") else {
            return;
        };
        let wire = self.items.component(stack, kind).0;
        let Some(step) = wire.and_then(|w| column_protocol::wire::Reader::new(w).varint().ok())
        else {
            return;
        };
        self.items.set_component(stack, kind, None);
        let Some(number) = map_id(self.items, stack) else {
            return;
        };
        let mut maps = self.maps.lock().expect("карты");
        let Some(old) = maps.get(self.dir, number) else {
            return;
        };
        let new = match step {
            LOCK => old.locked_copy(),
            _ => old.scaled(),
        };
        let number = maps.add(self.dir, new);
        set_map_id(self.items, stack, number);
    }
}

/// Карты мира: читаются с диска при первом обращении.
#[derive(Default)]
pub struct Maps {
    loaded: BTreeMap<i32, Option<Map>>,
    /// Последний выданный номер.
    last: Option<i32>,
    last_changed: bool,
    /// Постройки, к которым карты уже есть: измерение и чанк начала.
    known: Option<BTreeSet<(String, i32, i32)>>,
    known_changed: bool,
}

const SPACE: &str = "minecraft";
const INDEX: &str = "maps/last_id";
/// Ваниль хранит отметку в самой постройке, ядро отдельным файлом.
const KNOWN: (&str, &str) = ("column", "explored_structures");

fn read(dir: Option<&WorldDir>, name: &str) -> Option<Tag> {
    dir?.namespace_data(SPACE, name)
        .inspect_err(|e| eprintln!("{name} не прочитан: {e}"))
        .ok()
        .flatten()
}

impl Maps {
    /// Ушедший игрок больше не держит ни одной карты, в том числе увиденной в рамке.
    pub fn release_all(&mut self, holder: u64, name: &str) {
        for map in self.loaded.values_mut().flatten() {
            if map.holders.contains_key(&holder) {
                map.release(holder, name);
            }
        }
    }

    pub fn get(&mut self, dir: Option<&WorldDir>, id: i32) -> Option<&mut Map> {
        self.loaded
            .entry(id)
            .or_insert_with(|| read(dir, &format!("maps/{id}")).and_then(|t| Map::load(&t)))
            .as_mut()
    }

    /// Новая карта под следующим свободным номером.
    pub fn add(&mut self, dir: Option<&WorldDir>, map: Map) -> i32 {
        let last = self.last.unwrap_or_else(|| {
            let saved = read(dir, INDEX);
            saved.and_then(|t| t.get("map")?.as_int()).unwrap_or(-1)
        });
        let id = last + 1;
        self.last = Some(id);
        self.last_changed = true;
        self.loaded.insert(id, Some(map));
        id
    }

    fn known_in(&mut self, dir: Option<&WorldDir>) -> &mut BTreeSet<(String, i32, i32)> {
        self.known.get_or_insert_with(|| {
            let data = dir.and_then(|dir| {
                dir.namespace_data(KNOWN.0, KNOWN.1)
                    .inspect_err(|e| eprintln!("отметки построек не прочитаны: {e}"))
                    .ok()
                    .flatten()
            });
            let entries = data.as_ref().and_then(|d| d.get("structures")?.as_list());
            let entries = entries.unwrap_or_default().iter().filter_map(|e| {
                let int = |name: &str| e.get(name)?.as_int();
                let dimension = e.get("dimension")?.as_str()?;
                Some((dimension.to_string(), int("x")?, int("z")?))
            });
            entries.collect()
        })
    }

    /// Чанки построек этого измерения, к которым карты уже есть.
    pub fn known(&mut self, dir: Option<&WorldDir>, dimension: &str) -> BTreeSet<(i32, i32)> {
        let all = self.known_in(dir).iter();
        let here = all.filter(|(d, _, _)| d == dimension);
        here.map(|&(_, x, z)| (x, z)).collect()
    }

    pub fn mark_known(&mut self, dir: Option<&WorldDir>, dimension: &str, (x, z): (i32, i32)) {
        let entry = (dimension.to_string(), x, z);
        self.known_changed |= self.known_in(dir).insert(entry);
    }

    /// Пишет изменившиеся карты.
    pub fn save(&mut self, dir: &WorldDir) {
        let write = |name: &str, data: Tag| {
            dir.save_namespace_data(SPACE, name, data)
                .inspect_err(|e| eprintln!("{name} не сохранен: {e}"))
                .is_ok()
        };
        for (id, map) in &mut self.loaded {
            if let Some(map) = map
                && map.changed
            {
                map.changed = !write(&format!("maps/{id}"), map.save());
            }
        }
        if let Some(last) = self.last
            && self.last_changed
        {
            let data = Tag::Compound(vec![("map".to_string(), Tag::Int(last))]);
            self.last_changed = !write(INDEX, data);
        }
        if let Some(known) = &self.known
            && self.known_changed
        {
            let entries = known.iter().map(|(dimension, x, z)| {
                Tag::Compound(vec![
                    ("dimension".to_string(), Tag::String(dimension.clone())),
                    ("x".to_string(), Tag::Int(*x)),
                    ("z".to_string(), Tag::Int(*z)),
                ])
            });
            let list = Tag::List(entries.collect());
            let data = Tag::Compound(vec![("structures".to_string(), list)]);
            self.known_changed = dir
                .save_namespace_data(KNOWN.0, KNOWN.1, data)
                .inspect_err(|e| eprintln!("отметки построек не сохранены: {e}"))
                .is_err();
        }
    }
}

/// Цвета состояний блоков на карте из `derived/map_colors.txt`: свой и тот, что виден сверху.
pub struct Colors(Vec<(u8, u8)>);

impl Colors {
    pub fn parse(text: &str) -> Self {
        let mut colors = Vec::new();
        for line in text.lines() {
            let mut numbers = line.split(' ').map(|v| v.parse::<usize>().unwrap_or(0));
            let mut next = || numbers.next().unwrap_or(0);
            let (own, top, count) = (next() as u8, next() as u8, next());
            colors.resize(colors.len() + count, (own, top));
        }
        Self(colors)
    }

    pub fn of(&self, state: usize) -> (u8, u8) {
        self.0.get(state).copied().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_map_snaps_to_its_grid() {
        let map = Map::fresh("minecraft:overworld", 10.0, -10.0, 0, true, false);
        assert_eq!(map.center, [0, 0]);
        let map = Map::fresh("minecraft:overworld", 500.0, -500.0, 2, true, false);
        assert_eq!(map.center, [704, -320]);
    }

    /// Квадрат воды: внутри волны оранжевого через строку, на берегу вокруг бурая кайма.
    #[test]
    fn a_preview_outlines_the_water() {
        let mut map = Map::fresh("minecraft:overworld", 0.0, 0.0, 2, true, true);
        let wet: Vec<bool> = (0..SIZE * SIZE)
            .map(|i| (20..40).contains(&(i % SIZE)) && (20..40).contains(&(i / SIZE)))
            .collect();
        preview(&mut map, &wet);
        let color = |x: usize, y: usize| map.colors[y * SIZE + x] >> 2;
        // берег снаружи и внутри, открытая вода на четных строках, пустота на нечетных и вдали
        assert_eq!([color(19, 30), color(40, 30)], [BROWN, BROWN]);
        assert_eq!([color(20, 30), color(30, 30)], [ORANGE, ORANGE]);
        assert_eq!([color(30, 31), color(10, 10)], [0, 0]);
    }

    #[test]
    fn holders_get_only_what_changed() {
        let mut map = Map::fresh("minecraft:overworld", 0.0, 0.0, 0, true, false);
        map.hold(1);
        assert!(map.packet(1, 0).is_some());
        assert!(map.packet(1, 0).is_none());
        map.set_color(3, 4, 5);
        map.set_color(5, 6, 7);
        let packet = map.packet(1, 0).unwrap();
        // 3x3 пикселя и их заголовок вместо всей карты
        assert!(packet.len() < 24, "{}", packet.len());
    }

    #[test]
    fn players_outside_the_map_stick_to_its_edge() {
        let mut map = Map::fresh("minecraft:overworld", 0.0, 0.0, 0, true, false);
        map.add_icon("a", PLAYER, 200.0, 0.0, 0.0, None, Some(0));
        assert_eq!(
            (map.icons[0].1.kind, map.icons[0].1.x),
            (PLAYER_OFF_MAP, 127)
        );
        map.add_icon("a", PLAYER, 400.0, 0.0, 0.0, None, Some(0));
        assert!(!map.has_icon("a"));
    }

    #[test]
    fn a_saved_map_reads_back() {
        let mut map = Map::fresh("minecraft:the_end", 1000.0, 2000.0, 1, false, true);
        map.set_color(127, 127, 42);
        let banner = Banner {
            pos: (map.center[0], 70, map.center[1]),
            color: 14,
            name: None,
        };
        assert!(map.toggle_banner(banner, 0));
        let read = Map::load(&map.save()).unwrap();
        assert_eq!(read.center, map.center);
        assert_eq!(read.colors, map.colors);
        assert_eq!(
            (read.scale, read.tracking, read.unlimited),
            (1, false, true)
        );
        assert!(read.has_icon(&read.banners.values().next().unwrap().key()));
    }
}
