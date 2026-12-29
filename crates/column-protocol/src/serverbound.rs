//! Входящие пакеты: разбор по состоянию соединения. Неизвестные серверу пакеты не ошибка.

use crate::Result;
use crate::ids;
use crate::item::ItemStack;
use crate::wire::Reader;

fn split(packet: &[u8]) -> Result<(i32, Reader<'_>)> {
    let mut r = Reader::new(packet);
    let id = r.varint()?;
    Ok((id, r))
}

/// Первый пакет соединения.
pub struct Intention {
    pub protocol: i32,
    pub host: String,
    pub port: u16,
    /// 1: статус, 2: вход, 3: переход с другого сервера.
    pub next: i32,
}

pub fn handshake(packet: &[u8]) -> Result<Intention> {
    let (id, mut r) = split(packet)?;
    if id != ids::handshake_sb::INTENTION {
        return Err(format!("ожидалось рукопожатие, пришел пакет {id}"));
    }
    Ok(Intention {
        protocol: r.varint()?,
        host: r.string(255)?,
        port: r.u16()?,
        next: r.varint()?,
    })
}

pub enum Status {
    Request,
    Ping(i64),
}

pub fn status(packet: &[u8]) -> Result<Status> {
    let (id, mut r) = split(packet)?;
    use ids::status_sb as sb;
    match id {
        sb::STATUS_REQUEST => Ok(Status::Request),
        sb::PING_REQUEST => Ok(Status::Ping(r.i64()?)),
        other => Err(format!("неизвестный пакет статуса {other}")),
    }
}

pub enum Login {
    Hello { name: String, uuid: u128 },
    /// Секрет и проверочные байты, зашифрованные открытым ключом сервера.
    Key { secret: Vec<u8>, token: Vec<u8> },
    Acknowledged,
    Other(i32),
}

pub fn login(packet: &[u8]) -> Result<Login> {
    let (id, mut r) = split(packet)?;
    use ids::login_sb as sb;
    Ok(match id {
        sb::HELLO => Login::Hello {
            name: r.string(16)?,
            uuid: r.uuid()?,
        },
        sb::KEY => {
            let mut array = || {
                let size = usize::try_from(r.varint()?).map_err(|_| "отрицательная длина")?;
                r.take(size).map(<[u8]>::to_vec)
            };
            let (secret, token) = (array()?, array()?);
            Login::Key { secret, token }
        }
        sb::LOGIN_ACKNOWLEDGED => Login::Acknowledged,
        other => Login::Other(other),
    })
}

/// Настройки клиента (`ClientInformation`).
#[derive(Debug, Clone)]
pub struct ClientInformation {
    pub locale: String,
    pub view_distance: i8,
    pub chat_mode: i32,
    pub chat_colors: bool,
    pub skin_parts: u8,
    pub main_hand: i32,
    pub text_filtering: bool,
    pub allow_listing: bool,
    pub particles: i32,
}

fn client_information(r: &mut Reader) -> Result<ClientInformation> {
    Ok(ClientInformation {
        locale: r.string(16)?,
        view_distance: r.i8()?,
        chat_mode: r.varint()?,
        chat_colors: r.bool()?,
        skin_parts: r.u8()?,
        main_hand: r.varint()?,
        text_filtering: r.bool()?,
        allow_listing: r.bool()?,
        particles: r.varint()?,
    })
}

pub enum Configuration {
    ClientInformation(ClientInformation),
    SelectKnownPacks(Vec<(String, String, String)>),
    Finish,
    KeepAlive(i64),
    /// Что стало с набором ресурсов (`ServerboundResourcePackPacket.Action`).
    ResourcePack(i32),
    Other(i32),
}

