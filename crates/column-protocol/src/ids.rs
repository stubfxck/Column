//! Номера пакетов протокола 776 (Java 26.2), по состоянию соединения и направлению.
//! Сверяются с отчетом `packets.json` ванили (`tests/ids.rs`).

pub mod handshake_sb {
    pub const INTENTION: i32 = 0;
}

pub mod status_cb {
    pub const STATUS_RESPONSE: i32 = 0;
    pub const PONG_RESPONSE: i32 = 1;
}

pub mod status_sb {
    pub const STATUS_REQUEST: i32 = 0;
    pub const PING_REQUEST: i32 = 1;
}

pub mod login_cb {
    pub const LOGIN_DISCONNECT: i32 = 0;
    pub const HELLO: i32 = 1;
    pub const LOGIN_FINISHED: i32 = 2;
    pub const LOGIN_COMPRESSION: i32 = 3;
    pub const CUSTOM_QUERY: i32 = 4;
    pub const COOKIE_REQUEST: i32 = 5;
}

pub mod login_sb {
    pub const HELLO: i32 = 0;
    pub const KEY: i32 = 1;
    pub const CUSTOM_QUERY_ANSWER: i32 = 2;
    pub const LOGIN_ACKNOWLEDGED: i32 = 3;
    pub const COOKIE_RESPONSE: i32 = 4;
}

pub mod configuration_cb {
    pub const COOKIE_REQUEST: i32 = 0;
    pub const CUSTOM_PAYLOAD: i32 = 1;
    pub const DISCONNECT: i32 = 2;
    pub const FINISH_CONFIGURATION: i32 = 3;
    pub const KEEP_ALIVE: i32 = 4;
    pub const PING: i32 = 5;
    pub const RESET_CHAT: i32 = 6;
    pub const REGISTRY_DATA: i32 = 7;
    pub const RESOURCE_PACK_POP: i32 = 8;
    pub const RESOURCE_PACK_PUSH: i32 = 9;
    pub const STORE_COOKIE: i32 = 10;
    pub const TRANSFER: i32 = 11;
    pub const UPDATE_ENABLED_FEATURES: i32 = 12;
    pub const UPDATE_TAGS: i32 = 13;
    pub const SELECT_KNOWN_PACKS: i32 = 14;
    pub const CUSTOM_REPORT_DETAILS: i32 = 15;
    pub const SERVER_LINKS: i32 = 16;
    pub const CLEAR_DIALOG: i32 = 17;
    pub const SHOW_DIALOG: i32 = 18;
    pub const CODE_OF_CONDUCT: i32 = 19;
}

pub mod configuration_sb {
    pub const CLIENT_INFORMATION: i32 = 0;
    pub const COOKIE_RESPONSE: i32 = 1;
    pub const CUSTOM_PAYLOAD: i32 = 2;
    pub const FINISH_CONFIGURATION: i32 = 3;
    pub const KEEP_ALIVE: i32 = 4;
    pub const PONG: i32 = 5;
    pub const RESOURCE_PACK: i32 = 6;
    pub const SELECT_KNOWN_PACKS: i32 = 7;
    pub const CUSTOM_CLICK_ACTION: i32 = 8;
    pub const ACCEPT_CODE_OF_CONDUCT: i32 = 9;
}

