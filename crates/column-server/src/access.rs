//! Белый список и баны в форматах ванили: `whitelist.json`, `banned-players.json`,
//! `banned-ips.json`.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use column_protocol::text::Text;
use serde_json::{Map, Value, json};

use crate::Result;
use crate::ops::{format_uuid, parse_uuid};

const WHITELIST: &str = "whitelist.json";
const BANS: &str = "banned-players.json";
const IP_BANS: &str = "banned-ips.json";

/// Запись о бане. Время в секундах от начала эпохи.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ban {
    pub created: i64,
    pub source: String,
    /// `None`: навсегда.
    pub expires: Option<i64>,
    pub reason: Option<String>,
}

impl Ban {
    /// Бан без срока, выданный сейчас.
    pub fn new(source: &str, reason: Option<String>) -> Self {
        Self {
            created: now(),
            source: source.to_string(),
            expires: None,
            reason,
        }
    }

    pub fn reason_text(&self) -> Text {
        match &self.reason {
            Some(reason) => Text::literal(reason.clone()),
            None => Text::translate("multiplayer.disconnect.banned.reason.default", Vec::new()),
        }
    }

    fn live(&self, at: i64) -> bool {
        self.expires.is_none_or(|end| end >= at)
    }

    fn read(entry: &Value) -> Self {
        let date = |key: &str| entry[key].as_str().and_then(parse_date);
        Self {
            created: date("created").unwrap_or_else(now),
            source: entry["source"].as_str().unwrap_or("(Unknown)").to_string(),
            expires: date("expires"),
            reason: entry["reason"].as_str().map(str::to_string),
        }
    }

    fn write(&self, entry: &mut Map<String, Value>) {
        entry.insert("created".into(), format_date(self.created).into());
        entry.insert("source".into(), self.source.clone().into());
        let expires = self.expires.map_or_else(|| "forever".into(), format_date);
        entry.insert("expires".into(), expires.into());
        if let Some(reason) = &self.reason {
            entry.insert("reason".into(), reason.clone().into());
        }
    }

    /// Текст отказа при входе.
    fn refusal(&self, kind: &str) -> Text {
        let key = format!("multiplayer.disconnect.{kind}.reason");
        let mut text = Text::translate(key, vec![self.reason_text()]);
        if let Some(end) = self.expires {
            let key = format!("multiplayer.disconnect.{kind}.expiration");
            let date = Text::literal(format_date_shown(end));
            text = text.append(Text::translate(key, vec![date]));
        }
        text
    }
}

#[derive(Debug, Default)]
pub struct Access {
    /// Папка файлов; `None`: списки живут только в памяти.
    dir: Option<PathBuf>,
    /// `white-list`.
    pub enabled: bool,
    /// `enforce-whitelist`: выгонять и тех, кто уже в игре.
    pub enforce: bool,
    whitelist: Vec<(u128, String)>,
    bans: Vec<(u128, String, Ban)>,
    ip_bans: Vec<(String, Ban)>,
}

