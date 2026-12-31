//! İşlemcinin ana döngüsü.
//!
//! Komutlar sayfa sayfa çözülür ve saklanır, döngü aynı sayfada kaldığı sürece adres çevirmeden ilerler.

use crate::bellek::{Code, Memory, PAGE, RAM, Trap};
use crate::durum::{Control, ILLEGAL, Mode, PACE};
use crate::komut::{Insn, Op, SHORT, decode, is_short};

pub struct Cpu {
    /// 32 yazmaç, ardından `x0`'a yazılanların gittiği yer. Dizinin 64 olması sınır denetimini kaldırır.
    pub x: [u64; 64],
    pub f: [u64; 32],
    pub pc: u64,
    pub mode: Mode,
    pub flags: u32,
    pub rounding: u32,
    pub control: Control,
    pub memory: Memory,
    /// Bitirilen komut sayısı.
    pub count: u64,
    /// Zaman, sayaç sıfırken bu değerdeymiş gibi işler.
    pub epoch: u64,
    pub waiting: bool,
    pub tally: Tally,
}

/// Ne yaptığının dökümü, yalnızca göstermek için.
#[derive(Clone, Default)]
pub struct Tally {
    /// U, S ve M kiplerinde çalışan komutlar.
    pub modes: [u64; 4],
    /// Nedenine göre hatalar ve kesmeler.
    pub traps: [u64; 16],
    pub interrupts: [u64; 16],
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Running,
    /// `wfi`: kesme bekliyor.
    Waiting,
    Off,
}

impl Cpu {
    pub fn new(memory: Memory) -> Self {
        let mut control = Control::default();
        control.stimecmp = u64::MAX;
        Self {
            x: [0; 64],
            f: [0; 32],
            pc: RAM,
            mode: Mode::Machine,
            flags: 0,
            rounding: 0,
            control,
            memory,
            count: 0,
            epoch: 0,
            waiting: false,
            tally: Tally::default(),
        }
    }

    /// En çok `budget` komut çalıştırır.
    pub fn run(&mut self, budget: u64) -> State {
        let end = self.count.saturating_add(budget);
        while self.count < end {
            if let Some(time) = self.memory.devices.clint.moved.take() {
                self.epoch = time.wrapping_sub(self.count / PACE);
            }
            self.memory.devices.clint.time = self.time();
            self.memory.settle();
            if self.memory.devices.off.is_some() {
                return State::Off;
            }
            if self.waiting {
                if !self.awake() {
                    return State::Waiting;
                }
                self.waiting = false;
            }
            self.interrupt();
            // Zamanlayıcı bu dilimin içinde çalacaksa tam o anda durulur.
            let alarm = self.alarm();
            let ring = alarm.checked_sub(self.epoch).and_then(|ticks| ticks.checked_mul(PACE)).unwrap_or(u64::MAX);
            let stop = if ring > self.count { end.min(ring) } else { end };
            self.memory.leave = false;
            while self.count < stop && !self.memory.leave {
                let (before, mode) = (self.count, self.mode);
                let done = self.page(stop);
                self.tally.modes[mode as usize] += self.count - before;
                if let Err(trap) = done {
                    self.trap(trap);
                }
            }
        }
        State::Running
    }

    /// Beklerken saati sıradaki zamanlayıcı kesmesine getirir.
    pub fn skip(&mut self) {
        let alarm = self.alarm();
        if alarm != u64::MAX {
            self.epoch = self.epoch.wrapping_add(alarm.saturating_sub(self.time()));
        }
    }

    /// Saati dışarıdakine yetiştirir. Geri almaz, işletim sistemi zamanın geri gittiğini görmemeli.
    pub fn sync(&mut self, time: u64) {
        self.epoch += time.saturating_sub(self.time());
    }

    /// Adresteki komut, makinenin hâlini değiştirmeden. Çevrilemeyen adreste boş.
    pub fn peek(&mut self, address: u64) -> Option<u32> {
        let low = self.peek_half(address)?;
        if is_short(low) { Some(low) } else { Some(low | self.peek_half(address.wrapping_add(2))? << 16) }
    }