pub mod play_cb {
    pub const BUNDLE_DELIMITER: i32 = 0;
    pub const ADD_ENTITY: i32 = 1;
    pub const ANIMATE: i32 = 2;
    pub const AWARD_STATS: i32 = 3;
    pub const BLOCK_CHANGED_ACK: i32 = 4;
    pub const BLOCK_DESTRUCTION: i32 = 5;
    pub const BLOCK_ENTITY_DATA: i32 = 6;
    pub const BLOCK_EVENT: i32 = 7;
    pub const BLOCK_UPDATE: i32 = 8;
    pub const BOSS_EVENT: i32 = 9;
    pub const CHANGE_DIFFICULTY: i32 = 10;
    pub const CHUNK_BATCH_FINISHED: i32 = 11;
    pub const CHUNK_BATCH_START: i32 = 12;
    pub const CHUNKS_BIOMES: i32 = 13;
    pub const CLEAR_TITLES: i32 = 14;
    pub const COMMAND_SUGGESTIONS: i32 = 15;
    pub const COMMANDS: i32 = 16;
    pub const CONTAINER_CLOSE: i32 = 17;
    pub const CONTAINER_SET_CONTENT: i32 = 18;
    pub const CONTAINER_SET_DATA: i32 = 19;
    pub const CONTAINER_SET_SLOT: i32 = 20;
    pub const COOKIE_REQUEST: i32 = 21;
    pub const COOLDOWN: i32 = 22;
    pub const CUSTOM_CHAT_COMPLETIONS: i32 = 23;
    pub const CUSTOM_PAYLOAD: i32 = 24;
    pub const DAMAGE_EVENT: i32 = 25;
    pub const DEBUG_BLOCK_VALUE: i32 = 26;
    pub const DEBUG_CHUNK_VALUE: i32 = 27;
    pub const DEBUG_ENTITY_VALUE: i32 = 28;
    pub const DEBUG_EVENT: i32 = 29;
    pub const DEBUG_SAMPLE: i32 = 30;
    pub const DELETE_CHAT: i32 = 31;
    pub const DISCONNECT: i32 = 32;
    pub const DISGUISED_CHAT: i32 = 33;
    pub const ENTITY_EVENT: i32 = 34;
    pub const ENTITY_POSITION_SYNC: i32 = 35;
    pub const EXPLODE: i32 = 36;
    pub const FORGET_LEVEL_CHUNK: i32 = 37;
    pub const GAME_EVENT: i32 = 38;
    pub const GAME_RULE_VALUES: i32 = 39;
    pub const GAME_TEST_HIGHLIGHT_POS: i32 = 40;
    pub const MOUNT_SCREEN_OPEN: i32 = 41;
    pub const HURT_ANIMATION: i32 = 42;
    pub const INITIALIZE_BORDER: i32 = 43;
    pub const KEEP_ALIVE: i32 = 44;
    pub const LEVEL_CHUNK_WITH_LIGHT: i32 = 45;
    pub const LEVEL_EVENT: i32 = 46;
    pub const LEVEL_PARTICLES: i32 = 47;
    pub const LIGHT_UPDATE: i32 = 48;
    pub const LOGIN: i32 = 49;
    pub const LOW_DISK_SPACE_WARNING: i32 = 50;
    pub const MAP_ITEM_DATA: i32 = 51;
    pub const MERCHANT_OFFERS: i32 = 52;
    pub const MOVE_ENTITY_POS: i32 = 53;
    pub const MOVE_ENTITY_POS_ROT: i32 = 54;
    pub const MOVE_MINECART_ALONG_TRACK: i32 = 55;
    pub const MOVE_ENTITY_ROT: i32 = 56;
    pub const MOVE_VEHICLE: i32 = 57;
    pub const OPEN_BOOK: i32 = 58;
    pub const OPEN_SCREEN: i32 = 59;
    pub const OPEN_SIGN_EDITOR: i32 = 60;
    pub const PING: i32 = 61;
    pub const PONG_RESPONSE: i32 = 62;
    pub const PLACE_GHOST_RECIPE: i32 = 63;
    pub const PLAYER_ABILITIES: i32 = 64;
    pub const PLAYER_CHAT: i32 = 65;
    pub const PLAYER_COMBAT_END: i32 = 66;
    pub const PLAYER_COMBAT_ENTER: i32 = 67;
    pub const PLAYER_COMBAT_KILL: i32 = 68;
    pub const PLAYER_INFO_REMOVE: i32 = 69;
    pub const PLAYER_INFO_UPDATE: i32 = 70;
    pub const PLAYER_LOOK_AT: i32 = 71;
    pub const PLAYER_POSITION: i32 = 72;
    pub const PLAYER_ROTATION: i32 = 73;
    pub const RECIPE_BOOK_ADD: i32 = 74;
    pub const RECIPE_BOOK_REMOVE: i32 = 75;
    pub const RECIPE_BOOK_SETTINGS: i32 = 76;
    pub const REMOVE_ENTITIES: i32 = 77;
    pub const REMOVE_MOB_EFFECT: i32 = 78;
    pub const RESET_SCORE: i32 = 79;
    pub const RESOURCE_PACK_POP: i32 = 80;
    pub const RESOURCE_PACK_PUSH: i32 = 81;
    pub const RESPAWN: i32 = 82;
    pub const ROTATE_HEAD: i32 = 83;
    pub const SECTION_BLOCKS_UPDATE: i32 = 84;
    pub const SELECT_ADVANCEMENTS_TAB: i32 = 85;
    pub const SERVER_DATA: i32 = 86;
    pub const SET_ACTION_BAR_TEXT: i32 = 87;
    pub const SET_BORDER_CENTER: i32 = 88;
    pub const SET_BORDER_LERP_SIZE: i32 = 89;
    pub const SET_BORDER_SIZE: i32 = 90;
    pub const SET_BORDER_WARNING_DELAY: i32 = 91;
    pub const SET_BORDER_WARNING_DISTANCE: i32 = 92;
    pub const SET_CAMERA: i32 = 93;
    pub const SET_CHUNK_CACHE_CENTER: i32 = 94;
    pub const SET_CHUNK_CACHE_RADIUS: i32 = 95;
    pub const SET_CURSOR_ITEM: i32 = 96;
    pub const SET_DEFAULT_SPAWN_POSITION: i32 = 97;
    pub const SET_DISPLAY_OBJECTIVE: i32 = 98;
    pub const SET_ENTITY_DATA: i32 = 99;
    pub const SET_ENTITY_LINK: i32 = 100;
    pub const SET_ENTITY_MOTION: i32 = 101;
    pub const SET_EQUIPMENT: i32 = 102;
    pub const SET_EXPERIENCE: i32 = 103;
    pub const SET_HEALTH: i32 = 104;
    pub const SET_HELD_SLOT: i32 = 105;
    pub const SET_OBJECTIVE: i32 = 106;
    pub const SET_PASSENGERS: i32 = 107;
    pub const SET_PLAYER_INVENTORY: i32 = 108;
    pub const SET_PLAYER_TEAM: i32 = 109;
    pub const SET_SCORE: i32 = 110;
    pub const SET_SIMULATION_DISTANCE: i32 = 111;
    pub const SET_SUBTITLE_TEXT: i32 = 112;
    pub const SET_TIME: i32 = 113;
    pub const SET_TITLE_TEXT: i32 = 114;
    pub const SET_TITLES_ANIMATION: i32 = 115;
    pub const SOUND_ENTITY: i32 = 116;
    pub const SOUND: i32 = 117;
    pub const START_CONFIGURATION: i32 = 118;
    pub const STOP_SOUND: i32 = 119;
    pub const STORE_COOKIE: i32 = 120;
    pub const SYSTEM_CHAT: i32 = 121;
    pub const TAB_LIST: i32 = 122;
    pub const TAG_QUERY: i32 = 123;
    pub const TAKE_ITEM_ENTITY: i32 = 124;
    pub const TELEPORT_ENTITY: i32 = 125;
    pub const TEST_INSTANCE_BLOCK_STATUS: i32 = 126;
    pub const TICKING_STATE: i32 = 127;
    pub const TICKING_STEP: i32 = 128;
    pub const TRANSFER: i32 = 129;
    pub const UPDATE_ADVANCEMENTS: i32 = 130;
    pub const UPDATE_ATTRIBUTES: i32 = 131;
    pub const UPDATE_MOB_EFFECT: i32 = 132;
    pub const UPDATE_RECIPES: i32 = 133;
    pub const UPDATE_TAGS: i32 = 134;
    pub const PROJECTILE_POWER: i32 = 135;
    pub const CUSTOM_REPORT_DETAILS: i32 = 136;
    pub const SERVER_LINKS: i32 = 137;
    pub const WAYPOINT: i32 = 138;
    pub const CLEAR_DIALOG: i32 = 139;
    pub const SHOW_DIALOG: i32 = 140;
}