fn entries(dir: Option<&Path>, name: &str) -> Result<Vec<Value>> {
    let Some(path) = dir.map(|d| d.join(name)) else {
        return Ok(Vec::new());
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let json: Value =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(json.as_array().cloned().unwrap_or_default())
}

fn profile(entry: &Value) -> Option<(u128, String)> {
    let uuid = parse_uuid(entry["uuid"].as_str()?)?;
    Some((uuid, entry["name"].as_str()?.to_string()))
}

impl Access {
    pub fn load(dir: Option<PathBuf>, enabled: bool, enforce: bool) -> Result<Self> {
        let mut access = Self {
            enabled,
            enforce,
            ..Self::default()
        };
        let from = dir.as_deref();
        access.bans = entries(from, BANS)?
            .iter()
            .filter_map(|e| profile(e).map(|(uuid, name)| (uuid, name, Ban::read(e))))
            .collect();
        access.ip_bans = entries(from, IP_BANS)?
            .iter()
            .filter_map(|e| Some((e["ip"].as_str()?.to_string(), Ban::read(e))))
            .collect();
        access.dir = dir;
        access.reload_whitelist()?;
        Ok(access)
    }

    /// `whitelist reload`.
    pub fn reload_whitelist(&mut self) -> Result<()> {
        if self.dir.is_some() {
            let found = entries(self.dir.as_deref(), WHITELIST)?;
            self.whitelist = found.iter().filter_map(profile).collect();
        }
        Ok(())
    }

    /// Почему игрока не пускают; `None`, если пускают.
    pub fn refusal(&mut self, uuid: u128, ip: &str, op: bool) -> Option<Text> {
        self.drop_expired();
        if let Some((.., ban)) = self.bans.iter().find(|b| b.0 == uuid) {
            return Some(ban.refusal("banned"));
        }
        if self.enabled && !op && !self.listed(uuid) {
            let key = "multiplayer.disconnect.not_whitelisted";
            return Some(Text::translate(key, Vec::new()));
        }
        let ban = self.ip_bans.iter().find(|b| b.0 == ip);
        ban.map(|(_, ban)| ban.refusal("banned_ip"))
    }

    fn drop_expired(&mut self) {
        let at = now();
        self.bans.retain(|b| b.2.live(at));
        self.ip_bans.retain(|b| b.1.live(at));
    }

    pub fn listed(&self, uuid: u128) -> bool {
        self.whitelist.iter().any(|e| e.0 == uuid)
    }

    pub fn listed_names(&self) -> Vec<&str> {
        self.whitelist.iter().map(|e| e.1.as_str()).collect()
    }

    /// `false`, если он уже в списке.
    pub fn allow(&mut self, uuid: u128, name: &str) -> bool {
        if self.listed(uuid) {
            return false;
        }
        self.whitelist.push((uuid, name.to_string()));
        self.save_whitelist();
        true
    }

    pub fn disallow(&mut self, uuid: u128) -> bool {
        let before = self.whitelist.len();
        self.whitelist.retain(|e| e.0 != uuid);
        let removed = self.whitelist.len() != before;
        if removed {
            self.save_whitelist();
        }
        removed
    }

    pub fn ban(&mut self, uuid: u128, name: &str, ban: Ban) -> bool {
        self.drop_expired();
        if self.bans.iter().any(|b| b.0 == uuid) {
            return false;
        }
        self.bans.push((uuid, name.to_string(), ban));
        self.save_bans();
        true
    }

    pub fn pardon(&mut self, uuid: u128) -> bool {
        let before = self.bans.len();
        self.bans.retain(|b| b.0 != uuid);
        let removed = self.bans.len() != before;
        if removed {
            self.save_bans();
        }
        removed
    }

    pub fn ban_ip(&mut self, ip: &str, ban: Ban) -> bool {
        self.drop_expired();
        if self.ip_banned(ip) {
            return false;
        }
        self.ip_bans.push((ip.to_string(), ban));
        self.save_ip_bans();
        true
    }

    pub fn ip_banned(&self, ip: &str) -> bool {
        self.ip_bans.iter().any(|b| b.0 == ip)
    }

    pub fn pardon_ip(&mut self, ip: &str) -> bool {
        let before = self.ip_bans.len();
        self.ip_bans.retain(|b| b.0 != ip);
        let removed = self.ip_bans.len() != before;
        if removed {
            self.save_ip_bans();
        }
        removed
    }

    /// Имя или адрес и запись: для `banlist`.
    pub fn player_bans(&self) -> impl Iterator<Item = (&str, &Ban)> {
        self.bans.iter().map(|(_, name, ban)| (name.as_str(), ban))
    }

    pub fn address_bans(&self) -> impl Iterator<Item = (&str, &Ban)> {
        self.ip_bans.iter().map(|(ip, ban)| (ip.as_str(), ban))
    }

    fn save(&self, name: &str, list: Vec<Value>) {
        let Some(path) = self.dir.as_ref().map(|d| d.join(name)) else {
            return;
        };
        let text = serde_json::to_string_pretty(&list).expect("список сериализуется");
        if let Err(e) = std::fs::write(&path, text) {
            eprintln!("{}: {e}", path.display());
        }
    }

    fn save_whitelist(&self) {
        let list = self
            .whitelist
            .iter()
            .map(|(uuid, name)| json!({ "uuid": format_uuid(*uuid), "name": name }))
            .collect();
        self.save(WHITELIST, list);
    }

    fn save_bans(&self) {
        let list = self
            .bans
            .iter()
            .map(|(uuid, name, ban)| {
                let mut entry = Map::new();
                entry.insert("uuid".into(), format_uuid(*uuid).into());
                entry.insert("name".into(), name.clone().into());
                ban.write(&mut entry);
                Value::Object(entry)
            })
            .collect();
        self.save(BANS, list);
    }

    fn save_ip_bans(&self) {
        let list = self
            .ip_bans
            .iter()
            .map(|(ip, ban)| {
                let mut entry = Map::new();
                entry.insert("ip".into(), ip.clone().into());
                ban.write(&mut entry);
                Value::Object(entry)
            })
            .collect();
        self.save(IP_BANS, list);
    }
}

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Дни от начала эпохи в год, месяц и число григорианского календаря.
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day = z.rem_euclid(146_097);
    let year = (day - day / 1460 + day / 36524 - day / 146_096) / 365;
    let of_year = day - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let date = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    (year + era * 400 + i64::from(month <= 2), month, date)
}

