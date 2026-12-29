//! `server.properties` ванильного сервера: файл Java properties с настройками. Берутся те, что уже
//! что-то значат для Column, остальные ключи читаются и пропускаются.

use column_worldgen::dimension::WorldType;

use crate::Config;
use crate::ResourcePack;
use crate::game::health::DIFFICULTIES;
use crate::game::survival::MODES;

/// Пары `ключ=значение` по правилам `java.util.Properties`: комментарии, экранирование, перенос
/// строки обратной чертой.
pub fn parse(text: &str) -> Vec<(String, String)> {
    let mut lines = text.lines();
    let mut out = Vec::new();
    while let Some(first) = lines.next() {
        let first = first.trim_start();
        if first.is_empty() || first.starts_with(['#', '!']) {
            continue;
        }
        let mut line = first.to_string();
        while continued(&line) {
            line.pop();
            let Some(next) = lines.next() else {
                break;
            };
            line.push_str(next.trim_start());
        }
        out.push(split(&line));
    }
    out
}

/// Тот же файл с новым значением ключа; остальные строки не меняются.
pub fn set(text: &str, key: &str, value: &str) -> String {
    let line = format!("{key}={value}");
    let mut found = false;
    let mut out: Vec<&str> = text.lines().collect();
    for held in &mut out {
        let start = held.trim_start();
        if !start.starts_with(['#', '!']) && split(start).0 == key {
            *held = &line;
            found = true;
        }
    }
    if !found {
        out.push(&line);
    }
    out.join("\n") + "\n"
}

/// Строка кончается нечетным числом обратных черт, значит продолжается на следующей.
fn continued(line: &str) -> bool {
    line.chars().rev().take_while(|&c| c == '\\').count() % 2 == 1
}