pub fn configuration(packet: &[u8]) -> Result<Configuration> {
    let (id, mut r) = split(packet)?;
    use ids::configuration_sb as sb;
    Ok(match id {
        sb::CLIENT_INFORMATION => Configuration::ClientInformation(client_information(&mut r)?),
        sb::SELECT_KNOWN_PACKS => {
            let n = r.varint()?;
            if !(0..=64).contains(&n) {
                return Err("слишком много наборов".into());
            }
            let packs = (0..n)
                .map(|_| Ok((r.string(32767)?, r.string(32767)?, r.string(32767)?)))
                .collect::<Result<_>>()?;
            Configuration::SelectKnownPacks(packs)
        }
        sb::FINISH_CONFIGURATION => Configuration::Finish,
        sb::KEEP_ALIVE => Configuration::KeepAlive(r.i64()?),
        sb::RESOURCE_PACK => {
            r.uuid()?;
            Configuration::ResourcePack(r.varint()?)
        }
        other => Configuration::Other(other),
    })
}

/// Действие игрока с блоком (`ServerboundPlayerActionPacket`).
pub struct PlayerAction {
    /// 0 начал копать, 1 прервал, 2 закончил.
    pub action: i32,
    pub position: (i32, i32, i32),
    pub face: u8,
    pub sequence: i32,
}

/// Щелчок по блоку предметом (`ServerboundUseItemOnPacket`).
pub struct UseItemOn {
    /// 0: основная рука, 1: вторая.
    pub hand: i32,
    pub position: (i32, i32, i32),
    /// Грань: down, up, north, south, west, east.
    pub face: i32,
    /// Точка щелчка относительно `position`.
    pub cursor: [f32; 3],
    pub inside: bool,
    pub sequence: i32,
}

/// Набранное в окне командного блока (`ServerboundSetCommandBlockPacket`).
pub struct CommandBlockEdit {
    pub position: (i32, i32, i32),
    pub command: String,
    /// 0 цепной, 1 повторяющий, 2 импульсный.
    pub mode: i32,
    pub track_output: bool,
    pub conditional: bool,
    pub automatic: bool,
}

/// Новый текст стороны таблички (`ServerboundSignUpdatePacket`).
pub struct SignUpdate {
    pub position: (i32, i32, i32),
    pub front: bool,
    pub lines: [String; 4],
}

/// Правка книги с пером или ее подписание (`ServerboundEditBookPacket`).
pub struct EditBook {
    pub slot: i32,
    pub pages: Vec<String>,
    /// Название есть только при подписании.
    pub title: Option<String>,
}

/// Щелчок предметом (`ServerboundUseItemPacket`): что под взглядом, решает сервер.
pub struct UseItem {
    /// 0: основная рука, 1: вторая.
    pub hand: i32,
    pub sequence: i32,
    pub yaw: f32,
    pub pitch: f32,
}

