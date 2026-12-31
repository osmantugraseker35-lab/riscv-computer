//! Denetim yazmaçları, ayrıcalık kipleri, tuzaklar ve kesmeler.

use crate::bellek::{Trap, View};
use crate::islemci::Cpu;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Mode {
    User = 0,
    Supervisor = 1,
    Machine = 3,
}

impl Mode {
    fn from_bits(bits: u64) -> Self {
        match bits & 3 {
            0 => Self::User,
            1 => Self::Supervisor,
            _ => Self::Machine,
        }
    }
}

const SIE: u64 = 1 << 1;
const MIE: u64 = 1 << 3;
const SPIE: u64 = 1 << 5;
const MPIE: u64 = 1 << 7;
const SPP: u64 = 1 << 8;
const MPP: u64 = 3 << 11;
const FS: u64 = 3 << 13;
const MPRV: u64 = 1 << 17;
const SUM: u64 = 1 << 18;
const MXR: u64 = 1 << 19;
const TVM: u64 = 1 << 20;
const TW: u64 = 1 << 21;
const TSR: u64 = 1 << 22;
/// U ve S kiplerinde de 64 bit.
const WIDE: u64 = 0xa << 32;
const SUPERVISOR_STATUS: u64 = SIE | SPIE | SPP | FS | SUM | MXR;
const MACHINE_STATUS: u64 = SUPERVISOR_STATUS | MIE | MPIE | MPP | MPRV | TVM | TW | TSR;

const SSIP: u64 = 1 << 1;
const MSIP: u64 = 1 << 3;
const STIP: u64 = 1 << 5;
const MTIP: u64 = 1 << 7;
const SEIP: u64 = 1 << 9;
const MEIP: u64 = 1 << 11;
const SUPERVISOR_LINES: u64 = SSIP | STIP | SEIP;
/// Aynı anda gelenlerin sırası.
const PRIORITY: [u32; 6] = [11, 3, 7, 9, 1, 5];

/// S kipine devredilebilen hatalar: M kipinden çağrı dışında hepsi.
const DELEGABLE: u64 = 0xb3ff;
/// RV64IMAFDC, S ve U kipleri.
const ISA: u64 = 2 << 62 | 1 << 20 | 1 << 18 | 1 << 12 | 1 << 8 | 1 << 5 | 1 << 3 | 1 << 2 | 1;
/// `menvcfg`: S kipinin kendi zamanlayıcısı var.
const STCE: u64 = 1 << 63;
const FIOM: u64 = 1;

pub const ILLEGAL: u64 = 2;
pub const BREAKPOINT: u64 = 3;
const CALL: u64 = 8;

/// Saniyedeki zaman birimi.
pub const FREQUENCY: u64 = 10_000_000;
/// Bir zaman birimi kaç komut sürer: işlemci 640 MHz'de komut başına bir çevrim çalışıyor görünür.
pub const PACE: u64 = 64;

#[derive(Clone, Default)]
pub struct Control {
    status: u64,
    medeleg: u64,
    mideleg: u64,
    mie: u64,
    /// Yazılımın kurduğu kesmeler. Aygıtlardan gelenler okunurken eklenir.
    software: u64,
    mtvec: u64,
    mcounteren: u64,
    menvcfg: u64,
    mscratch: u64,
    mepc: u64,
    mcause: u64,
    mtval: u64,
    stvec: u64,
    scounteren: u64,
    senvcfg: u64,
    sscratch: u64,
    sepc: u64,
    scause: u64,
    stval: u64,
    satp: u64,
    pub stimecmp: u64,
    /// `mcycle` ve `minstret`.
    cycle: Counter,
    retired: Counter,
}

/// Komut sayacından türeyen sayaç. Durunca değeri, çalışırken sayaçla farkı tutulur.
#[derive(Clone, Copy, Default)]
struct Counter {
    value: u64,
    stopped: bool,
}

impl Counter {
    fn read(self, count: u64) -> u64 {
        if self.stopped { self.value } else { self.value.wrapping_add(count) }
    }

    fn set(&mut self, value: u64, count: u64) {
        self.value = if self.stopped { value } else { value.wrapping_sub(count) };
    }

    fn stop(&mut self, stopped: bool, count: u64) {
        let value = self.read(count);
        self.stopped = stopped;
        self.set(value, count);
    }
}

impl Control {
    pub fn float_on(&self) -> bool {
        self.status & FS != 0
    }

    pub fn float_dirty(&mut self) {
        self.status |= FS;
    }
}

impl Cpu {
    pub fn time(&self) -> u64 {
        self.epoch.wrapping_add(self.count / PACE)
    }

    fn own_timer(&self) -> bool {
        self.control.menvcfg & STCE != 0
    }

