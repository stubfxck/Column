//! Проверка учетных записей (`online-mode=true`): пара ключей сервера, шифрование соединения и
//! запрос `hasJoined` серверу сессий.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use aes::Aes128;
use cfb8::cipher::KeyIvInit;
use column_protocol::clientbound::Property;
use getrandom::SysRng;
use rsa::pkcs8::EncodePublicKey;
use rsa::{Pkcs1v15Encrypt, PrivateKey};
use sha1::{Digest, Sha1};

/// Сервер сессий Mojang.
pub const SESSION_HOST: &str = "https://sessionserver.mojang.com";

/// Служба имен Mojang.
pub const API_HOST: &str = "https://api.mojang.com";

/// Общий секрет соединения: он же ключ и начальный вектор AES-128/CFB8.
pub type Secret = [u8; 16];

/// Пара ключей сервера; живет до его остановки (`Crypt.generateKeyPair`).
pub struct Keys {
    private: PrivateKey,
    /// Открытый ключ в виде `SubjectPublicKeyInfo`, как его ждет клиент.
    pub public: Vec<u8>,
}

impl Keys {
    pub fn generate() -> Result<Self, String> {
        let private = PrivateKey::new(&mut SysRng, 1024).map_err(|e| e.to_string())?;
        let public = private
            .to_public_key()
            .to_public_key_der()
            .map_err(|e| e.to_string())?
            .into_vec();
        Ok(Self { private, public })
    }

    pub fn decrypt(&self, data: &[u8]) -> Option<Vec<u8>> {
        let padding = Pkcs1v15Encrypt;
        self.private
            .decrypt_blinded(&mut SysRng, padding, data)
            .ok()
    }
}

/// Проверочные байты рукопожатия.
pub fn token() -> io::Result<[u8; 4]> {
    let mut token = [0; 4];
    getrandom::fill(&mut token).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(token)
}

/// Хеш сессии: SHA-1, записанный так, как его пишет `BigInteger.toString(16)`, то есть со знаком.
pub fn session_hash(server_id: &str, secret: &[u8], public: &[u8]) -> String {
    let digest = Sha1::new()
        .chain_update(server_id.as_bytes())
        .chain_update(secret)
        .chain_update(public)
        .finalize();
    signed_hex(&digest)
}

fn signed_hex(digest: &[u8]) -> String {
    let mut bytes = digest.to_vec();
    let negative = bytes[0] & 0x80 != 0;
    if negative {
        let mut carry = true;
        for byte in bytes.iter_mut().rev() {
            *byte = !*byte;
            if carry {
                (*byte, carry) = byte.overflowing_add(1);
            }
        }
    }
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let digits = hex.trim_start_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    if negative {
        format!("-{digits}")
    } else {
        digits.to_string()
    }
}

/// Подтвержденный сервером сессий игрок.
#[derive(Debug, PartialEq, Eq)]
pub struct Profile {
    pub uuid: u128,
    pub name: String,
    pub properties: Vec<Property>,
}

fn agent(seconds: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(seconds)))
        .build()
        .into()
}

/// Учетная запись по имени: для команд о тех, кого нет в игре. `None`, если такой нет.
pub fn lookup(host: &str, name: &str) -> Option<(u128, String)> {
    let valid = !name.is_empty() && name.len() <= 16;
    if !valid || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    let url = format!("{host}/users/profiles/minecraft/{name}");
    let mut response = agent(5).get(url).call().ok()?;
    if response.status().as_u16() != 200 {
        return None;
    }
    let body = response.body_mut().read_to_string().ok()?;
    let found = profile(&body).ok()?;
    Some((found.uuid, found.name))
}

/// Отмечался ли игрок на сервере сессий (`MinecraftSessionService.hasJoinedServer`). `None`: нет;
/// ошибка: сервис недоступен. `address` передается при `prevent-proxy-connections`.
pub fn has_joined(
    host: &str,
    name: &str,
    hash: &str,
    address: Option<&str>,
) -> Result<Option<Profile>, String> {
    let mut request = agent(15)
        .get(format!("{host}/session/minecraft/hasJoined"))
        .query("username", name)
        .query("serverId", hash);
    if let Some(address) = address {
        request = request.query("ip", address);
    }
    let mut response = request.call().map_err(|e| e.to_string())?;
    if response.status().as_u16() != 200 {
        return Ok(None);
    }
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    profile(&body).map(Some)
}

