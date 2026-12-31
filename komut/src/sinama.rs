//! `riscv-tests` programlarını çalıştırır. Program sonucunu `tohost` adresine yazar: 1 geçti, gerisi kalan sınamanın numarası.

use std::io::Write;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Instant;

use kirmik::bellek::{Memory, RAM};
use kirmik::elf::Image;
use kirmik::islemci::Cpu;

const LIMIT: u64 = 50_000_000;

fn check(path: &str) -> Result<u64, String> {
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let image = Image::parse(&bytes)?;
    let mut memory = Memory::new(16 << 20);
    image.load(&mut memory)?;
    let host = image.symbol("tohost").ok_or("tohost yok")?;
    let mut cpu = Cpu::new(memory);
    cpu.pc = image.entry;
    while cpu.count < LIMIT {
        cpu.run(1000);
        // `wfi`'de sınama kesmeyi bekler, saat ona kadar ilerletilir.
        if cpu.waiting {
            cpu.skip();
        }
        let told = cpu.memory.slice(host, 8).map_or(0, |bytes| u64::from_le_bytes(bytes.try_into().unwrap_or_default()));
        match told {
            0 => {}
            1 => return Ok(cpu.count),
            code => return Err(format!("{}. sınama kaldı", code >> 1)),
        }
    }
    Err(format!("bitmedi, pc {:#x}", cpu.pc))
}

pub fn run(files: &[String]) -> ExitCode {
    let (next, failed) = (AtomicUsize::new(0), AtomicUsize::new(0));
    thread::scope(|scope| {
        for _ in 0..thread::available_parallelism().map_or(1, usize::from) {
            scope.spawn(|| {
                while let Some(path) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(reason) = check(path) {
                        failed.fetch_add(1, Ordering::Relaxed);
                        println!("KALDI {path}: {reason}");
                    }
                }
            });
        }
    });
    let failed = failed.into_inner();
    println!("{} sınamadan {} geçti", files.len(), files.len() - failed);
    if failed == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

/// Tek başına çalışan bir programı M kipinde çalıştırır, `write` ve `exit` çağrılarını karşılar.
pub fn alone(path: &str) -> Result<(), String> {
    const WRITE: u64 = 64;
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let image = Image::parse(&bytes)?;
    let mut memory = Memory::new(16 << 20);
    image.load(&mut memory)?;
    let mut cpu = Cpu::new(memory);
    // Tuzaklar belleğin son sayfasındaki `j .` komutuna gelir. Kayan nokta açılır (mstatus.FS).
    let landing = RAM + (16 << 20) - 4096;
    cpu.memory.write(landing, &0x6f_u32.to_le_bytes());
    cpu.preset(landing);
    cpu.pc = image.entry;
    let started = Instant::now();
    loop {
        cpu.run(1000);
        if cpu.pc != landing {
            continue;
        }
        let (cause, place) = cpu.cause();
        if cause != 11 {
            return Err(format!("{cause} numaralı tuzak, pc {place:#x}"));
        }
        if cpu.x[17] != WRITE {
            eprintln!("{} komut, {:.0} milyon/sn", cpu.count, cpu.count as f64 / started.elapsed().as_secs_f64() / 1e6);
            return Ok(());
        }
        let text = cpu.memory.slice(cpu.x[11], cpu.x[12] as usize).ok_or("yazılacak yer bellekte değil")?;
        std::io::stdout().write_all(text).map_err(|error| error.to_string())?;
        cpu.pc = place + 4;
    }
}