/// Ключ кончается на первом неэкранированном `=`, `:` или пробеле.
fn split(line: &str) -> (String, String) {
    let mut escaped = false;
    let end = line.find(|c: char| {
        let stops = !escaped && (c == '=' || c == ':' || c.is_whitespace());
        escaped = !escaped && c == '\\';
        stops
    });
    let Some(end) = end else {
        return (unescape(line), String::new());
    };
    let mut rest = line[end..].trim_start();
    if let Some(after) = rest.strip_prefix(['=', ':']) {
        rest = after.trim_start();
    }
    (unescape(&line[..end]), unescape(rest))
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('f') => out.push('\u{c}'),
            Some('u') => {
                let code: String = chars.by_ref().take(4).collect();
                let c = u32::from_str_radix(&code, 16).ok().and_then(char::from_u32);
                out.push(c.unwrap_or('\u{fffd}'));
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

impl Config {
    /// Накладывает настройки из текста `server.properties`. Значения вне границ приводятся к ним,
    /// как у ванили; непонятное число это ошибка с именем ключа. Возвращает предупреждения.
    ///
    /// Проверки учетных записей у Column нет, поэтому пустой `server-ip` открывает сервер в сеть
    /// только вместе с явным `online-mode=false`, иначе он слушает лишь этот компьютер.
    pub fn apply_properties(&mut self, text: &str) -> Result<Vec<String>, String> {
        let mut ip = None;
        let mut port = None;
        let mut offline = false;
        let mut warnings = Vec::new();
        let (mut rcon, mut rcon_port, mut password) = (false, 25575, String::new());
        let (mut query, mut query_port) = (false, 25565);
        let mut pack = ResourcePack::default();
        let mut old_hash = String::new();
        for (key, value) in parse(text) {
            let number = || {
                let parsed = value.trim().parse::<i64>();
                parsed.map_err(|_| format!("{key}: нужно число, а не {value}"))
            };
            match key.as_str() {
                "server-ip" => ip = Some(value.trim().to_string()),
                "online-mode" => offline = value.trim().eq_ignore_ascii_case("false"),
                "server-port" => port = Some(number()?.clamp(0, 65535)),
                "motd" => self.motd = value.clone(),
                "gamemode" => match MODES.iter().position(|&m| m == value.as_str()) {
                    Some(mode) => self.game_mode = mode as u8,
                    None => warnings.push(format!("gamemode: неизвестный режим {value}")),
                },
                "difficulty" => match DIFFICULTIES.iter().position(|&d| d == value.as_str()) {
                    Some(difficulty) => self.difficulty = difficulty as u8,
                    None => warnings.push(format!("difficulty: неизвестная сложность {value}")),
                },
                "max-players" => self.max_players = number()?.clamp(0, i64::from(i32::MAX)) as u32,
                "view-distance" => self.view_distance = number()?.clamp(2, 32) as i32,
                "simulation-distance" => {
                    self.simulation_distance = number()?.clamp(2, 32) as i32;
                }
                "network-compression-threshold" => {
                    // отрицательный порог отключает сжатие
                    let threshold = number()?;
                    self.compression = usize::try_from(threshold).unwrap_or(usize::MAX);
                }
                "white-list" => self.white_list = value.trim().eq_ignore_ascii_case("true"),
                "enforce-whitelist" => {
                    self.enforce_whitelist = value.trim().eq_ignore_ascii_case("true");
                }
                "level-name" if !value.is_empty() => self.world_dir = Some(value.clone().into()),
                "level-seed" if !value.is_empty() => self.seed = Some(seed(&value)),
                "level-type" if !value.is_empty() => {
                    let name = value.trim().to_ascii_lowercase();
                    match name.trim_start_matches("minecraft:") {
                        "normal" | "default" => self.world_type = WorldType::Normal,
                        "large_biomes" | "largebiomes" => self.world_type = WorldType::LargeBiomes,
                        "amplified" => self.world_type = WorldType::Amplified,
                        "single_biome_surface" => {
                            self.world_type = WorldType::SingleBiome("plains");
                        }
                        _ => warnings.push(format!("level-type: вид мира {value} не поддерживается")),
                    }
                }
                "generate-structures" => {
                    self.generate_structures = value.trim().eq_ignore_ascii_case("true");
                }
                "enable-rcon" => rcon = value.trim().eq_ignore_ascii_case("true"),
                "rcon.port" => rcon_port = number()?.clamp(0, 65535) as u16,
                "rcon.password" => password = value.clone(),
                "resource-pack" => pack.url = value.trim().to_string(),
                "resource-pack-sha1" => pack.hash = value.trim().to_string(),
                "resource-pack-hash" => old_hash = value.trim().to_string(),
                "require-resource-pack" => pack.required = value.trim().eq_ignore_ascii_case("true"),
                "resource-pack-prompt" => pack.prompt = value.clone(),
                "resource-pack-id" if !value.trim().is_empty() => {
                    let digits = value.trim().replace('-', "");
                    match u128::from_str_radix(&digits, 16) {
                        Ok(id) if digits.len() == 32 => pack.id = Some(id),
                        _ => warnings.push(format!("resource-pack-id: не UUID {value}")),
                    }
                }
                "spawn-protection" => {
                    self.spawn_protection = number()?.clamp(0, i64::from(i32::MAX)) as i32;
                }
                "hardcore" => self.hardcore = value.trim().eq_ignore_ascii_case("true"),
                "force-gamemode" => self.force_game_mode = value.trim().eq_ignore_ascii_case("true"),
                "enable-status" => self.status = !value.trim().eq_ignore_ascii_case("false"),
                "enable-query" => query = value.trim().eq_ignore_ascii_case("true"),
                "query.port" => query_port = number()?.clamp(0, 65535) as u16,
                "player-idle-timeout" => {
                    self.idle_timeout = number()?.clamp(0, i64::from(i32::MAX)) as i32;
                }
                _ => {}
            }
        }
        if !pack.url.is_empty() {
            if pack.hash.is_empty() {
                pack.hash = old_hash;
            }
            if pack.hash.len() > 40 {
                return Err("resource-pack-sha1: длиннее 40 знаков".into());
            }
            self.resource_pack = Some(pack);
        }
        if rcon {
            self.rcon = Some((rcon_port, password));
        }
        if query {
            self.query = Some(query_port);
        }
        if ip.is_some() || port.is_some() {
            let port = port.unwrap_or(25565);
            let ip = match ip.filter(|ip| !ip.is_empty()) {
                Some(ip) => {
                    if !offline && ip != "127.0.0.1" {
                        warnings.push(format!(
                            "online-mode не поддерживается: на {ip} зайдет кто угодно под любым именем"
                        ));
                    }
                    ip
                }
                // пустой `server-ip` это все адреса машины
                None if offline => "0.0.0.0".into(),
                None => {
                    warnings.push(
                        "online-mode не поддерживается, поэтому сервер слушает только 127.0.0.1; \
                         чтобы открыть его в сеть, задайте online-mode=false"
                            .into(),
                    );
                    "127.0.0.1".into()
                }
            };
            self.address = format!("{ip}:{port}");
        }
        Ok(warnings)
    }
}

/// Строка как зерно мира: число берется как есть, иначе `String.hashCode`.
pub fn seed(text: &str) -> i64 {
    text.trim().parse().unwrap_or_else(|_| {
        let hash = text
            .encode_utf16()
            .fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(i32::from(c)));
        i64::from(hash)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_properties_syntax() {
        let text = "#комментарий\n! и это\n\nmotd=\\u00A7aПривет\\n мир\n  level-type : minecraft\\:normal\nlong=a \\\n   b\nbare\nkey\\ with space=1\n";
        let expected = [
            ("motd", "\u{a7}aПривет\n мир"),
            ("level-type", "minecraft:normal"),
            ("long", "a b"),
            ("bare", ""),
            ("key with", "space=1"),
        ];
        let parsed = parse(text);
        let parsed: Vec<(&str, &str)> = parsed
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(parsed, expected);
    }

    #[test]
    fn vanilla_keys_reach_the_config() {
        let mut config = Config::default();
        let text = "server-port=25570\nserver-ip=\nmotd=Дом\nview-distance=99\nmax-players=7\n\
                    level-seed=abc\nlevel-name=earth\nnetwork-compression-threshold=-1\n";
        let warnings = config.apply_properties(text).unwrap();
        // без online-mode=false наружу не открывается
        assert_eq!(config.address, "127.0.0.1:25570");
        assert_eq!(warnings.len(), 1);
        let offline = format!("{text}online-mode=false\n");
        assert!(config.apply_properties(&offline).unwrap().is_empty());
        assert_eq!(config.address, "0.0.0.0:25570");
        assert_eq!(config.motd, "Дом");
        assert_eq!(config.view_distance, 32);
        assert_eq!(config.max_players, 7);
        assert_eq!(config.seed, Some(96354));
        assert_eq!(config.world_dir, Some("earth".into()));
        assert_eq!(config.compression, usize::MAX);
        assert!(config.apply_properties("view-distance=далеко").is_err());
    }
}
