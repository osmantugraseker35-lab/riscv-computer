use std::io::{Read, Write, stdin, stdout};
use std::process::ExitCode;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use kirmik::durum::FREQUENCY;
use kirmik::islemci::State;
use kirmik::makine::{Machine, Setup};

mod sinama;

const USAGE: &str = "Kullanım: kirmik <çekirdek> --bios <dosya> [seçenekler]

  --bios <dosya>     M kipinde çalışacak donanım yazılımı (OpenSBI fw_dynamic)
  --disk <dosya>     Disk görüntüsü, yazılanlar yalnızca bellekte kalır
  --yaz              Kapanınca diski dosyaya geri yazar
  --satir <metin>    Çekirdek komut satırı
  --bellek <MiB>     Ana bellek, varsayılan 256
  --gir <metin>      Açılışta klavyeden gelmiş gibi yazılır, \\n satır sonudur
  --hizli            Saat gerçek zamana değil çalışan komut sayısına bağlanır

Çıkmak için Ctrl-A, ardından x.

  kirmik sina <elf>...   riscv-tests programlarını çalıştırır
  kirmik kos <elf>       Tek başına bir programı çalıştırır, write ve exit çağrılarını karşılar";

/// Bu kadar komutta bir klavyeye ve saate bakılır.
const SLICE: u64 = 1_000_000;
const ESCAPE: u8 = 1;

struct Options {
    kernel: String,
    firmware: String,
    disk: Option<String>,
    keep: bool,
    arguments: String,
    ram: usize,
    typed: String,
    counted: bool,
}

fn options(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut found = Options {
        kernel: String::new(),
        firmware: String::new(),
        disk: None,
        keep: false,
        arguments: "console=ttyS0 root=/dev/vda rw".into(),
        ram: 256,
        typed: String::new(),
        counted: false,
    };
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} bir değer ister"));
        match arg.as_str() {
            "--bios" => found.firmware = value()?,
            "--disk" => found.disk = Some(value()?),
            "--satir" => found.arguments = value()?,
            "--bellek" => found.ram = value()?.parse().map_err(|_| "--bellek bir sayı ister")?,
            "--gir" => found.typed = value()?.replace("\\n", "\n"),
            "--yaz" => found.keep = true,
            "--hizli" => found.counted = true,
            _ if arg.starts_with('-') || !found.kernel.is_empty() => return Err(format!("{arg} anlaşılmadı")),
            _ => found.kernel = arg,
        }
    }
    if found.kernel.is_empty() || found.firmware.is_empty() {
        return Err("çekirdek ve --bios gerekli".into());
    }
    if !(16..=4096).contains(&found.ram) {
        return Err("bellek 16 ile 4096 MiB arasında olmalı".into());
    }
    Ok(found)
}

fn seed() -> [u8; 32] {
    use std::hash::{BuildHasher, RandomState};
    let mut bytes = [0; 32];
    for part in bytes.as_chunks_mut::<8>().0 {
        part.copy_from_slice(&RandomState::new().hash_one(0).to_le_bytes());
    }
    bytes
}

fn run(options: &Options) -> Result<u32, String> {
    let open = |path: &str| std::fs::read(path).map_err(|error| format!("{path}: {error}"));
    let setup = Setup {
        ram: options.ram << 20,
        firmware: open(&options.firmware)?,
        kernel: open(&options.kernel)?,
        disk: Vec::new(),
        arguments: options.arguments.clone(),
        seed: seed(),
        date: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_nanos() as u64),
    };
    let disk = options.disk.as_deref().map_or(Ok(Vec::new()), open)?;
    let mut machine = Machine::new(Setup { disk, ..setup.clone() })?;
    machine.send(options.typed.as_bytes());

    let (keys, typed) = mpsc::channel();
    thread::spawn(move || {
        let mut buffer = [0; 256];
        while let Ok(count @ 1..) = stdin().read(&mut buffer) {
            if keys.send(buffer[..count].to_vec()).is_err() {
                break;
            }
        }
    });

    // Çıktı bir dosyaya gidiyorsa ya da klavye yoksa ham kip açılamaz, sorun değil.
    let raw = enable_raw_mode().is_ok();
    let started = Instant::now();
    let mut escaped = false;
    let code = 'power: loop {
        while let Ok(bytes) = typed.try_recv() {
            let mut kept = Vec::with_capacity(bytes.len());
            for byte in bytes {
                match (std::mem::take(&mut escaped), byte) {
                    (false, ESCAPE) => escaped = true,
                    (true, b'x') => break 'power 0,
                    _ => kept.push(byte),
                }
            }
            machine.send(&kept);
        }
        if !options.counted {
            machine.cpu.sync(started.elapsed().as_nanos() as u64 / (1_000_000_000 / FREQUENCY));
        }
        let state = machine.run(SLICE);
        let written = machine.receive();
        if !written.is_empty() {
            let mut screen = stdout().lock();
            let _ = screen.write_all(&written).and_then(|()| screen.flush());
        }
        match state {
            State::Running => {}
            State::Waiting if options.counted => machine.cpu.skip(),
            State::Waiting => thread::sleep(Duration::from_millis(1)),
            State::Off if machine.cpu.memory.devices.restart => {
                let disk = std::mem::take(&mut machine.cpu.memory.devices.disk.content);
                machine = Machine::new(Setup { disk, ..setup.clone() })?;
            }
            State::Off => break machine.cpu.memory.devices.off.unwrap_or(0),
        }
    };
    if raw {
        let _ = disable_raw_mode();
    }
    if let (true, Some(path)) = (options.keep, &options.disk) {
        std::fs::write(path, &machine.cpu.memory.devices.disk.content).map_err(|error| format!("{path}: {error}"))?;
    }
    eprintln!("\r\n{:.1} saniyede {} milyon komut", started.elapsed().as_secs_f64(), machine.cpu.count / 1_000_000);
    Ok(code)
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1).peekable();
    match args.peek().map(String::as_str) {
        Some("sina") => return sinama::run(&args.skip(1).collect::<Vec<_>>()),
        Some("kos") => {
            return match sinama::alone(&args.nth(1).unwrap_or_default()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(problem) => {
                    eprintln!("{problem}");
                    ExitCode::FAILURE
                }
            };
        }
        None | Some("--yardim" | "--help" | "-h") => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    match options(args).and_then(|options| run(&options)) {
        Ok(code) => ExitCode::from(code as u8),
        Err(problem) => {
            eprintln!("{problem}");
            ExitCode::from(2)
        }
    }
}
