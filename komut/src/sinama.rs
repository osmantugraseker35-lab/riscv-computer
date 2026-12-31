//! `riscv-tests` programlarını çalıştırır. Program sonucunu `tohost` adresine yazar: 1 geçti, gerisi kalan sınamanın numarası.

use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use kirmik::bellek::Memory;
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