    pub fn pending(&self) -> u64 {
        let (control, devices) = (&self.control, &self.memory.devices);
        let time = self.time();
        let mut lines = control.software;
        let mut raise = |line: u64, up: bool| {
            if up {
                lines |= line;
            }
        };
        raise(MSIP, devices.clint.software);
        raise(MTIP, time >= devices.clint.compare);
        raise(STIP, control.menvcfg & STCE != 0 && time >= control.stimecmp);
        raise(MEIP, devices.plic.raised(0));
        raise(SEIP, devices.plic.raised(1));
        lines
    }

    /// Bekleyen ve izinli bir kesme var mı? `wfi` genel izinlere bakmaz.
    pub fn awake(&self) -> bool {
        self.pending() & self.control.mie != 0
    }

    /// Sıradaki zamanlayıcı kesmesinin anı.
    pub fn alarm(&self) -> u64 {
        let compare = self.memory.devices.clint.compare;
        if self.own_timer() { compare.min(self.control.stimecmp) } else { compare }
    }

    /// Alınması gereken kesme varsa alır.
    pub fn interrupt(&mut self) {
        let ready = self.pending() & self.control.mie;
        if ready == 0 {
            return;
        }
        let (status, delegated) = (self.control.status, self.control.mideleg);
        let machine = self.mode < Mode::Machine || status & MIE != 0;
        let supervisor = self.mode < Mode::Supervisor || self.mode == Mode::Supervisor && status & SIE != 0;
        let mut taken = 0;
        if machine {
            taken = ready & !delegated;
        }
        if taken == 0 && supervisor {
            taken = ready & delegated;
        }
        if let Some(line) = PRIORITY.into_iter().find(|line| taken >> line & 1 == 1) {
            self.enter(1 << 63 | u64::from(line), 0, delegated >> line & 1 == 1);
        }
    }

    /// İşletim sistemi olmadan çalışmak için: tuzakların geleceği yer, açık kayan nokta birimi.
    pub fn preset(&mut self, vector: u64) {
        self.control.mtvec = vector;
        self.control.status |= FS;
    }

    /// Son tuzağın nedeni ve olduğu yer.
    pub fn cause(&self) -> (u64, u64) {
        (self.control.mcause, self.control.mepc)
    }

    pub fn trap(&mut self, trap: Trap) {
        let down = self.mode < Mode::Machine && self.control.medeleg >> trap.cause & 1 == 1;
        self.enter(trap.cause, trap.value, down);
    }

    fn enter(&mut self, cause: u64, value: u64, supervisor: bool) {
        let from = self.mode as u64;
        let table = if cause >> 63 == 1 { &mut self.tally.interrupts } else { &mut self.tally.traps };
        table[cause as usize & 15] += 1;
        let control = &mut self.control;
        let status = control.status;
        let vector = if supervisor {
            (control.scause, control.stval, control.sepc) = (cause, value, self.pc);
            control.status = status & !(SPP | SPIE | SIE) | (from & 1) << 8 | (status & SIE) << 4;
            self.mode = Mode::Supervisor;
            control.stvec
        } else {
            (control.mcause, control.mtval, control.mepc) = (cause, value, self.pc);
            control.status = status & !(MPP | MPIE | MIE) | from << 11 | (status & MIE) << 4;
            self.mode = Mode::Machine;
            control.mtvec
        };
        let offset = if vector & 1 == 1 && cause >> 63 == 1 { 4 * (cause & 63) } else { 0 };
        self.pc = (vector & !3).wrapping_add(offset);
        self.look();
    }

    /// Kip ya da durum değişince veri erişimlerinin gözünü yeniler.
    pub fn look(&mut self) {
        let status = self.control.status;
        let mode = if self.mode == Mode::Machine && status & MPRV != 0 { Mode::from_bits(status >> 11) } else { self.mode };
        self.memory.view = match mode {
            Mode::User => View::User,
            Mode::Supervisor if status & SUM != 0 => View::Reaching,
            Mode::Supervisor => View::Supervisor,
            Mode::Machine => View::Physical,
        };
        self.memory.leave = true;
    }

    pub fn fetch_view(&self) -> View {
        match self.mode {
            Mode::User => View::User,
            Mode::Supervisor => View::Supervisor,
            Mode::Machine => View::Physical,
        }
    }

    fn set_status(&mut self, value: u64) {
        let mut value = value & MACHINE_STATUS;
        if value & MPP == 2 << 11 {
            value = value & !MPP | self.control.status & MPP;
        }
        let readable = value & MXR != 0;
        if readable != self.memory.readable {
            self.memory.readable = readable;
            self.memory.flush();
        }
        self.control.status = value;
        self.look();
    }

