//! Вход с проверкой учетной записи против подставного сервера сессий.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use aes::Aes128;
use cfb8::cipher::KeyIvInit;
use column_protocol::wire::{Reader, Writer};
use column_protocol::{PROTOCOL_VERSION, frame, ids};
use column_server::{Config, Server};
use getrandom::SysRng;
use rsa::pkcs8::DecodePublicKey;
use rsa::{Pkcs1v15Encrypt, PublicKey};

const ID: &str = "069a79f444e94726a5befca90e38aaf5";

/// Отвечает за сервер сессий: пускает только `Steve`.
fn mojang() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("порт");
    let address = listener.local_addr().expect("адрес");
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut lines = BufReader::new(stream.try_clone().expect("поток"));
            let mut request = String::new();
            let _ = lines.read_line(&mut request);
            let mut line = String::new();
            while lines.read_line(&mut line).is_ok_and(|n| n > 2) {
                line.clear();
            }
            let known = request.contains("username=Steve&serverId=");
            let body = format!(
                "{{\"id\":\"{ID}\",\"name\":\"Steve\",\"properties\":[{{\"name\":\"textures\",\
                 \"value\":\"skin\",\"signature\":\"sign\"}}]}}"
            );
            let answer = if known {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            } else {
                "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".into()
            };
            let mut stream = stream;
            let _ = stream.write_all(answer.as_bytes());
        }
    });
    format!("http://{address}")
}

/// Расшифровывающая половина соединения клиента.
struct Opened {
    stream: TcpStream,
    cipher: Option<cfb8::Decryptor<Aes128>>,
}

impl Read for Opened {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.stream.read(buf)?;
        if let Some(cipher) = &mut self.cipher {
            cipher.decrypt(&mut buf[..n]);
        }
        Ok(n)
    }
}

fn body(packet: &[u8]) -> (i32, Reader<'_>) {
    let mut r = Reader::new(packet);
    let id = r.varint().expect("номер пакета");
    (id, r)
}

fn array(r: &mut Reader) -> Vec<u8> {
    let size = r.varint().expect("длина") as usize;
    r.take(size).expect("байты").to_vec()
}

/// Доводит вход до ответа сервера после шифрования.
fn hello(address: std::net::SocketAddr, name: &str) -> (BufReader<Opened>, Option<usize>, Vec<u8>) {
    let mut out = TcpStream::connect(address).expect("соединение");
    out.set_read_timeout(Some(Duration::from_secs(30)))
        .expect("срок");
    let mut input = BufReader::new(Opened {
        stream: out.try_clone().expect("поток"),
        cipher: None,
    });
    let mut w = Writer::packet(ids::handshake_sb::INTENTION);
    w.varint(PROTOCOL_VERSION);
    w.string("localhost");
    w.u16(address.port());
    w.varint(2);
    let mut bytes = frame::encode(&w.into_vec(), None);
    let mut w = Writer::packet(ids::login_sb::HELLO);
    w.string(name);
    w.uuid(0);
    bytes.extend(frame::encode(&w.into_vec(), None));
    out.write_all(&bytes).expect("отправка");

    let request = frame::read(&mut input, None).expect("прием");
    let (id, mut r) = body(&request);
    assert_eq!(id, ids::login_cb::HELLO);
    assert_eq!(r.string(20).expect("имя сервера"), "");
    let public = PublicKey::from_public_key_der(&array(&mut r)).expect("ключ");
    let token = array(&mut r);
    assert!(r.bool().expect("признак"));

    let secret = [42u8; 16];
    let seal = |data: &[u8]| {
        public
            .encrypt(&mut SysRng, Pkcs1v15Encrypt, data)
            .expect("шифрование")
    };
    let mut w = Writer::packet(ids::login_sb::KEY);
    w.byte_array(&seal(&secret));
    w.byte_array(&seal(&token));
    out.write_all(&frame::encode(&w.into_vec(), None))
        .expect("отправка");
    input.get_mut().cipher = cfb8::Decryptor::new_from_slices(&secret, &secret).ok();

    let first = frame::read(&mut input, None).expect("прием");
    let (id, mut r) = body(&first);
    if id != ids::login_cb::LOGIN_COMPRESSION {
        return (input, None, first);
    }
    let threshold = Some(r.varint().expect("порог") as usize);
    let finished = frame::read(&mut input, threshold).expect("прием");
    (input, threshold, finished)
}

#[test]
fn accounts_are_checked_and_the_stream_is_encrypted() {
    let data_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../reference/vanilla-data");
    if !std::path::Path::new(data_dir).join("data").is_dir() {
        eprintln!("reference/vanilla-data не найден, тест пропущен");
        return;
    }
    let host = mojang();
    let server = Server::bind(Config {
        address: "127.0.0.1:0".into(),
        data_dir: data_dir.into(),
        online_mode: true,
        session_host: host.clone(),
        api_host: host,
        view_distance: 2,
        ..Config::default()
    })
    .expect("сервер");
    let address = server.address();
    let stopper = server.stopper();
    let running = std::thread::spawn(move || server.run());

    let (_input, threshold, finished) = hello(address, "Steve");
    assert!(threshold.is_some(), "Steve не пущен");
    let (id, mut r) = body(&finished);
    assert_eq!(id, ids::login_cb::LOGIN_FINISHED);
    assert_eq!(
        r.uuid().expect("UUID"),
        u128::from_str_radix(ID, 16).unwrap()
    );
    assert_eq!(r.string(16).expect("имя"), "Steve");
    assert_eq!(r.varint().expect("свойства"), 1);
    assert_eq!(r.string(64).expect("свойство"), "textures");
    assert_eq!(r.string(32767).expect("значение"), "skin");

    let (_input, threshold, refusal) = hello(address, "Eve");
    assert!(threshold.is_none());
    let (id, mut r) = body(&refusal);
    assert_eq!(id, ids::login_cb::LOGIN_DISCONNECT);
    let reason = r.string(32767).expect("причина");
    assert!(reason.contains("unverified_username"), "{reason}");

    stopper.stop();
    running.join().expect("поток").expect("сервер остановлен");
}
