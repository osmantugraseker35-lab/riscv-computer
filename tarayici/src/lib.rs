//! Makinenin tarayıcı için dışa açılan yüzü.
//!
//! Sayfa `yer(boy)` ile yer ister, baytları oraya yazar ve bir işlev çağırır. Dönen veri `cikti()` adresinde durur,
//! sonraki çağrıya kadar geçerlidir.

use std::cell::RefCell;

use kirmik::islemci::State;
use kirmik::komut::decode;
use kirmik::makine::{Machine, Setup};

#[derive(Default)]
struct Session {
    input: Vec<u8>,
    output: Vec<u8>,
    firmware: Vec<u8>,
    kernel: Vec<u8>,
    disk: Vec<u8>,
    machine: Option<Machine>,
}

thread_local! {
    static SESSION: RefCell<Session> = RefCell::default();
}

fn with<T>(work: impl FnOnce(&mut Session) -> T) -> T {
    SESSION.with_borrow_mut(work)
}

/// Çalışan makineyle iş yapar, çıktının boyunu döndürür.
fn produce(work: impl FnOnce(&mut Machine, &mut Vec<u8>)) -> usize {
    with(|session| {
        session.output.clear();
        if let Some(machine) = &mut session.machine {
            work(machine, &mut session.output);
        }
        session.output.len()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn yer(size: usize) -> *mut u8 {
    with(|session| {
        session.input = vec![0; size];
        session.input.as_mut_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn cikti() -> *const u8 {
    with(|session| session.output.as_ptr())
}

/// Girdiyi yükler: 0 donanım yazılımı, 1 çekirdek, 2 disk.
#[unsafe(no_mangle)]
pub extern "C" fn yukle(kind: u32) {
    with(|session| {
        let bytes = std::mem::take(&mut session.input);
        match kind {
            0 => session.firmware = bytes,
            1 => session.kernel = bytes,
            _ => session.disk = bytes,
        }
    });
}

/// Makineyi kurar. Girdi 32 bayt tohum ve ardından çekirdek komut satırıdır. Olmazsa çıktıda nedeni durur.
#[unsafe(no_mangle)]
pub extern "C" fn ac(ram: usize, milliseconds: f64) -> usize {
    with(|session| {
        let input = std::mem::take(&mut session.input);
        let mut seed = [0; 32];
        let (random, arguments) = input.split_at(input.len().min(32));
        seed[..random.len()].copy_from_slice(random);
        // Eskisi gitmeden yenisi kurulursa bellek ikiye katlanır.
        session.machine = None;
        let setup = Setup {
            ram: ram << 20,
            firmware: session.firmware.clone(),
            kernel: session.kernel.clone(),
            disk: std::mem::take(&mut session.disk),
            arguments: String::from_utf8_lossy(arguments).into_owned(),
            seed,
            date: (milliseconds * 1e6) as u64,
        };
        session.output.clear();
        match Machine::new(setup) {
            Ok(machine) => session.machine = Some(machine),
            Err(problem) => session.output.extend(problem.bytes()),
        }
        session.output.len()
    })
}

/// 0 çalışıyor, 1 kesme bekliyor, 2 kapandı, 3 yeniden başlamak istiyor.
#[unsafe(no_mangle)]
pub extern "C" fn calis(budget: u32) -> u32 {
    with(|session| {
        let Some(machine) = &mut session.machine else { return 2 };
        match machine.run(budget.into()) {
            State::Running => 0,
            State::Waiting => 1,
            State::Off if machine.cpu.memory.devices.restart => 3,
            State::Off => 2,
        }
    })
}

/// Saati `ticks`'e yetiştirir (saniyede 10 milyon). Sıradaki zamanlayıcıya kalan süreyi verir.
#[unsafe(no_mangle)]
pub extern "C" fn saat(ticks: f64) -> f64 {
    with(|session| {
        session.machine.as_mut().map_or(0.0, |machine| {
            machine.cpu.sync(ticks as u64);
            machine.cpu.alarm().saturating_sub(machine.cpu.time()) as f64
        })
    })
}

/// Girdiyi klavyeden gelmiş gibi yollar.
#[unsafe(no_mangle)]
pub extern "C" fn yaz() {
    with(|session| {
        let input = std::mem::take(&mut session.input);
        if let Some(machine) = &mut session.machine {
            machine.send(&input);
        }
    });
}

/// Ekrana yazılanlar.
#[unsafe(no_mangle)]
pub extern "C" fn oku() -> usize {
    produce(|machine, output| *output = machine.receive())
}

/// İşlemcinin hâli, 64 bitlik sayılar olarak: komut sayısı, kip, pc, kök sayfa tablosu, kiplerdeki komutlar (4), hatalar
/// (16), kesmeler (16), diskten okunan ve yazılan sektörler, yazmaçlar (32).
#[unsafe(no_mangle)]
pub extern "C" fn durum() -> usize {
    produce(|machine, output| {
        let cpu = &machine.cpu;
        let head = [cpu.count, cpu.mode as u64, cpu.pc, cpu.memory.root.unwrap_or(0)];
        let tally = cpu.tally.modes.iter().chain(&cpu.tally.traps).chain(&cpu.tally.interrupts);
        let all = head.iter().chain(tally).chain(&cpu.memory.devices.disk.traffic).chain(&cpu.x[..32]);
        output.extend(all.flat_map(|value| value.to_le_bytes()));
    })
}

/// Sayfa başına bir bayt, son çağrıdan beri nasıl dokunulduğu.
#[unsafe(no_mangle)]
pub extern "C" fn harita() -> usize {
    produce(|machine, output| {
        let touched = &mut machine.cpu.memory.touched;
        output.extend_from_slice(touched);
        touched.fill(0);
    })
}

/// Adresin çevirisi: her basamak için girdinin yeri ve değeri.
#[unsafe(no_mangle)]
pub extern "C" fn cevir(address: u64) -> usize {
    produce(|machine, output| {
        for (place, entry) in machine.cpu.memory.walk(address) {
            output.extend(place.to_le_bytes());
            output.extend(entry.to_le_bytes());
        }
    })
}

/// `pc`'den başlayan komutlar, her satırda onaltılık adres, onaltılık komut ve yazılışı.
#[unsafe(no_mangle)]
pub extern "C" fn komutlar(count: u32) -> usize {
    produce(|machine, output| {
        let mut pc = machine.cpu.pc;
        for _ in 0..count {
            let Some(bits) = machine.cpu.peek(pc) else { break };
            let long = bits & 3 == 3;
            output.extend(format!("{pc:x}\t{bits:0width$x}\t{}\n", decode(bits).text(pc), width = if long { 8 } else { 4 }).bytes());
            pc = pc.wrapping_add(if long { 4 } else { 2 });
        }
    })
}

/// Diskin şimdiki hâli.
#[unsafe(no_mangle)]
pub extern "C" fn disk() -> usize {
    produce(|machine, output| output.extend_from_slice(&machine.cpu.memory.devices.disk.content))
}

/// Makineyi kapatır, diski sonraki açılışa saklar.
#[unsafe(no_mangle)]
pub extern "C" fn kapat() {
    with(|session| {
        if let Some(mut machine) = session.machine.take() {
            session.disk = std::mem::take(&mut machine.cpu.memory.devices.disk.content);
        }
    });
}