fn profile(body: &str) -> Result<Profile, String> {
    let value: serde_json::Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
    let text = |v: &serde_json::Value, key: &str| v[key].as_str().map(str::to_string);
    let bad = || format!("непонятный ответ сервера сессий: {body}");
    let id = text(&value, "id").ok_or_else(bad)?.replace('-', "");
    let uuid = u128::from_str_radix(&id, 16).map_err(|_| bad())?;
    let name = text(&value, "name").ok_or_else(bad)?;
    let listed = value["properties"].as_array();
    let properties = listed
        .into_iter()
        .flatten()
        .filter_map(|property| {
            Some(Property {
                name: text(property, "name")?,
                value: text(property, "value")?,
                signature: text(property, "signature"),
            })
        })
        .collect();
    Ok(Profile {
        uuid,
        name,
        properties,
    })
}

/// Читающая половина соединения: после рукопожатия расшифровывает все, что приходит.
pub struct Sealed {
    stream: TcpStream,
    reading: Option<cfb8::Decryptor<Aes128>>,
}

impl Sealed {
    pub fn new(stream: TcpStream) -> Self {
        Self {
            stream,
            reading: None,
        }
    }

    pub fn open_with(&mut self, secret: &Secret) {
        self.reading = cfb8::Decryptor::new_from_slices(secret, secret).ok();
    }
}

impl Read for Sealed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.stream.read(buf)?;
        if let Some(cipher) = &mut self.reading {
            cipher.decrypt(&mut buf[..n]);
        }
        Ok(n)
    }
}

/// Пишущая половина соединения.
pub struct Sealing<W> {
    out: W,
    writing: Option<cfb8::Encryptor<Aes128>>,
    scratch: Vec<u8>,
}

impl<W: Write> Sealing<W> {
    pub fn new(out: W) -> Self {
        Self {
            out,
            writing: None,
            scratch: Vec::new(),
        }
    }

    pub fn seal_with(&mut self, secret: &Secret) {
        self.writing = cfb8::Encryptor::new_from_slices(secret, secret).ok();
    }
}

impl<W: Write> Write for Sealing<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let Some(cipher) = &mut self.writing else {
            return self.out.write(buf);
        };
        // поток шифра нельзя откатить, поэтому кусок уходит целиком
        self.scratch.clear();
        self.scratch.extend_from_slice(buf);
        cipher.encrypt(&mut self.scratch);
        self.out.write_all(&self.scratch)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_hash_matches_java() {
        // примеры из описания протокола
        let hash = |name: &str| session_hash(name, &[], &[]);
        assert_eq!(hash("Notch"), "4ed1f46bbe04bc756bcb17c0c7ce3e4632f06a48");
        assert_eq!(hash("jeb_"), "-7c9d5b0044c130109a5d7b5fb5c317c02b4e28c1");
        assert_eq!(hash("simon"), "88e16a1019277b15d58faf0541e11910eb756f6");
    }

    #[test]
    fn sealed_bytes_open_again() {
        let secret = [7; 16];
        let mut sealing = Sealing::new(Vec::new());
        sealing.write_all(b"plain").expect("запись");
        sealing.seal_with(&secret);
        sealing.write_all(b"hidden").expect("запись");
        sealing.write_all(b" words").expect("запись");
        let (plain, hidden) = sealing.out.split_at(5);
        assert_eq!(plain, b"plain");
        assert_ne!(hidden, b"hidden words");
        let mut opened = hidden.to_vec();
        let mut cipher =
            cfb8::Decryptor::<Aes128>::new_from_slices(&secret, &secret).expect("ключ");
        cipher.decrypt(&mut opened);
        assert_eq!(opened, b"hidden words");
    }

    #[test]
    #[ignore = "нужна сеть"]
    fn mojang_answers_over_tls() {
        assert_eq!(has_joined(SESSION_HOST, "Notch", "0", None), Ok(None));
        let found = lookup(API_HOST, "Notch").expect("учетная запись");
        assert_eq!(found.0, 0x069a79f4_44e9_4726_a5be_fca90e38aaf5);
    }

    #[test]
    fn profile_is_read() {
        let body = r#"{"id":"069a79f444e94726a5befca90e38aaf5","name":"Notch",
            "properties":[{"name":"textures","value":"abc","signature":"def"}]}"#;
        let found = profile(body).expect("профиль");
        assert_eq!(found.uuid, 0x069a79f4_44e9_4726_a5be_fca90e38aaf5);
        assert_eq!(found.name, "Notch");
        assert_eq!(found.properties[0].signature.as_deref(), Some("def"));
    }
}