pub mod play_sb {
    pub const ACCEPT_TELEPORTATION: i32 = 0;
    pub const ATTACK: i32 = 1;
    pub const BLOCK_ENTITY_TAG_QUERY: i32 = 2;
    pub const BUNDLE_ITEM_SELECTED: i32 = 3;
    pub const CHANGE_DIFFICULTY: i32 = 4;
    pub const CHANGE_GAME_MODE: i32 = 5;
    pub const CHAT_ACK: i32 = 6;
    pub const CHAT_COMMAND: i32 = 7;
    pub const CHAT_COMMAND_SIGNED: i32 = 8;
    pub const CHAT: i32 = 9;
    pub const CHAT_SESSION_UPDATE: i32 = 10;
    pub const CHUNK_BATCH_RECEIVED: i32 = 11;
    pub const CLIENT_COMMAND: i32 = 12;
    pub const CLIENT_TICK_END: i32 = 13;
    pub const CLIENT_INFORMATION: i32 = 14;
    pub const COMMAND_SUGGESTION: i32 = 15;
    pub const CONFIGURATION_ACKNOWLEDGED: i32 = 16;
    pub const CONTAINER_BUTTON_CLICK: i32 = 17;
    pub const CONTAINER_CLICK: i32 = 18;
    pub const CONTAINER_CLOSE: i32 = 19;
    pub const CONTAINER_SLOT_STATE_CHANGED: i32 = 20;
    pub const COOKIE_RESPONSE: i32 = 21;
    pub const CUSTOM_PAYLOAD: i32 = 22;
    pub const DEBUG_SUBSCRIPTION_REQUEST: i32 = 23;
    pub const EDIT_BOOK: i32 = 24;
    pub const ENTITY_TAG_QUERY: i32 = 25;
    pub const INTERACT: i32 = 26;
    pub const JIGSAW_GENERATE: i32 = 27;
    pub const KEEP_ALIVE: i32 = 28;
    pub const LOCK_DIFFICULTY: i32 = 29;
    pub const MOVE_PLAYER_POS: i32 = 30;
    pub const MOVE_PLAYER_POS_ROT: i32 = 31;
    pub const MOVE_PLAYER_ROT: i32 = 32;
    pub const MOVE_PLAYER_STATUS_ONLY: i32 = 33;
    pub const MOVE_VEHICLE: i32 = 34;
    pub const PADDLE_BOAT: i32 = 35;
    pub const PICK_ITEM_FROM_BLOCK: i32 = 36;
    pub const PICK_ITEM_FROM_ENTITY: i32 = 37;
    pub const PING_REQUEST: i32 = 38;
    pub const PLACE_RECIPE: i32 = 39;
    pub const PLAYER_ABILITIES: i32 = 40;
    pub const PLAYER_ACTION: i32 = 41;
    pub const PLAYER_COMMAND: i32 = 42;
    pub const PLAYER_INPUT: i32 = 43;
    pub const PLAYER_LOADED: i32 = 44;
    pub const PONG: i32 = 45;
    pub const RECIPE_BOOK_CHANGE_SETTINGS: i32 = 46;
    pub const RECIPE_BOOK_SEEN_RECIPE: i32 = 47;
    pub const RENAME_ITEM: i32 = 48;
    pub const RESOURCE_PACK: i32 = 49;
    pub const SEEN_ADVANCEMENTS: i32 = 50;
    pub const SELECT_TRADE: i32 = 51;
    pub const SET_BEACON: i32 = 52;
    pub const SET_CARRIED_ITEM: i32 = 53;
    pub const SET_COMMAND_BLOCK: i32 = 54;
    pub const SET_COMMAND_MINECART: i32 = 55;
    pub const SET_CREATIVE_MODE_SLOT: i32 = 56;
    pub const SET_GAME_RULE: i32 = 57;
    pub const SET_JIGSAW_BLOCK: i32 = 58;
    pub const SET_STRUCTURE_BLOCK: i32 = 59;
    pub const SET_TEST_BLOCK: i32 = 60;
    pub const SIGN_UPDATE: i32 = 61;
    pub const SPECTATOR_ACTION: i32 = 62;
    pub const SWING: i32 = 63;
    pub const TELEPORT_TO_ENTITY: i32 = 64;
    pub const TEST_INSTANCE_BLOCK_ACTION: i32 = 65;
    pub const USE_ITEM_ON: i32 = 66;
    pub const USE_ITEM: i32 = 67;
    pub const CUSTOM_CLICK_ACTION: i32 = 68;
}

