//! Atomik ve kayan nokta komutları. Döngüde yer tutmasınlar diye burada, her çalıştırılışta çözülürler.

use crate::bellek::Trap;
use crate::durum::ILLEGAL;
use crate::islemci::Cpu;
use crate::kayan::{Double, Format, Rounding, Single};
use crate::komut::field;

/// Dar sayı geniş yazmaçta üst bitleri 1 olarak durur.
const BOX: u64 = 0xffff_ffff << 32;

fn extend(word: u64) -> u64 {
    word as i32 as i64 as u64
}

impl Cpu {
    fn set(&mut self, rd: usize, value: u64) {
        if rd != 0 {
            self.x[rd] = value;
        }
    }

    #[inline(never)]
    pub fn atomic(&mut self, bits: u32) -> Result<(), Trap> {
        let (address, value) = (self.x[bits as usize >> 15 & 31], self.x[bits as usize >> 20 & 31]);
        let old = if bits >> 12 & 7 == 2 {
            extend(self.exchange::<4>(bits, address, value)?)
        } else {
            self.exchange::<8>(bits, address, value)?
        };
        self.set(bits as usize >> 7 & 31, old);
        Ok(())
    }

    fn exchange<const N: usize>(&mut self, bits: u32, address: u64, value: u64) -> Result<u64, Trap> {
        // Karşılaştırmalar genişliğe göre: 32 bitlikler işaretiyle genişletilir.
        let wide = |value: u64| if N == 4 { extend(value) } else { value };
        let (left, right) = (move |old: u64| wide(old), wide(value));
        match bits >> 27 {
            0x02 if bits >> 20 & 31 == 0 => self.memory.reserve::<N>(address),
            0x03 => self.memory.conditional::<N>(address, value).map(|done| u64::from(!done)),
            0x01 => self.memory.swap::<N>(address, |_| value),
            0x00 => self.memory.swap::<N>(address, |old| old.wrapping_add(value)),
            0x04 => self.memory.swap::<N>(address, |old| old ^ value),
            0x0c => self.memory.swap::<N>(address, |old| old & value),
            0x08 => self.memory.swap::<N>(address, |old| old | value),
            0x10 => self.memory.swap::<N>(address, |old| (left(old) as i64).min(right as i64) as u64),
            0x14 => self.memory.swap::<N>(address, |old| (left(old) as i64).max(right as i64) as u64),
            0x18 => self.memory.swap::<N>(address, |old| left(old).min(right)),
            0x1c => self.memory.swap::<N>(address, |old| left(old).max(right)),
            _ => Err(Trap { cause: ILLEGAL, value: bits.into() }),
        }
    }

    #[inline(never)]
    pub fn float(&mut self, bits: u32) -> Result<(), Trap> {
        let done = self.control.float_on().then(|| match field(bits, 26, 25) {
            0 => self.arithmetic::<8, 23>(bits),
            1 => self.arithmetic::<11, 52>(bits),
            _ => None,
        });
        done.flatten().ok_or(Trap { cause: ILLEGAL, value: bits.into() })
    }

    /// Yazmaçtaki sayı. Kutulanmamış dar sayı NaN okunur.
    fn operand<const E: u32, const M: u32>(&self, register: u32) -> u64 {
        let value = self.f[register as usize & 31];
        match E {
            8 if value >> 32 == 0xffff_ffff => value & 0xffff_ffff,
            8 => Single::NAN,
            _ => value,
        }
    }