pub enum Play {
    AcceptTeleportation(i32),
    ChunkBatchReceived(f32),
    ClientInformation(ClientInformation),
    KeepAlive(i64),
    /// Поза: координаты и поворот, если клиент их прислал; флаги: 1 на земле, 2 уперся в стену.
    Move {
        position: Option<[f64; 3]>,
        rotation: Option<(f32, f32)>,
        flags: u8,
    },
    /// F3+F4: выбранный в переключателе режим.
    ChangeGameMode(i32),
    /// Колесико по блоку; `include_data` при зажатом Ctrl.
    PickBlock {
        position: (i32, i32, i32),
        include_data: bool,
    },
    /// Взмах рукой: 0 главной, 1 второй.
    Swing(i32),
    /// Левая кнопка по сущности: ее номер.
    Attack(i32),
    /// Правая кнопка по сущности: номер, рука и точка щелчка от ее ног.
    Interact {
        entity: i32,
        hand: i32,
        at: [f64; 3],
        /// Крадется ли щелкающий (`usingSecondaryAction`).
        sneaking: bool,
    },
    /// `ServerboundPlayerCommandPacket.Action`: 1 начал бежать, 2 перестал.
    PlayerCommand(i32),
    /// Клиент включил или выключил полет.
    Abilities {
        flying: bool,
    },
    PlayerLoaded,
    TickEnd,
    Chat(String),
    Command(String),
    /// Подсказки по Tab: номер запроса и набранная строка.
    Suggest(i32, String),
    /// Кнопка возрождения и конец титров.
    Respawn,
    /// Игрок открыл экран статистики.
    RequestStats,
    /// Оператор открыл окно правил игры.
    GameRuleValues,
    /// Правила из этого окна: имя и значение строкой.
    SetGameRules(Vec<(String, String)>),
    Action(PlayerAction),
    UseItemOn(UseItemOn),
    UseItem(UseItem),
    /// Строки из окна правки таблички.
    SignUpdate(SignUpdate),
    SetCommandBlock(CommandBlockEdit),
    /// Страницы книги с пером.
    EditBook(EditBook),
    /// Щелчок по рецепту в книге: выложить его в открытое окно.
    PlaceRecipe {
        window: i32,
        recipe: i32,
        /// С шифтом: сколько получится.
        all: bool,
    },
    /// Книгу рецептов открыли, закрыли или переключили отбор.
    RecipeBookSettings {
        book: i32,
        open: bool,
        filtering: bool,
    },
    /// Игрок посмотрел на новый рецепт в книге.
    RecipeSeen(i32),
    /// Открытая вкладка достижений; `None`, когда окно закрыли.
    SeenAdvancements(Option<String>),
    /// Эффекты, выбранные в окне маяка (`ServerboundSetBeaconPacket`).
    SetBeacon {
        primary: Option<i32>,
        secondary: Option<i32>,
    },
    /// Имя из поля наковальни.
    RenameItem(String),
    /// Выбранная строка списка сделок.
    SelectTrade(i32),
    /// Выбранная ячейка пояса.
    SetCarriedItem(i16),
    /// Предмет в ячейку инвентаря в творческом режиме; `None` очищает ячейку.
    SetCreativeSlot {
        slot: i16,
        item: Option<ItemStack>,
    },
    ContainerClick(ContainerClick),
    ContainerClose(i32),
    /// Кнопка окна, например выбор рецепта камнереза.
    ContainerButton {
        container: i32,
        button: i32,
    },
    /// Нажатые клавиши (`Input`), бит 32: приседание.
    PlayerInput(u8),
    /// Ход транспорта, которым правит сам клиент.
    MoveVehicle {
        position: [f64; 3],
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    },
    /// Какие весла гребут: левое и правое.
    PaddleBoat(bool, bool),
    Other(i32),
}

/// Что клиент считает лежащим в слоте после своего клика (`HashedStack`). Значения компонентов
/// заменены хешами, серверу хватает их типов.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    pub item: i32,
    pub count: i32,
    pub added: Vec<i32>,
    pub removed: Vec<i32>,
}

/// Клик по слоту открытого окна.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainerClick {
    pub container: i32,
    /// Номер состояния окна, какой видел клиент.
    pub state: i32,
    pub slot: i16,
    pub button: i8,
    pub input: i32,
    pub changed: Vec<(i16, Option<Claim>)>,
    pub carried: Option<Claim>,
}

fn claim(r: &mut Reader) -> Result<Option<Claim>> {
    if r.u8()? == 0 {
        return Ok(None);
    }
    let item = r.varint()?;
    let count = r.varint()?;
    let mut added = Vec::new();
    for _ in 0..limited(r.varint()?, 256)? {
        added.push(r.varint()?);
        r.i32()?;
    }
    let mut removed = Vec::new();
    for _ in 0..limited(r.varint()?, 256)? {
        removed.push(r.varint()?);
    }
    added.sort_unstable();
    removed.sort_unstable();
    Ok(Some(Claim {
        item,
        count,
        added,
        removed,
    }))
}

/// Длина списка из пакета не больше заданной.
fn limited(len: i32, most: i32) -> Result<i32> {
    if (0..=most).contains(&len) {
        Ok(len)
    } else {
        Err(format!("список из {len} элементов"))
    }
}

fn container_click(r: &mut Reader) -> Result<ContainerClick> {
    let container = r.varint()?;
    let state = r.varint()?;
    let slot = r.i16()?;
    let button = r.u8()? as i8;
    let input = r.varint()?;
    let mut changed = Vec::new();
    for _ in 0..limited(r.varint()?, 128)? {
        changed.push((r.i16()?, claim(r)?));
    }
    Ok(ContainerClick {
        container,
        state,
        slot,
        button,
        input,
        changed,
        carried: claim(r)?,
    })
}