    fn peek_half(&mut self, address: u64) -> Option<u32> {
        let place = self.memory.resolve(address, self.mode == Mode::Machine)?;
        self.memory.slice(place, 2).map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]).into())
    }

    /// `pc`'nin sayfasında kaldıkça çalışır.
    fn page(&mut self, stop: u64) -> Result<(), Trap> {
        let frame = self.memory.frame(self.pc, self.fetch_view())?;
        let mut code = self.memory.take(frame);
        let done = self.execute(&mut code, frame, stop);
        self.memory.put_back(frame, code);
        done
    }

    /// İkinci yarısı sonraki sayfada olan komut.
    fn split(&mut self, frame: usize) -> Result<Insn, Trap> {
        let low = self.memory.half(frame, PAGE as usize - 2);
        let next = self.memory.frame(self.pc.wrapping_add(2), self.fetch_view())?;
        Ok(decode(low | self.memory.half(next, 0) << 16))
    }

    fn execute(&mut self, code: &mut Code, frame: usize, stop: u64) -> Result<(), Trap> {
        let page = self.pc & !(PAGE - 1);
        let mut at = (self.pc & (PAGE - 1)) as usize / 2;
        let mut left = stop - self.count;

        /// `pc`'yi ve sayacı yerine koyar, komut sayılmadan çıkar.
        macro_rules! halt {
            ($done:expr) => {{
                self.pc = page.wrapping_add(at as u64 * 2);
                self.count = stop - left;
                return $done;
            }};
        }

        while left != 0 {
            let Some(&(mut insn)) = code.get(at) else { break };
            if insn.op == Op::Unknown {
                insn = self.memory.bits(frame, at * 2).map_or(Insn { op: Op::Split, ..Insn::UNKNOWN }, decode);
                code[at] = insn;
            }
            if insn.op == Op::Split {
                self.pc = page.wrapping_add(at as u64 * 2);
                self.count = stop - left;
                insn = self.split(frame)?;
            }
            let pc = page.wrapping_add(at as u64 * 2);
            let size = 2 - usize::from(insn.rs2 >> 7);
            let next = pc.wrapping_add(size as u64 * 2);
            let imm = insn.imm as i64 as u64;
            let a = self.x[insn.rs1 as usize & 63];
            let b = self.x[insn.rs2 as usize & 63];

            macro_rules! set {
                ($value:expr) => {
                    self.x[insn.rd as usize & 63] = $value
                };
            }
            macro_rules! word {
                ($value:expr) => {
                    set!($value as i32 as i64 as u64)
                };
            }
            macro_rules! jump {
                ($to:expr) => {{
                    let to: u64 = $to;
                    left -= 1;
                    if to & !(PAGE - 1) != page {
                        self.pc = to;
                        self.count = stop - left;
                        return Ok(());
                    }
                    at = (to & (PAGE - 1)) as usize / 2;
                    continue;
                }};
            }
            macro_rules! branch {
                ($when:expr) => {
                    if $when {
                        jump!(pc.wrapping_add(imm))
                    }
                };
            }
            macro_rules! load {
                ($size:literal, $value:ident => $result:expr) => {
                    match self.memory.load::<$size>(a.wrapping_add(imm)) {
                        Ok($value) => set!($result),
                        Err(trap) => halt!(Err(trap)),
                    }
                };
            }
            macro_rules! store {
                ($size:literal, $value:expr) => {{
                    if let Err(trap) = self.memory.store::<$size>(a.wrapping_add(imm), $value) {
                        halt!(Err(trap));
                    }
                    if self.memory.leave {
                        at += size;
                        left -= 1;
                        halt!(Ok(()));
                    }
                }};
            }

            match insn.op {
                Op::Lui => set!(imm),
                Op::Auipc => set!(pc.wrapping_add(imm)),
                Op::Jal => {
                    set!(next);
                    jump!(pc.wrapping_add(imm))
                }
                Op::Jalr => {
                    set!(next);
                    jump!(a.wrapping_add(imm) & !1)
                }
                Op::Beq => branch!(a == b),
                Op::Bne => branch!(a != b),
                Op::Blt => branch!((a as i64) < b as i64),
                Op::Bge => branch!(a as i64 >= b as i64),
                Op::Bltu => branch!(a < b),
                Op::Bgeu => branch!(a >= b),

                Op::Lb => load!(1, value => value as i8 as u64),
                Op::Lh => load!(2, value => value as i16 as u64),
                Op::Lw => load!(4, value => value as i32 as u64),
                Op::Ld => load!(8, value => value),
                Op::Lbu => load!(1, value => value),
                Op::Lhu => load!(2, value => value),
                Op::Lwu => load!(4, value => value),
                Op::Sb => store!(1, b),
                Op::Sh => store!(2, b),
                Op::Sw => store!(4, b),
                Op::Sd => store!(8, b),

                Op::Addi => set!(a.wrapping_add(imm)),
                Op::Slti => set!(u64::from((a as i64) < imm as i64)),
                Op::Sltiu => set!(u64::from(a < imm)),
                Op::Xori => set!(a ^ imm),
                Op::Ori => set!(a | imm),
                Op::Andi => set!(a & imm),
                Op::Slli => set!(a << (imm & 63)),
                Op::Srli => set!(a >> (imm & 63)),
                Op::Srai => set!((a as i64 >> (imm & 63)) as u64),
                Op::Add => set!(a.wrapping_add(b)),
                Op::Sub => set!(a.wrapping_sub(b)),
                Op::Sll => set!(a << (b & 63)),
                Op::Slt => set!(u64::from((a as i64) < b as i64)),
                Op::Sltu => set!(u64::from(a < b)),
                Op::Xor => set!(a ^ b),
                Op::Srl => set!(a >> (b & 63)),
                Op::Sra => set!((a as i64 >> (b & 63)) as u64),
                Op::Or => set!(a | b),
                Op::And => set!(a & b),
                Op::Addiw => word!(a.wrapping_add(imm)),
                Op::Slliw => word!((a as u32) << (imm & 31)),
                Op::Srliw => word!(a as u32 >> (imm & 31)),
                Op::Sraiw => word!(a as i32 >> (imm & 31)),
                Op::Addw => word!(a.wrapping_add(b)),
                Op::Subw => word!(a.wrapping_sub(b)),
                Op::Sllw => word!((a as u32) << (b & 31)),
                Op::Srlw => word!(a as u32 >> (b & 31)),
                Op::Sraw => word!(a as i32 >> (b & 31)),

                Op::Mul => set!(a.wrapping_mul(b)),
                Op::Mulh => set!((i128::from(a as i64) * i128::from(b as i64) >> 64) as u64),
                Op::Mulhsu => set!((i128::from(a as i64) * i128::from(b) >> 64) as u64),
                Op::Mulhu => set!((u128::from(a) * u128::from(b) >> 64) as u64),
                Op::Div => set!(if b == 0 { u64::MAX } else { (a as i64).wrapping_div(b as i64) as u64 }),
                Op::Divu => set!(a.checked_div(b).unwrap_or(u64::MAX)),
                Op::Rem => set!(if b == 0 { a } else { (a as i64).wrapping_rem(b as i64) as u64 }),
                Op::Remu => set!(a.checked_rem(b).unwrap_or(a)),
                Op::Mulw => word!(a.wrapping_mul(b)),
                Op::Divw => word!(if b as u32 == 0 { -1 } else { (a as i32).wrapping_div(b as i32) }),
                Op::Divuw => word!((a as u32).checked_div(b as u32).unwrap_or(u32::MAX)),
                Op::Remw => word!(if b as u32 == 0 { a as i32 } else { (a as i32).wrapping_rem(b as i32) }),
                Op::Remuw => word!((a as u32).checked_rem(b as u32).unwrap_or(a as u32)),

                Op::Flw | Op::Fld | Op::Fsw | Op::Fsd if !self.control.float_on() => {
                    let bits = self.memory.bits(frame, at * 2).unwrap_or(0);
                    halt!(Err(Trap { cause: ILLEGAL, value: bits.into() }))
                }
                Op::Flw => match self.memory.load::<4>(a.wrapping_add(imm)) {
                    Ok(value) => self.set_float(insn.rd as usize, value | 0xffff_ffff << 32),
                    Err(trap) => halt!(Err(trap)),
                },
                Op::Fld => match self.memory.load::<8>(a.wrapping_add(imm)) {
                    Ok(value) => self.set_float(insn.rd as usize, value),
                    Err(trap) => halt!(Err(trap)),
                },
                Op::Fsw => store!(4, self.f[insn.rs2 as usize & 31]),
                Op::Fsd => store!(8, self.f[insn.rs2 as usize & 31]),

                Op::Float => {
                    if let Err(trap) = self.float(insn.imm as u32) {
                        halt!(Err(trap));
                    }
                }
                Op::Atomic => {
                    if let Err(trap) = self.atomic(insn.imm as u32) {
                        halt!(Err(trap));
                    }
                    if self.memory.leave {
                        at += size;
                        left -= 1;
                        halt!(Ok(()));
                    }
                }
                Op::System => {
                    let bits = insn.imm as u32;
                    self.pc = pc;
                    self.count = stop - left;
                    let to = if bits >> 12 & 7 == 0 { self.privileged(bits, next)? } else { self.control(bits).map(|()| next)? };
                    self.count += 1;
                    self.pc = to;
                    if self.memory.leave {
                        return Ok(());
                    }
                }
                // Çözülmüş komutlar bellekle birlikte değiştiği için yapacak iş yok.
                Op::Fence | Op::FenceI => {}
                Op::Illegal | Op::Unknown | Op::Split => halt!(Err(Trap { cause: ILLEGAL, value: u64::from(insn.imm as u32) })),
            }
            at += size;
            left -= 1;
        }
        halt!(Ok(()))
    }

    #[inline]
    pub fn set_float(&mut self, rd: usize, value: u64) {
        self.f[rd & 31] = value;
        self.control.float_dirty();
    }
}

const _: () = assert!(SHORT >> 7 == 1);