    fn status(&self) -> u64 {
        let status = self.control.status;
        status | WIDE | if status & FS == FS { 1 << 63 } else { 0 }
    }

    /// `mret`, `sret`, `wfi`, `sfence.vma`, `ecall`, `ebreak`. `next` bir sonraki komutun adresidir.
    pub fn privileged(&mut self, bits: u32, next: u64) -> Result<u64, Trap> {
        let illegal = Trap { cause: ILLEGAL, value: bits.into() };
        let status = self.control.status;
        self.memory.leave = true;
        match bits {
            0x0000_0073 => Err(Trap { cause: CALL + self.mode as u64, value: 0 }),
            0x0010_0073 => Err(Trap { cause: BREAKPOINT, value: self.pc }),
            0x3020_0073 if self.mode == Mode::Machine => {
                self.mode = Mode::from_bits(status >> 11);
                let kept = if self.mode == Mode::Machine { status } else { status & !MPRV };
                self.control.status = kept & !(MPP | MIE) | (status & MPIE) >> 4 | MPIE;
                self.look();
                Ok(self.control.mepc)
            }
            0x1020_0073 if self.mode == Mode::Machine || self.mode == Mode::Supervisor && status & TSR == 0 => {
                self.mode = Mode::from_bits(status >> 8 & 1);
                self.control.status = status & !(SPP | SIE | MPRV) | (status & SPIE) >> 4 | SPIE;
                self.look();
                Ok(self.control.sepc)
            }
            0x1050_0073 if self.mode == Mode::Machine || self.mode == Mode::Supervisor && status & TW == 0 => {
                self.waiting = true;
                Ok(next)
            }
            _ if bits & 0xfe00_7fff == 0x1200_0073 => {
                if self.mode == Mode::User || self.mode == Mode::Supervisor && status & TVM != 0 {
                    return Err(illegal);
                }
                self.memory.flush();
                Ok(next)
            }
            _ => Err(illegal),
        }
    }

    /// `csrrw`, `csrrs`, `csrrc` ve anlık değerli biçimleri.
    pub fn control(&mut self, bits: u32) -> Result<(), Trap> {
        let illegal = Trap { cause: ILLEGAL, value: bits.into() };
        let (number, kind) = (bits >> 20, bits >> 12 & 7);
        let (rd, field) = (bits as usize >> 7 & 31, bits as usize >> 15 & 31);
        let operand = if kind >= 4 { field as u64 } else { self.x[field] };
        let write = kind & 3 == 1 || field != 0;
        if number >> 8 & 3 > self.mode as u32 || write && number >> 10 == 3 {
            return Err(illegal);
        }
        let old = self.read_control(number).ok_or(illegal)?;
        if write {
            // `mip` okununca PLIC'in hattı da görünür, ama geri yazılan yalnızca yazılımın kendi bitidir.
            let base = if number == 0x344 || number == 0x144 { self.control.software } else { old };
            let value = match kind & 3 {
                1 => operand,
                2 => base | operand,
                _ => base & !operand,
            };
            self.write_control(number, value).ok_or(illegal)?;
            self.memory.leave = true;
        }
        if rd != 0 {
            self.x[rd] = old;
        }
        Ok(())
    }

    fn counter_open(&self, number: u32) -> bool {
        let bit = 1 << (number & 31);
        let (machine, supervisor) = (self.control.mcounteren & bit != 0, self.control.scounteren & bit != 0);
        match self.mode {
            Mode::Machine => true,
            Mode::Supervisor => machine,
            Mode::User => machine && supervisor,
        }
    }

    fn timer_open(&self) -> bool {
        self.mode == Mode::Machine || self.own_timer() && self.control.mcounteren & 2 != 0
    }

