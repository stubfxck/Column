use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use column_server::{Config, GAME_VERSION, Server};

const USAGE: &str = "column [параметры]
  --address АДРЕС:ПОРТ  где слушать (127.0.0.1:25565)
  --data КАТАЛОГ        вывод генератора данных ванили (reference/vanilla-data)
  --seed ЗЕРНО          зерно мира, число или строка (случайное)
  --view-distance N     дальность видимости в чанках, 2..32 (10)
  --max-players N       сколько игроков пускать (20)
  --threads N           потоки генерации (по числу ядер)
  --motd ТЕКСТ          строка в списке серверов";

/// Строка как зерно: число берется как есть, иначе `String.hashCode`.
fn parse_seed(text: &str) -> i64 {
    text.parse().unwrap_or_else(|_| {
        let hash = text
            .encode_utf16()
            .fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(i32::from(c)));
        i64::from(hash)
    })
}

fn random_seed() -> i64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let hash = column_worldgen::md5(format!("{now}:{}", std::process::id()).as_bytes());
    i64::from_le_bytes(hash[..8].try_into().expect("8 байт"))
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Config, String> {
    let mut config = Config::default();
    let mut seed = None;
    while let Some(name) = args.next() {
        let mut value = || args.next().ok_or(format!("{name}: нет значения"));
        let number = |v: String, min: i64, max: i64| {
            v.parse::<i64>()
                .ok()
                .filter(|n| (min..=max).contains(n))
                .ok_or(format!("{name}: нужно число от {min} до {max}"))
        };
        match name.as_str() {
            "--address" => config.address = value()?,
            "--data" => config.data_dir = value()?.into(),
            "--seed" => seed = Some(parse_seed(&value()?)),
            "--view-distance" => config.view_distance = number(value()?, 2, 32)? as i32,
            "--max-players" => config.max_players = number(value()?, 1, 10_000)? as u32,
            "--threads" => config.threads = number(value()?, 1, 1024)? as usize,
            "--motd" => config.motd = value()?,
            _ => return Err(format!("неизвестный параметр {name}")),
        }
    }
    config.seed = seed.unwrap_or_else(random_seed);
    Ok(config)
}

fn main() -> ExitCode {
    let config = match parse(std::env::args().skip(1)) {
        Ok(config) => config,
        Err(e) => {
            eprintln!("{e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let seed = config.seed;
    println!(
        "Column для Java Edition {GAME_VERSION}, данные из {}",
        config.data_dir.display()
    );
    let server = match Server::bind(config) {
        Ok(server) => server,
        Err(e) => {
            eprintln!("не удалось запустить: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("зерно {seed}, слушаю {}", server.address());
    match server.run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("сервер остановлен с ошибкой: {e}");
            ExitCode::FAILURE
        }
    }
}