/// Все номера с именами ванили: (состояние, направление, имя, номер).
pub const ALL: &[(&str, &str, &str, i32)] = &[
    (
        "handshake",
        "serverbound",
        "minecraft:intention",
        handshake_sb::INTENTION,
    ),
    (
        "status",
        "clientbound",
        "minecraft:status_response",
        status_cb::STATUS_RESPONSE,
    ),
    (
        "status",
        "clientbound",
        "minecraft:pong_response",
        status_cb::PONG_RESPONSE,
    ),
    (
        "status",
        "serverbound",
        "minecraft:status_request",
        status_sb::STATUS_REQUEST,
    ),
    (
        "status",
        "serverbound",
        "minecraft:ping_request",
        status_sb::PING_REQUEST,
    ),
    (
        "login",
        "clientbound",
        "minecraft:login_disconnect",
        login_cb::LOGIN_DISCONNECT,
    ),
    ("login", "clientbound", "minecraft:hello", login_cb::HELLO),
    (
        "login",
        "clientbound",
        "minecraft:login_finished",
        login_cb::LOGIN_FINISHED,
    ),
    (
        "login",
        "clientbound",
        "minecraft:login_compression",
        login_cb::LOGIN_COMPRESSION,
    ),
    (
        "login",
        "clientbound",
        "minecraft:custom_query",
        login_cb::CUSTOM_QUERY,
    ),
    (
        "login",
        "clientbound",
        "minecraft:cookie_request",
        login_cb::COOKIE_REQUEST,
    ),
    ("login", "serverbound", "minecraft:hello", login_sb::HELLO),
    ("login", "serverbound", "minecraft:key", login_sb::KEY),
    (
        "login",
        "serverbound",
        "minecraft:custom_query_answer",
        login_sb::CUSTOM_QUERY_ANSWER,
    ),
    (
        "login",
        "serverbound",
        "minecraft:login_acknowledged",
        login_sb::LOGIN_ACKNOWLEDGED,
    ),
    (
        "login",
        "serverbound",
        "minecraft:cookie_response",
        login_sb::COOKIE_RESPONSE,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:cookie_request",
        configuration_cb::COOKIE_REQUEST,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:custom_payload",
        configuration_cb::CUSTOM_PAYLOAD,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:disconnect",
        configuration_cb::DISCONNECT,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:finish_configuration",
        configuration_cb::FINISH_CONFIGURATION,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:keep_alive",
        configuration_cb::KEEP_ALIVE,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:ping",
        configuration_cb::PING,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:reset_chat",
        configuration_cb::RESET_CHAT,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:registry_data",
        configuration_cb::REGISTRY_DATA,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:resource_pack_pop",
        configuration_cb::RESOURCE_PACK_POP,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:resource_pack_push",
        configuration_cb::RESOURCE_PACK_PUSH,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:store_cookie",
        configuration_cb::STORE_COOKIE,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:transfer",
        configuration_cb::TRANSFER,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:update_enabled_features",
        configuration_cb::UPDATE_ENABLED_FEATURES,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:update_tags",
        configuration_cb::UPDATE_TAGS,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:select_known_packs",
        configuration_cb::SELECT_KNOWN_PACKS,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:custom_report_details",
        configuration_cb::CUSTOM_REPORT_DETAILS,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:server_links",
        configuration_cb::SERVER_LINKS,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:clear_dialog",
        configuration_cb::CLEAR_DIALOG,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:show_dialog",
        configuration_cb::SHOW_DIALOG,
    ),
    (
        "configuration",
        "clientbound",
        "minecraft:code_of_conduct",
        configuration_cb::CODE_OF_CONDUCT,
    ),
    (
        "configuration",
        "serverbound",
        "minecraft:client_information",
        configuration_sb::CLIENT_INFORMATION,
    ),
    (
        "configuration",
        "serverbound",
        "minecraft:cookie_response",
        configuration_sb::COOKIE_RESPONSE,
    ),
    (
        "configuration",
        "serverbound",
        "minecraft:custom_payload",
        configuration_sb::CUSTOM_PAYLOAD,
    ),
    (
        "configuration",
        "serverbound",
        "minecraft:finish_configuration",
        configuration_sb::FINISH_CONFIGURATION,
    ),
    (
        "configuration",
        "serverbound",
        "minecraft:keep_alive",
        configuration_sb::KEEP_ALIVE,
    ),
    (
        "configuration",
        "serverbound",
        "minecraft:pong",
        configuration_sb::PONG,
    ),
    (
        "configuration",
        "serverbound",
        "minecraft:resource_pack",
        configuration_sb::RESOURCE_PACK,
    ),
    (
        "configuration",
        "serverbound",
        "minecraft:select_known_packs",
        configuration_sb::SELECT_KNOWN_PACKS,
    ),
    (
        "configuration",
        "serverbound",
        "minecraft:custom_click_action",
        configuration_sb::CUSTOM_CLICK_ACTION,
    ),
    (
        "configuration",
        "serverbound",
        "minecraft:accept_code_of_conduct",
        configuration_sb::ACCEPT_CODE_OF_CONDUCT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:bundle_delimiter",
        play_cb::BUNDLE_DELIMITER,
    ),
    (
        "play",
        "clientbound",
        "minecraft:add_entity",
        play_cb::ADD_ENTITY,
    ),
    ("play", "clientbound", "minecraft:animate", play_cb::ANIMATE),
    (
        "play",
        "clientbound",
        "minecraft:award_stats",
        play_cb::AWARD_STATS,
    ),
    (
        "play",
        "clientbound",
        "minecraft:block_changed_ack",
        play_cb::BLOCK_CHANGED_ACK,
    ),
    (
        "play",
        "clientbound",
        "minecraft:block_destruction",
        play_cb::BLOCK_DESTRUCTION,
    ),
    (
        "play",
        "clientbound",
        "minecraft:block_entity_data",
        play_cb::BLOCK_ENTITY_DATA,
    ),
    (
        "play",
        "clientbound",
        "minecraft:block_event",
        play_cb::BLOCK_EVENT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:block_update",
        play_cb::BLOCK_UPDATE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:boss_event",
        play_cb::BOSS_EVENT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:change_difficulty",
        play_cb::CHANGE_DIFFICULTY,
    ),
    (
        "play",
        "clientbound",
        "minecraft:chunk_batch_finished",
        play_cb::CHUNK_BATCH_FINISHED,
    ),
    (
        "play",
        "clientbound",
        "minecraft:chunk_batch_start",
        play_cb::CHUNK_BATCH_START,
    ),
    (
        "play",
        "clientbound",
        "minecraft:chunks_biomes",
        play_cb::CHUNKS_BIOMES,
    ),
    (
        "play",
        "clientbound",
        "minecraft:clear_titles",
        play_cb::CLEAR_TITLES,
    ),
    (
        "play",
        "clientbound",
        "minecraft:command_suggestions",
        play_cb::COMMAND_SUGGESTIONS,
    ),
    (
        "play",
        "clientbound",
        "minecraft:commands",
        play_cb::COMMANDS,
    ),
    (
        "play",
        "clientbound",
        "minecraft:container_close",
        play_cb::CONTAINER_CLOSE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:container_set_content",
        play_cb::CONTAINER_SET_CONTENT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:container_set_data",
        play_cb::CONTAINER_SET_DATA,
    ),
    (
        "play",
        "clientbound",
        "minecraft:container_set_slot",
        play_cb::CONTAINER_SET_SLOT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:cookie_request",
        play_cb::COOKIE_REQUEST,
    ),
    (
        "play",
        "clientbound",
        "minecraft:cooldown",
        play_cb::COOLDOWN,
    ),
    (
        "play",
        "clientbound",
        "minecraft:custom_chat_completions",
        play_cb::CUSTOM_CHAT_COMPLETIONS,
    ),
    (
        "play",
        "clientbound",
        "minecraft:custom_payload",
        play_cb::CUSTOM_PAYLOAD,
    ),
    (
        "play",
        "clientbound",
        "minecraft:damage_event",
        play_cb::DAMAGE_EVENT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:debug/block_value",
        play_cb::DEBUG_BLOCK_VALUE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:debug/chunk_value",
        play_cb::DEBUG_CHUNK_VALUE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:debug/entity_value",
        play_cb::DEBUG_ENTITY_VALUE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:debug/event",
        play_cb::DEBUG_EVENT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:debug_sample",
        play_cb::DEBUG_SAMPLE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:delete_chat",
        play_cb::DELETE_CHAT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:disconnect",
        play_cb::DISCONNECT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:disguised_chat",
        play_cb::DISGUISED_CHAT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:entity_event",
        play_cb::ENTITY_EVENT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:entity_position_sync",
        play_cb::ENTITY_POSITION_SYNC,
    ),
    ("play", "clientbound", "minecraft:explode", play_cb::EXPLODE),
    (
        "play",
        "clientbound",
        "minecraft:forget_level_chunk",
        play_cb::FORGET_LEVEL_CHUNK,
    ),
    (
        "play",
        "clientbound",
        "minecraft:game_event",
        play_cb::GAME_EVENT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:game_rule_values",
        play_cb::GAME_RULE_VALUES,
    ),
    (
        "play",
        "clientbound",
        "minecraft:game_test_highlight_pos",
        play_cb::GAME_TEST_HIGHLIGHT_POS,
    ),
    (
        "play",
        "clientbound",
        "minecraft:mount_screen_open",
        play_cb::MOUNT_SCREEN_OPEN,
    ),
    (
        "play",
        "clientbound",
        "minecraft:hurt_animation",
        play_cb::HURT_ANIMATION,
    ),
    (
        "play",
        "clientbound",
        "minecraft:initialize_border",
        play_cb::INITIALIZE_BORDER,
    ),
    (
        "play",
        "clientbound",
        "minecraft:keep_alive",
        play_cb::KEEP_ALIVE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:level_chunk_with_light",
        play_cb::LEVEL_CHUNK_WITH_LIGHT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:level_event",
        play_cb::LEVEL_EVENT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:level_particles",
        play_cb::LEVEL_PARTICLES,
    ),
    (
        "play",
        "clientbound",
        "minecraft:light_update",
        play_cb::LIGHT_UPDATE,
    ),
    ("play", "clientbound", "minecraft:login", play_cb::LOGIN),
    (
        "play",
        "clientbound",
        "minecraft:low_disk_space_warning",
        play_cb::LOW_DISK_SPACE_WARNING,
    ),
    (
        "play",
        "clientbound",
        "minecraft:map_item_data",
        play_cb::MAP_ITEM_DATA,
    ),
    (
        "play",
        "clientbound",
        "minecraft:merchant_offers",
        play_cb::MERCHANT_OFFERS,
    ),
    (
        "play",
        "clientbound",
        "minecraft:move_entity_pos",
        play_cb::MOVE_ENTITY_POS,
    ),
    (
        "play",
        "clientbound",
        "minecraft:move_entity_pos_rot",
        play_cb::MOVE_ENTITY_POS_ROT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:move_minecart_along_track",
        play_cb::MOVE_MINECART_ALONG_TRACK,
    ),
    (
        "play",
        "clientbound",
        "minecraft:move_entity_rot",
        play_cb::MOVE_ENTITY_ROT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:move_vehicle",
        play_cb::MOVE_VEHICLE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:open_book",
        play_cb::OPEN_BOOK,
    ),
    (
        "play",
        "clientbound",
        "minecraft:open_screen",
        play_cb::OPEN_SCREEN,
    ),
    (
        "play",
        "clientbound",
        "minecraft:open_sign_editor",
        play_cb::OPEN_SIGN_EDITOR,
    ),
    ("play", "clientbound", "minecraft:ping", play_cb::PING),
    (
        "play",
        "clientbound",
        "minecraft:pong_response",
        play_cb::PONG_RESPONSE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:place_ghost_recipe",
        play_cb::PLACE_GHOST_RECIPE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:player_abilities",
        play_cb::PLAYER_ABILITIES,
    ),
    (
        "play",
        "clientbound",
        "minecraft:player_chat",
        play_cb::PLAYER_CHAT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:player_combat_end",
        play_cb::PLAYER_COMBAT_END,
    ),
    (
        "play",
        "clientbound",
        "minecraft:player_combat_enter",
        play_cb::PLAYER_COMBAT_ENTER,
    ),
    (
        "play",
        "clientbound",
        "minecraft:player_combat_kill",
        play_cb::PLAYER_COMBAT_KILL,
    ),
    (
        "play",
        "clientbound",
        "minecraft:player_info_remove",
        play_cb::PLAYER_INFO_REMOVE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:player_info_update",
        play_cb::PLAYER_INFO_UPDATE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:player_look_at",
        play_cb::PLAYER_LOOK_AT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:player_position",
        play_cb::PLAYER_POSITION,
    ),
    (
        "play",
        "clientbound",
        "minecraft:player_rotation",
        play_cb::PLAYER_ROTATION,
    ),
    (
        "play",
        "clientbound",
        "minecraft:recipe_book_add",
        play_cb::RECIPE_BOOK_ADD,
    ),
    (
        "play",
        "clientbound",
        "minecraft:recipe_book_remove",
        play_cb::RECIPE_BOOK_REMOVE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:recipe_book_settings",
        play_cb::RECIPE_BOOK_SETTINGS,
    ),
    (
        "play",
        "clientbound",
        "minecraft:remove_entities",
        play_cb::REMOVE_ENTITIES,
    ),
    (
        "play",
        "clientbound",
        "minecraft:remove_mob_effect",
        play_cb::REMOVE_MOB_EFFECT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:reset_score",
        play_cb::RESET_SCORE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:resource_pack_pop",
        play_cb::RESOURCE_PACK_POP,
    ),
    (
        "play",
        "clientbound",
        "minecraft:resource_pack_push",
        play_cb::RESOURCE_PACK_PUSH,
    ),
    ("play", "clientbound", "minecraft:respawn", play_cb::RESPAWN),
    (
        "play",
        "clientbound",
        "minecraft:rotate_head",
        play_cb::ROTATE_HEAD,
    ),
    (
        "play",
        "clientbound",
        "minecraft:section_blocks_update",
        play_cb::SECTION_BLOCKS_UPDATE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:select_advancements_tab",
        play_cb::SELECT_ADVANCEMENTS_TAB,
    ),
    (
        "play",
        "clientbound",
        "minecraft:server_data",
        play_cb::SERVER_DATA,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_action_bar_text",
        play_cb::SET_ACTION_BAR_TEXT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_border_center",
        play_cb::SET_BORDER_CENTER,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_border_lerp_size",
        play_cb::SET_BORDER_LERP_SIZE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_border_size",
        play_cb::SET_BORDER_SIZE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_border_warning_delay",
        play_cb::SET_BORDER_WARNING_DELAY,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_border_warning_distance",
        play_cb::SET_BORDER_WARNING_DISTANCE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_camera",
        play_cb::SET_CAMERA,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_chunk_cache_center",
        play_cb::SET_CHUNK_CACHE_CENTER,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_chunk_cache_radius",
        play_cb::SET_CHUNK_CACHE_RADIUS,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_cursor_item",
        play_cb::SET_CURSOR_ITEM,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_default_spawn_position",
        play_cb::SET_DEFAULT_SPAWN_POSITION,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_display_objective",
        play_cb::SET_DISPLAY_OBJECTIVE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_entity_data",
        play_cb::SET_ENTITY_DATA,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_entity_link",
        play_cb::SET_ENTITY_LINK,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_entity_motion",
        play_cb::SET_ENTITY_MOTION,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_equipment",
        play_cb::SET_EQUIPMENT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_experience",
        play_cb::SET_EXPERIENCE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_health",
        play_cb::SET_HEALTH,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_held_slot",
        play_cb::SET_HELD_SLOT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_objective",
        play_cb::SET_OBJECTIVE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_passengers",
        play_cb::SET_PASSENGERS,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_player_inventory",
        play_cb::SET_PLAYER_INVENTORY,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_player_team",
        play_cb::SET_PLAYER_TEAM,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_score",
        play_cb::SET_SCORE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_simulation_distance",
        play_cb::SET_SIMULATION_DISTANCE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_subtitle_text",
        play_cb::SET_SUBTITLE_TEXT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_time",
        play_cb::SET_TIME,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_title_text",
        play_cb::SET_TITLE_TEXT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:set_titles_animation",
        play_cb::SET_TITLES_ANIMATION,
    ),
    (
        "play",
        "clientbound",
        "minecraft:sound_entity",
        play_cb::SOUND_ENTITY,
    ),
    ("play", "clientbound", "minecraft:sound", play_cb::SOUND),
    (
        "play",
        "clientbound",
        "minecraft:start_configuration",
        play_cb::START_CONFIGURATION,
    ),
    (
        "play",
        "clientbound",
        "minecraft:stop_sound",
        play_cb::STOP_SOUND,
    ),
    (
        "play",
        "clientbound",
        "minecraft:store_cookie",
        play_cb::STORE_COOKIE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:system_chat",
        play_cb::SYSTEM_CHAT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:tab_list",
        play_cb::TAB_LIST,
    ),
    (
        "play",
        "clientbound",
        "minecraft:tag_query",
        play_cb::TAG_QUERY,
    ),
    (
        "play",
        "clientbound",
        "minecraft:take_item_entity",
        play_cb::TAKE_ITEM_ENTITY,
    ),
    (
        "play",
        "clientbound",
        "minecraft:teleport_entity",
        play_cb::TELEPORT_ENTITY,
    ),
    (
        "play",
        "clientbound",
        "minecraft:test_instance_block_status",
        play_cb::TEST_INSTANCE_BLOCK_STATUS,
    ),
    (
        "play",
        "clientbound",
        "minecraft:ticking_state",
        play_cb::TICKING_STATE,
    ),
    (
        "play",
        "clientbound",
        "minecraft:ticking_step",
        play_cb::TICKING_STEP,
    ),
    (
        "play",
        "clientbound",
        "minecraft:transfer",
        play_cb::TRANSFER,
    ),
    (
        "play",
        "clientbound",
        "minecraft:update_advancements",
        play_cb::UPDATE_ADVANCEMENTS,
    ),
    (
        "play",
        "clientbound",
        "minecraft:update_attributes",
        play_cb::UPDATE_ATTRIBUTES,
    ),
    (
        "play",
        "clientbound",
        "minecraft:update_mob_effect",
        play_cb::UPDATE_MOB_EFFECT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:update_recipes",
        play_cb::UPDATE_RECIPES,
    ),
    (
        "play",
        "clientbound",
        "minecraft:update_tags",
        play_cb::UPDATE_TAGS,
    ),
    (
        "play",
        "clientbound",
        "minecraft:projectile_power",
        play_cb::PROJECTILE_POWER,
    ),
    (
        "play",
        "clientbound",
        "minecraft:custom_report_details",
        play_cb::CUSTOM_REPORT_DETAILS,
    ),
    (
        "play",
        "clientbound",
        "minecraft:server_links",
        play_cb::SERVER_LINKS,
    ),
    (
        "play",
        "clientbound",
        "minecraft:waypoint",
        play_cb::WAYPOINT,
    ),
    (
        "play",
        "clientbound",
        "minecraft:clear_dialog",
        play_cb::CLEAR_DIALOG,
    ),
    (
        "play",
        "clientbound",
        "minecraft:show_dialog",
        play_cb::SHOW_DIALOG,
    ),
    (
        "play",
        "serverbound",
        "minecraft:accept_teleportation",
        play_sb::ACCEPT_TELEPORTATION,
    ),
    ("play", "serverbound", "minecraft:attack", play_sb::ATTACK),
    (
        "play",
        "serverbound",
        "minecraft:block_entity_tag_query",
        play_sb::BLOCK_ENTITY_TAG_QUERY,
    ),
    (
        "play",
        "serverbound",
        "minecraft:bundle_item_selected",
        play_sb::BUNDLE_ITEM_SELECTED,
    ),
    (
        "play",
        "serverbound",
        "minecraft:change_difficulty",
        play_sb::CHANGE_DIFFICULTY,
    ),
    (
        "play",
        "serverbound",
        "minecraft:change_game_mode",
        play_sb::CHANGE_GAME_MODE,
    ),
    (
        "play",
        "serverbound",
        "minecraft:chat_ack",
        play_sb::CHAT_ACK,
    ),
    (
        "play",
        "serverbound",
        "minecraft:chat_command",
        play_sb::CHAT_COMMAND,
    ),
    (
        "play",
        "serverbound",
        "minecraft:chat_command_signed",
        play_sb::CHAT_COMMAND_SIGNED,
    ),
    ("play", "serverbound", "minecraft:chat", play_sb::CHAT),
    (
        "play",
        "serverbound",
        "minecraft:chat_session_update",
        play_sb::CHAT_SESSION_UPDATE,
    ),
    (
        "play",
        "serverbound",
        "minecraft:chunk_batch_received",
        play_sb::CHUNK_BATCH_RECEIVED,
    ),
    (
        "play",
        "serverbound",
        "minecraft:client_command",
        play_sb::CLIENT_COMMAND,
    ),
    (
        "play",
        "serverbound",
        "minecraft:client_tick_end",
        play_sb::CLIENT_TICK_END,
    ),
    (
        "play",
        "serverbound",
        "minecraft:client_information",
        play_sb::CLIENT_INFORMATION,
    ),
    (
        "play",
        "serverbound",
        "minecraft:command_suggestion",
        play_sb::COMMAND_SUGGESTION,
    ),
    (
        "play",
        "serverbound",
        "minecraft:configuration_acknowledged",
        play_sb::CONFIGURATION_ACKNOWLEDGED,
    ),
    (
        "play",
        "serverbound",
        "minecraft:container_button_click",
        play_sb::CONTAINER_BUTTON_CLICK,
    ),
    (
        "play",
        "serverbound",
        "minecraft:container_click",
        play_sb::CONTAINER_CLICK,
    ),
    (
        "play",
        "serverbound",
        "minecraft:container_close",
        play_sb::CONTAINER_CLOSE,
    ),
    (
        "play",
        "serverbound",
        "minecraft:container_slot_state_changed",
        play_sb::CONTAINER_SLOT_STATE_CHANGED,
    ),
    (
        "play",
        "serverbound",
        "minecraft:cookie_response",
        play_sb::COOKIE_RESPONSE,
    ),
    (
        "play",
        "serverbound",
        "minecraft:custom_payload",
        play_sb::CUSTOM_PAYLOAD,
    ),
    (
        "play",
        "serverbound",
        "minecraft:debug_subscription_request",
        play_sb::DEBUG_SUBSCRIPTION_REQUEST,
    ),
    (
        "play",
        "serverbound",
        "minecraft:edit_book",
        play_sb::EDIT_BOOK,
    ),
    (
        "play",
        "serverbound",
        "minecraft:entity_tag_query",
        play_sb::ENTITY_TAG_QUERY,
    ),
    (
        "play",
        "serverbound",
        "minecraft:interact",
        play_sb::INTERACT,
    ),
    (
        "play",
        "serverbound",
        "minecraft:jigsaw_generate",
        play_sb::JIGSAW_GENERATE,
    ),
    (
        "play",
        "serverbound",
        "minecraft:keep_alive",
        play_sb::KEEP_ALIVE,
    ),
    (
        "play",
        "serverbound",
        "minecraft:lock_difficulty",
        play_sb::LOCK_DIFFICULTY,
    ),
    (
        "play",
        "serverbound",
        "minecraft:move_player_pos",
        play_sb::MOVE_PLAYER_POS,
    ),
    (
        "play",
        "serverbound",
        "minecraft:move_player_pos_rot",
        play_sb::MOVE_PLAYER_POS_ROT,
    ),
    (
        "play",
        "serverbound",
        "minecraft:move_player_rot",
        play_sb::MOVE_PLAYER_ROT,
    ),
    (
        "play",
        "serverbound",
        "minecraft:move_player_status_only",
        play_sb::MOVE_PLAYER_STATUS_ONLY,
    ),
    (
        "play",
        "serverbound",
        "minecraft:move_vehicle",
        play_sb::MOVE_VEHICLE,
    ),
    (
        "play",
        "serverbound",
        "minecraft:paddle_boat",
        play_sb::PADDLE_BOAT,
    ),
    (
        "play",
        "serverbound",
        "minecraft:pick_item_from_block",
        play_sb::PICK_ITEM_FROM_BLOCK,
    ),
    (
        "play",
        "serverbound",
        "minecraft:pick_item_from_entity",
        play_sb::PICK_ITEM_FROM_ENTITY,
    ),
    (
        "play",
        "serverbound",
        "minecraft:ping_request",
        play_sb::PING_REQUEST,
    ),
    (
        "play",
        "serverbound",
        "minecraft:place_recipe",
        play_sb::PLACE_RECIPE,
    ),
    (
        "play",
        "serverbound",
        "minecraft:player_abilities",
        play_sb::PLAYER_ABILITIES,
    ),
    (
        "play",
        "serverbound",
        "minecraft:player_action",
        play_sb::PLAYER_ACTION,
    ),
    (
        "play",
        "serverbound",
        "minecraft:player_command",
        play_sb::PLAYER_COMMAND,
    ),
    (
        "play",
        "serverbound",
        "minecraft:player_input",
        play_sb::PLAYER_INPUT,
    ),
    (
        "play",
        "serverbound",
        "minecraft:player_loaded",
        play_sb::PLAYER_LOADED,
    ),
    ("play", "serverbound", "minecraft:pong", play_sb::PONG),
    (
        "play",
        "serverbound",
        "minecraft:recipe_book_change_settings",
        play_sb::RECIPE_BOOK_CHANGE_SETTINGS,
    ),
    (
        "play",
        "serverbound",
        "minecraft:recipe_book_seen_recipe",
        play_sb::RECIPE_BOOK_SEEN_RECIPE,
    ),
    (
        "play",
        "serverbound",
        "minecraft:rename_item",
        play_sb::RENAME_ITEM,
    ),
    (
        "play",
        "serverbound",
        "minecraft:resource_pack",
        play_sb::RESOURCE_PACK,
    ),
    (
        "play",
        "serverbound",
        "minecraft:seen_advancements",
        play_sb::SEEN_ADVANCEMENTS,
    ),
    (
        "play",
        "serverbound",
        "minecraft:select_trade",
        play_sb::SELECT_TRADE,
    ),
    (
        "play",
        "serverbound",
        "minecraft:set_beacon",
        play_sb::SET_BEACON,
    ),
    (
        "play",
        "serverbound",
        "minecraft:set_carried_item",
        play_sb::SET_CARRIED_ITEM,
    ),
    (
        "play",
        "serverbound",
        "minecraft:set_command_block",
        play_sb::SET_COMMAND_BLOCK,
    ),
    (
        "play",
        "serverbound",
        "minecraft:set_command_minecart",
        play_sb::SET_COMMAND_MINECART,
    ),
    (
        "play",
        "serverbound",
        "minecraft:set_creative_mode_slot",
        play_sb::SET_CREATIVE_MODE_SLOT,
    ),
    (
        "play",
        "serverbound",
        "minecraft:set_game_rule",
        play_sb::SET_GAME_RULE,
    ),
    (
        "play",
        "serverbound",
        "minecraft:set_jigsaw_block",
        play_sb::SET_JIGSAW_BLOCK,
    ),
    (
        "play",
        "serverbound",
        "minecraft:set_structure_block",
        play_sb::SET_STRUCTURE_BLOCK,
    ),
    (
        "play",
        "serverbound",
        "minecraft:set_test_block",
        play_sb::SET_TEST_BLOCK,
    ),
    (
        "play",
        "serverbound",
        "minecraft:sign_update",
        play_sb::SIGN_UPDATE,
    ),
    (
        "play",
        "serverbound",
        "minecraft:spectator_action",
        play_sb::SPECTATOR_ACTION,
    ),
    ("play", "serverbound", "minecraft:swing", play_sb::SWING),
    (
        "play",
        "serverbound",
        "minecraft:teleport_to_entity",
        play_sb::TELEPORT_TO_ENTITY,
    ),
    (
        "play",
        "serverbound",
        "minecraft:test_instance_block_action",
        play_sb::TEST_INSTANCE_BLOCK_ACTION,
    ),
    (
        "play",
        "serverbound",
        "minecraft:use_item_on",
        play_sb::USE_ITEM_ON,
    ),
    (
        "play",
        "serverbound",
        "minecraft:use_item",
        play_sb::USE_ITEM,
    ),
    (
        "play",
        "serverbound",
        "minecraft:custom_click_action",
        play_sb::CUSTOM_CLICK_ACTION,
    ),
];