    fn read_control(&self, number: u32) -> Option<u64> {
        let control = &self.control;
        Some(match number {
            0x001..=0x003 if !control.float_on() => return None,
            0x001 => u64::from(self.flags),
            0x002 => u64::from(self.rounding),
            0x003 => u64::from(self.rounding << 5 | self.flags),
            0x100 => self.status() & (SUPERVISOR_STATUS | 1 << 63 | 2 << 32),
            0x104 => control.mie & control.mideleg,
            0x105 => control.stvec,
            0x106 => control.scounteren,
            0x10a => control.senvcfg,
            0x140 => control.sscratch,
            0x141 => control.sepc,
            0x142 => control.scause,
            0x143 => control.stval,
            0x144 => self.pending() & control.mideleg,
            0x14d if self.timer_open() => control.stimecmp,
            0x180 if self.mode == Mode::Supervisor && control.status & TVM != 0 => return None,
            0x180 => control.satp,
            0x300 => self.status(),
            0x301 => ISA,
            0x302 => control.medeleg,
            0x303 => control.mideleg,
            0x304 => control.mie,
            0x305 => control.mtvec,
            0x306 => control.mcounteren,
            0x30a => control.menvcfg,
            0x320 => u64::from(control.cycle.stopped) | u64::from(control.retired.stopped) << 2,
            0x323..=0x33f => 0,
            0x340 => control.mscratch,
            0x341 => control.mepc,
            0x342 => control.mcause,
            0x343 => control.mtval,
            0x344 => self.pending(),
            0x3a0 | 0x3a2 => self.memory.guard.settings(number as usize - 0x3a0),
            0x3b0..=0x3bf => self.memory.guard.address(number as usize - 0x3b0),
            // Hata ayıklama tetikleyicisi yok.
            0x7a0..=0x7a3 => 0,
            0xb00 => control.cycle.read(self.count),
            0xb02 => control.retired.read(self.count),
            0xb03..=0xb1f => 0,
            0xc00..=0xc1f if !self.counter_open(number) => return None,
            0xc00 => control.cycle.read(self.count),
            0xc01 => self.time(),
            0xc02 => control.retired.read(self.count),
            0xc03..=0xc1f => 0,
            // Üretici, mimari, sürüm, çekirdek numarası, yapılandırma adresi.
            0xf11..=0xf15 => 0,
            _ => return None,
        })
    }

    fn write_control(&mut self, number: u32, value: u64) -> Option<()> {
        let count = self.count;
        let control = &mut self.control;
        // Kesme vektörü yalnızca düz ya da sıralı olur.
        let vector = value & !2;
        match number {
            0x001..=0x003 => {
                control.float_dirty();
                match number {
                    1 => self.flags = value as u32 & 31,
                    2 => self.rounding = value as u32 & 7,
                    _ => (self.flags, self.rounding) = (value as u32 & 31, value as u32 >> 5 & 7),
                }
            }
            0x100 => {
                let kept = control.status & !SUPERVISOR_STATUS;
                self.set_status(kept | value & SUPERVISOR_STATUS);
            }
            0x104 => control.mie = control.mie & !control.mideleg | value & control.mideleg,
            0x105 => control.stvec = vector,
            0x106 => control.scounteren = value & 0xffff_ffff,
            0x10a => control.senvcfg = value & FIOM,
            0x140 => control.sscratch = value,
            0x141 => control.sepc = value & !1,
            0x142 => control.scause = value,
            0x143 => control.stval = value,
            0x144 => {
                let mask = control.mideleg & SSIP;
                control.software = control.software & !mask | value & mask;
            }
            0x14d => control.stimecmp = value,
            0x180 => {
                // Yalnızca çevirisiz ve Sv39 var, başkası yazılırsa değişmez.
                if matches!(value >> 60, 0 | 8) {
                    control.satp = value & (0xf << 60 | (1 << 44) - 1);
                    self.memory.root = (value >> 60 == 8).then_some((value & ((1 << 44) - 1)) << 12);
                    self.memory.flush();
                }
            }
            0x300 => self.set_status(value),
            0x301 => {}
            0x302 => control.medeleg = value & DELEGABLE,
            0x303 => control.mideleg = value & SUPERVISOR_LINES,
            0x304 => control.mie = value & (SUPERVISOR_LINES | MSIP | MTIP | MEIP),
            0x305 => control.mtvec = vector,
            0x306 => control.mcounteren = value & 0xffff_ffff,
            0x30a => control.menvcfg = value & (STCE | FIOM),
            0x320 => {
                control.cycle.stop(value & 1 != 0, count + 1);
                control.retired.stop(value & 4 != 0, count + 1);
            }
            0x323..=0x33f => {}
            0x340 => control.mscratch = value,
            0x341 => control.mepc = value & !1,
            0x342 => control.mcause = value,
            0x343 => control.mtval = value,
            0x344 => {
                let mask = if control.menvcfg & STCE != 0 { SSIP | SEIP } else { SUPERVISOR_LINES };
                control.software = value & mask;
            }
            0x3a0 | 0x3a2 => {
                self.memory.guard.set_settings(number as usize - 0x3a0, value);
                self.memory.flush();
            }
            0x3b0..=0x3bf => {
                self.memory.guard.set_address(number as usize - 0x3b0, value);
                self.memory.flush();
            }
            0x7a0..=0x7a3 => {}
            // Yazan komutun kendisi sayılmaz.
            0xb00 => control.cycle.set(value, count + 1),
            0xb02 => control.retired.set(value, count + 1),
            0xb03..=0xb1f => {}
            _ => return None,
        }
        Some(())
    }
}
