use std::io::BufRead;
use std::process::ExitCode;

use column_server::{Config, Console, GAME_VERSION, Server, parse_seed};

const USAGE: &str = "column [параметры]
  --properties ФАЙЛ     настройки в формате server.properties (server.properties, если есть)
  --address АДРЕС:ПОРТ  где слушать (127.0.0.1:25565)
  --data КАТАЛОГ        вывод генератора данных ванили (reference/vanilla-data)
  --world КАТАЛОГ       папка мира (world)
  --seed ЗЕРНО          зерно нового мира, число или строка (случайное)
  --view-distance N     дальность видимости в чанках, 2..32 (10)
  --lookahead N         сколько чанков по курсу полета грузить заранее, 0..32 (5)
  --simulation-distance N  дальность симуляции в чанках, 2..32 (10)
  --random-tick-speed N случайных тиков на секцию чанка за тик, 0..4096 (3)
  --max-players N       сколько игроков пускать (20)
  --threads N           потоки генерации (по числу ядер)
  --motd ТЕКСТ          строка в списке серверов
  --profile             печатать долгие тики, ожидание чанков и время генерации
  --tuning ФАЙЛ         режим и настройки ядра, перечитываются на ходу
                        (customisation/core.properties)

Команды вводятся в консоли с чертой или без, список по help.
stop или Ctrl+C останавливает сервер и сохраняет мир.";

/// Настройки: сначала `server.properties` (из `--properties` или рядом, если он есть), поверх него
/// параметры запуска.
fn parse(args: Vec<String>) -> Result<Config, String> {
    let mut config = Config {
        world_dir: Some("world".into()),
        ops_file: Some("ops.json".into()),
        lists_dir: Some(".".into()),
        properties_file: Some("server.properties".into()),
        tuning_file: Some("customisation/core.properties".into()),
        ..Config::default()
    };
    let asked = args.iter().position(|a| a == "--properties");
    let file = match asked {
        Some(at) => Some(
            args.get(at + 1)
                .ok_or("--properties: нет значения")?
                .as_str(),
        ),
        None => Some("server.properties").filter(|f| std::path::Path::new(f).is_file()),
    };
    if let Some(file) = file {
        config.properties_file = Some(file.into());
        let text = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
        let warnings = config
            .apply_properties(&text)
            .map_err(|e| format!("{file}: {e}"))?;
        for warning in warnings {
            eprintln!("{file}: {warning}");
        }
    }
    let mut args = args.into_iter();
    while let Some(name) = args.next() {
        let mut value = || args.next().ok_or(format!("{name}: нет значения"));
        let number = |v: String, min: i64, max: i64| {
            v.parse::<i64>()
                .ok()
                .filter(|n| (min..=max).contains(n))
                .ok_or(format!("{name}: нужно число от {min} до {max}"))
        };
        match name.as_str() {
            "--properties" => {
                value()?;
            }
            "--address" => config.address = value()?,
            "--data" => config.data_dir = value()?.into(),
            "--world" => config.world_dir = Some(value()?.into()),
            "--seed" => config.seed = Some(parse_seed(&value()?)),
            "--view-distance" => config.view_distance = number(value()?, 2, 32)? as i32,
            "--lookahead" => config.lookahead = number(value()?, 0, 32)? as u32,
            "--simulation-distance" => {
                config.simulation_distance = number(value()?, 2, 32)? as i32;
            }
            "--random-tick-speed" => {
                config.random_tick_speed = Some(number(value()?, 0, 4096)? as u32);
            }
            "--max-players" => config.max_players = number(value()?, 1, 10_000)? as u32,
            "--threads" => config.threads = number(value()?, 1, 1024)? as usize,
            "--motd" => config.motd = value()?,
            "--profile" => config.profile = true,
            "--tuning" => config.tuning_file = Some(value()?.into()),
            _ => return Err(format!("неизвестный параметр {name}")),
        }
    }
    Ok(config)
}

/// Команды из консоли.
fn console(console: Console) {
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else {
                return;
            };
            if !line.trim().is_empty() && !console.run(&line) {
                return;
            }
        }
    });
}

/// Ctrl+C и SIGTERM останавливают сервер с сохранением мира, повторный сигнал убивает сразу.
#[cfg(unix)]
mod signals {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use column_server::Stopper;

    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;
    const SIG_DFL: usize = 0;

    static ASKED: AtomicBool = AtomicBool::new(false);

    unsafe extern "C" {
        fn signal(number: i32, handler: usize) -> usize;
    }

    extern "C" fn ask(number: i32) {
        ASKED.store(true, Ordering::Release);
        // SAFETY: signal разрешено вызывать из обработчика.
        unsafe { signal(number, SIG_DFL) };
    }

    pub fn watch(stopper: Stopper) {
        for number in [SIGINT, SIGTERM] {
            // SAFETY: обработчик только пишет в атомарную переменную и зовет signal.
            unsafe { signal(number, ask as *const () as usize) };
        }
        std::thread::spawn(move || {
            while !ASKED.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(100));
            }
            println!("остановка");
            stopper.stop();
        });
    }
}

fn main() -> ExitCode {
    let config = match parse(std::env::args().skip(1).collect()) {
        Ok(config) => config,
        Err(e) => {
            eprintln!("{e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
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
    println!("зерно {}, слушаю {}", server.seed(), server.address());
    console(server.console());
    #[cfg(unix)]
    signals::watch(server.stopper());
    match server.run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("сервер остановлен с ошибкой: {e}");
            ExitCode::FAILURE
        }
    }
}