pub fn play(packet: &[u8]) -> Result<Play> {
    let (id, mut r) = split(packet)?;
    use ids::play_sb as sb;
    let position = |r: &mut Reader| -> Result<[f64; 3]> { Ok([r.f64()?, r.f64()?, r.f64()?]) };
    let rotation = |r: &mut Reader| -> Result<(f32, f32)> { Ok((r.f32()?, r.f32()?)) };
    Ok(match id {
        sb::ACCEPT_TELEPORTATION => Play::AcceptTeleportation(r.varint()?),
        sb::CHUNK_BATCH_RECEIVED => Play::ChunkBatchReceived(r.f32()?),
        sb::CLIENT_INFORMATION => Play::ClientInformation(client_information(&mut r)?),
        sb::KEEP_ALIVE => Play::KeepAlive(r.i64()?),
        sb::MOVE_PLAYER_POS => Play::Move {
            position: Some(position(&mut r)?),
            rotation: None,
            flags: r.u8()?,
        },
        sb::MOVE_PLAYER_POS_ROT => Play::Move {
            position: Some(position(&mut r)?),
            rotation: Some(rotation(&mut r)?),
            flags: r.u8()?,
        },
        sb::MOVE_PLAYER_ROT => Play::Move {
            position: None,
            rotation: Some(rotation(&mut r)?),
            flags: r.u8()?,
        },
        sb::MOVE_PLAYER_STATUS_ONLY => Play::Move {
            position: None,
            rotation: None,
            flags: r.u8()?,
        },
        sb::PLAYER_LOADED => Play::PlayerLoaded,
        sb::CLIENT_TICK_END => Play::TickEnd,
        sb::CHAT => Play::Chat(r.string(256)?),
        // подписи сообщений в командах не проверяются, нужна сама строка
        sb::CHAT_COMMAND | sb::CHAT_COMMAND_SIGNED => Play::Command(r.string(32767)?),
        sb::COMMAND_SUGGESTION => Play::Suggest(r.varint()?, r.string(32500)?),
        // `PERFORM_RESPAWN`, `REQUEST_STATS` и `REQUEST_GAMERULE_VALUES`
        sb::CLIENT_COMMAND => match r.varint()? {
            0 => Play::Respawn,
            1 => Play::RequestStats,
            2 => Play::GameRuleValues,
            _ => Play::Other(sb::CLIENT_COMMAND),
        },
        sb::SET_GAME_RULE => {
            let count = r.varint()?;
            // правил в игре немного, длинный список это мусор
            if !(0..=256).contains(&count) {
                return Ok(Play::Other(sb::SET_GAME_RULE));
            }
            let mut rules = Vec::new();
            for _ in 0..count {
                rules.push((r.string(32767)?, r.string(32767)?));
            }
            Play::SetGameRules(rules)
        }
        sb::SET_COMMAND_BLOCK => {
            let position = r.position()?;
            let command = r.string(32767)?;
            let mode = r.varint()?;
            let flags = r.u8()?;
            Play::SetCommandBlock(CommandBlockEdit {
                position,
                command,
                mode,
                track_output: flags & 1 != 0,
                conditional: flags & 2 != 0,
                automatic: flags & 4 != 0,
            })
        }
        sb::SIGN_UPDATE => Play::SignUpdate(SignUpdate {
            position: r.position()?,
            front: r.bool()?,
            lines: [
                r.string(384)?,
                r.string(384)?,
                r.string(384)?,
                r.string(384)?,
            ],
        }),
        sb::PLACE_RECIPE => Play::PlaceRecipe {
            window: r.varint()?,
            recipe: r.varint()?,
            all: r.bool()?,
        },
        sb::RECIPE_BOOK_CHANGE_SETTINGS => Play::RecipeBookSettings {
            book: r.varint()?,
            open: r.bool()?,
            filtering: r.bool()?,
        },
        sb::RECIPE_BOOK_SEEN_RECIPE => Play::RecipeSeen(r.varint()?),
        sb::SEEN_ADVANCEMENTS => match r.varint()? {
            0 => Play::SeenAdvancements(Some(r.string(32767)?.to_string())),
            _ => Play::SeenAdvancements(None),
        },
        sb::SET_BEACON => {
            let mut chosen = || {
                Ok::<_, String>(match r.bool()? {
                    true => Some(r.varint()?),
                    false => None,
                })
            };
            Play::SetBeacon {
                primary: chosen()?,
                secondary: chosen()?,
            }
        }
        sb::EDIT_BOOK => {
            let slot = r.varint()?;
            let count = r.varint()?;
            // в книге не бывает больше сотни страниц
            if !(0..=100).contains(&count) {
                return Ok(Play::Other(sb::EDIT_BOOK));
            }
            let mut pages = Vec::new();
            for _ in 0..count {
                pages.push(r.string(1024)?.to_string());
            }
            let title = match r.bool()? {
                true => Some(r.string(32)?.to_string()),
                false => None,
            };
            Play::EditBook(EditBook { slot, pages, title })
        }
        sb::RENAME_ITEM => Play::RenameItem(r.string(32767)?.to_string()),
        sb::SELECT_TRADE => Play::SelectTrade(r.varint()?),
        sb::PLAYER_ACTION => Play::Action(PlayerAction {
            action: r.varint()?,
            position: r.position()?,
            face: r.u8()?,
            sequence: r.varint()?,
        }),
        sb::USE_ITEM_ON => {
            let hand = r.varint()?;
            let position = r.position()?;
            let face = r.varint()?;
            let cursor = [r.f32()?, r.f32()?, r.f32()?];
            let inside = r.bool()?;
            let _world_border = r.bool()?;
            Play::UseItemOn(UseItemOn {
                hand,
                position,
                face,
                cursor,
                inside,
                sequence: r.varint()?,
            })
        }
        sb::USE_ITEM => Play::UseItem(UseItem {
            hand: r.varint()?,
            sequence: r.varint()?,
            yaw: r.f32()?,
            pitch: r.f32()?,
        }),
        sb::SET_CARRIED_ITEM => Play::SetCarriedItem(r.i16()?),
        sb::SET_CREATIVE_MODE_SLOT => Play::SetCreativeSlot {
            slot: r.i16()?,
            item: ItemStack::read_untrusted(&mut r)?,
        },
        sb::CONTAINER_CLICK => Play::ContainerClick(container_click(&mut r)?),
        sb::CONTAINER_CLOSE => Play::ContainerClose(r.varint()?),
        sb::CONTAINER_BUTTON_CLICK => Play::ContainerButton {
            container: r.varint()?,
            button: r.varint()?,
        },
        sb::PLAYER_INPUT => Play::PlayerInput(r.u8()?),
        sb::MOVE_VEHICLE => Play::MoveVehicle {
            position: [r.f64()?, r.f64()?, r.f64()?],
            yaw: r.f32()?,
            pitch: r.f32()?,
            on_ground: r.bool()?,
        },
        sb::PADDLE_BOAT => Play::PaddleBoat(r.bool()?, r.bool()?),
        sb::SWING => Play::Swing(r.varint()?),
        sb::ATTACK => Play::Attack(r.varint()?),
        // присед дальше в пакете здесь не нужен
        sb::INTERACT => Play::Interact {
            entity: r.varint()?,
            hand: r.varint()?,
            at: r.lp_vec3()?,
            sneaking: r.bool()?,
        },
        sb::CHANGE_GAME_MODE => Play::ChangeGameMode(r.varint()?),
        sb::PICK_ITEM_FROM_BLOCK => Play::PickBlock {
            position: r.position()?,
            include_data: r.bool()?,
        },
        sb::PLAYER_ABILITIES => Play::Abilities {
            flying: r.u8()? & 2 != 0,
        },
        sb::PLAYER_COMMAND => {
            r.varint()?; // номер сущности игрока
            let action = r.varint()?;
            r.varint()?;
            Play::PlayerCommand(action)
        }
        other => Play::Other(other),
    })
}