    fn arithmetic<const E: u32, const M: u32>(&mut self, bits: u32) -> Option<()> {
        let (rd, kind) = (field(bits, 11, 7) as usize, field(bits, 14, 12));
        let choice = field(bits, 24, 20);
        let a = self.operand::<E, M>(field(bits, 19, 15));
        let b = self.operand::<E, M>(choice);
        let mode = Rounding::from_bits(if kind == 7 { self.rounding } else { kind });
        let boxed = |value: u64| if E == 8 { value | BOX } else { value };
        let mut flags = 0;
        let raised = &mut flags;

        if bits & 0x7f != 0x53 {
            let c = self.operand::<E, M>(bits >> 27);
            let negate = Format::<E, M>::negate;
            // fmadd, fmsub, fnmsub, fnmadd
            let (a, c) = match bits & 0x7f {
                0x43 => (a, c),
                0x47 => (a, negate(c)),
                0x4b => (negate(a), c),
                _ => (negate(a), negate(c)),
            };
            let result = Format::<E, M>::fused(a, b, c, mode?, raised);
            self.flags |= flags;
            self.set_float(rd, boxed(result));
            return Some(());
        }

        let result = match (bits >> 27, kind) {
            (0x00, _) => Format::<E, M>::add(a, b, mode?, raised),
            (0x01, _) => Format::<E, M>::sub(a, b, mode?, raised),
            (0x02, _) => Format::<E, M>::mul(a, b, mode?, raised),
            (0x03, _) => Format::<E, M>::div(a, b, mode?, raised),
            (0x0b, _) if choice == 0 => Format::<E, M>::sqrt(a, mode?, raised),
            (0x04, 0) => Format::<E, M>::with_sign(a, b),
            (0x04, 1) => Format::<E, M>::with_sign(a, !b),
            (0x04, 2) => Format::<E, M>::with_sign(a, a ^ b),
            (0x05, 0 | 1) => Format::<E, M>::pick(a, b, kind == 1, raised),
            (0x08, _) if E == 8 && choice == 1 => {
                Single::convert::<11, 52>(self.operand::<11, 52>(field(bits, 19, 15)), mode?, raised)
            }
            (0x08, _) if E == 11 && choice == 0 => {
                Double::convert::<8, 23>(self.operand::<8, 23>(field(bits, 19, 15)), mode?, raised)
            }
            (0x1a, _) if choice < 4 => {
                let value = self.x[field(bits, 19, 15) as usize];
                let whole = match choice {
                    0 => i128::from(value as i32),
                    1 => i128::from(value as u32),
                    2 => i128::from(value as i64),
                    _ => i128::from(value),
                };
                Format::<E, M>::from_int(whole, mode?, raised)
            }
            (0x1e, 0) if choice == 0 => self.x[field(bits, 19, 15) as usize] & (u64::MAX >> (63 - E - M)),
            _ => {
                let value = match (bits >> 27, kind) {
                    (0x14, 0) => Format::<E, M>::less(a, b, true, raised).into(),
                    (0x14, 1) => Format::<E, M>::less(a, b, false, raised).into(),
                    (0x14, 2) => Format::<E, M>::equal(a, b, raised).into(),
                    (0x18, _) if choice < 4 => {
                        let (low, high) = match choice {
                            0 => (i128::from(i32::MIN), i128::from(i32::MAX)),
                            1 => (0, i128::from(u32::MAX)),
                            2 => (i128::from(i64::MIN), i128::from(i64::MAX)),
                            _ => (0, i128::from(u64::MAX)),
                        };
                        let whole = Format::<E, M>::to_int(a, low, high, mode?, raised) as u64;
                        if choice < 2 { extend(whole) } else { whole }
                    }
                    (0x1c, 1) if choice == 0 => Format::<E, M>::class(a),
                    (0x1c, 0) if choice == 0 => {
                        let value = self.f[field(bits, 19, 15) as usize];
                        if E == 8 { extend(value) } else { value }
                    }
                    _ => return None,
                };
                self.set(rd, value);
                self.raise(flags);
                return Some(());
            }
        };
        self.raise(flags);
        self.set_float(rd, boxed(result));
        Some(())
    }

    fn raise(&mut self, flags: u32) {
        if flags != 0 {
            self.flags |= flags;
            self.control.float_dirty();
        }
    }
}