fn days(year: i64, month: i64, date: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year = year.rem_euclid(400);
    let shifted = if month > 2 { month - 3 } else { month + 9 };
    let of_year = (153 * shifted + 2) / 5 + date - 1;
    era * 146_097 + year * 365 + year / 4 - year / 100 + of_year - 719_468
}

/// `2026-01-02 03:04:05`, всегда по Гринвичу.
fn clock(at: i64) -> String {
    let (year, month, date) = civil(at.div_euclid(86400));
    let of_day = at.rem_euclid(86400);
    let (hour, minute, second) = (of_day / 3600, of_day / 60 % 60, of_day % 60);
    format!("{year:04}-{month:02}-{date:02} {hour:02}:{minute:02}:{second:02}")
}

/// Дата в файле (`BanListEntry.DATE_FORMAT`).
pub(crate) fn format_date(at: i64) -> String {
    format!("{} +0000", clock(at))
}

/// Дата в тексте отказа (`PlayerList.BAN_DATE_FORMAT`).
fn format_date_shown(at: i64) -> String {
    let clock = clock(at);
    format!("{} at {} UTC", &clock[..10], &clock[11..])
}

pub(crate) fn parse_date(text: &str) -> Option<i64> {
    let mut parts = text.split(' ');
    let number = |v: Option<&str>| v?.parse::<i64>().ok();
    let mut date = parts.next()?.split('-');
    let (year, month, day) = (
        number(date.next())?,
        number(date.next())?,
        number(date.next())?,
    );
    let mut time = parts.next()?.split(':');
    let (hour, minute, second) = (
        number(time.next())?,
        number(time.next())?,
        number(time.next())?,
    );
    let zone = parts.next()?;
    let sign = match zone.get(..1)? {
        "+" => 1,
        "-" => -1,
        _ => return None,
    };
    let offset = number(zone.get(1..))?;
    let offset = sign * (offset / 100 * 3600 + offset % 100 * 60);
    Some(days(year, month, day) * 86400 + hour * 3600 + minute * 60 + second - offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip() {
        for at in [0, 951_827_696, 1_798_070_400, 4_102_444_799] {
            assert_eq!(parse_date(&format_date(at)), Some(at));
        }
        assert_eq!(format_date(951_827_696), "2000-02-29 12:34:56 +0000");
        let shifted = parse_date("2000-02-29 15:34:56 +0300");
        assert_eq!(shifted, Some(951_827_696));
    }

    #[test]
    fn keeps_the_lists_between_runs() {
        let dir = std::env::temp_dir().join(format!("column-access-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut access = Access::load(Some(dir.clone()), true, false).unwrap();
        assert!(access.allow(1, "Friend"));
        assert!(!access.allow(1, "Friend"));
        assert!(access.ban(2, "Griefer", Ban::new("Server", Some("tnt".into()))));
        let mut ended = Ban::new("Server", None);
        ended.expires = Some(1);
        assert!(access.ban(3, "Forgiven", ended));
        assert!(access.ban_ip("10.0.0.1", Ban::new("Server", None)));

        let mut again = Access::load(Some(dir.clone()), true, false).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(again.refusal(1, "127.0.0.1", false).is_none());
        assert!(again.refusal(2, "127.0.0.1", true).is_some());
        // не в списке, но оператор
        assert!(again.refusal(3, "127.0.0.1", false).is_some());
        assert!(again.refusal(3, "127.0.0.1", true).is_none());
        assert!(again.refusal(1, "10.0.0.1", false).is_some());
        assert_eq!(again.player_bans().count(), 1);
    }
}
