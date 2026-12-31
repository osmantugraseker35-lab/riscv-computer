//! Kayan nokta sonuçları ve bayrakları, LLVM'in yazılım kayan noktasıyla karşılaştırılır.

use kirmik::kayan::{DZ, Double, Format, NV, NX, OF, Rounding, Single, UF};
use rustc_apfloat::ieee::{Double as LlvmDouble, Single as LlvmSingle};
use rustc_apfloat::{Float, FloatConvert, Round, Status};

pub struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ mixed >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ mixed >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ mixed >> 31
    }

    /// Düz rastgele bitlerde sınır durumları neredeyse hiç çıkmaz: üs uçlara, kesir seyrek bitlere toplanır.
    fn number(&mut self, exp: u32, man: u32) -> u64 {
        let pick = self.next();
        let top = (1u64 << exp) - 1;
        let middle = top / 2;
        let power = match pick % 8 {
            0 => 0,
            1 => top,
            2 => 1 + self.next() % 3,
            3 => top - 1 - self.next() % 3,
            4 | 5 => middle + self.next() % 8 - 4,
            6 => middle + self.next() % (2 * u64::from(man) + 8) - u64::from(man) - 4,
            _ => self.next() % (top + 1),
        };
        let mask = (1u64 << man) - 1;
        let fraction = match (pick >> 8) % 6 {
            0 => 0,
            1 => mask,
            2 => 1 << (self.next() % u64::from(man)),
            3 => mask << (self.next() % u64::from(man)) & mask,
            4 => self.next() & 7,
            _ => self.next() & mask,
        };
        (pick >> 16 & 1) << (exp + man) | power << man | fraction
    }
}

const MODES: [(Rounding, Round); 5] = [
    (Rounding::Even, Round::NearestTiesToEven),
    (Rounding::Zero, Round::TowardZero),
    (Rounding::Down, Round::TowardNegative),
    (Rounding::Up, Round::TowardPositive),
    (Rounding::Away, Round::NearestTiesToAway),
];

fn flags(status: Status) -> u32 {
    [(Status::INVALID_OP, NV), (Status::DIV_BY_ZERO, DZ), (Status::OVERFLOW, OF), (Status::UNDERFLOW, UF), (Status::INEXACT, NX)]
        .into_iter()
        .filter(|(bit, _)| status.contains(*bit))
        .map(|(_, flag)| flag)
        .sum()
}

fn rounds() -> u64 {
    std::env::var("TUR").ok().and_then(|text| text.parse().ok()).unwrap_or(300_000)
}

fn seed() -> u64 {
    std::env::var("TOHUM").ok().and_then(|text| text.parse().ok()).unwrap_or(1)
}

/// LLVM'in bayrakta IEEE 754'ten ayrıldığı iki yer dışarıda bırakılır: taşan sonucu en büyük sayıya yuvarlarken OF'yi,
/// en küçük olağan sayıya yuvarlanan küçük sonuçta UF'yi kaldırmaz.
fn known<const E: u32, const M: u32>(value: u64, raised: u32) -> u32 {
    let size = value & ((1 << (E + M)) - 1);
    if raised & NX == 0 {
        raised
    } else if size == (((1 << E) - 1) << M) - 1 {
        raised & !OF
    } else if size == 1 << M {
        raised & !UF
    } else {
        raised
    }
}

/// LLVM NaN'ın içeriğini taşır, RISC-V hep aynı NaN'ı verir.
fn bits<F: Float>(value: F, nan: u64) -> u64 {
    if value.is_nan() { nan } else { value.to_bits() as u64 }
}

type Work = fn(u64, u64, u64, Rounding, &mut u32) -> u64;

fn compare<F: Float, const E: u32, const M: u32>() {
    let mut dice = Dice(seed());
    let nan = Format::<E, M>::NAN;
    for _ in 0..rounds() {
        let [a, b, c] = [dice.number(E, M), dice.number(E, M), dice.number(E, M)];
        let [x, y, z] = [a, b, c].map(|bits| F::from_bits(bits.into()));
        for (mode, round) in MODES {
            let ours: [(&str, Work); 5] = [
                ("+", |a, b, _, mode, flags| Format::<E, M>::add(a, b, mode, flags)),
                ("-", |a, b, _, mode, flags| Format::<E, M>::sub(a, b, mode, flags)),
                ("*", |a, b, _, mode, flags| Format::<E, M>::mul(a, b, mode, flags)),
                ("/", |a, b, _, mode, flags| Format::<E, M>::div(a, b, mode, flags)),
                ("*+", Format::<E, M>::fused),
            ];
            let theirs = [x.add_r(y, round), x.sub_r(y, round), x.mul_r(y, round), x.div_r(y, round), x.mul_add_r(y, z, round)];
            for ((name, work), theirs) in ours.into_iter().zip(theirs) {
                let mut raised = 0;
                let got = work(a, b, c, mode, &mut raised);
                let wanted = (bits(theirs.value, nan), known::<E, M>(got, flags(theirs.status)));
                assert_eq!((got, known::<E, M>(got, raised)), wanted, "{a:#x} {name} {b:#x} ({c:#x}), {mode:?}");
            }
        }
    }
}

#[test]
fn single_matches_llvm() {
    compare::<LlvmSingle, 8, 23>();
}

#[test]
fn double_matches_llvm() {
    compare::<LlvmDouble, 11, 52>();
}

#[test]
fn conversions_match_llvm() {
    let mut dice = Dice(seed() ^ 7);
    for _ in 0..rounds() {
        let (single, double) = (dice.number(8, 23), dice.number(11, 52));
        let whole = dice.next() as i64 >> (dice.next() % 64);
        for (mode, round) in MODES {
            let mut raised = 0;
            let mut lost = false;
            let narrow = FloatConvert::<LlvmSingle>::convert_r(LlvmDouble::from_bits(double.into()), round, &mut lost);
            let got = Single::convert::<11, 52>(double, mode, &mut raised);
            let wanted = (bits(narrow.value, Single::NAN), known::<8, 23>(got, flags(narrow.status)));
            assert_eq!((got, known::<8, 23>(got, raised)), wanted, "{double:#x} {mode:?}");
            let mut raised = 0;
            let wide = FloatConvert::<LlvmDouble>::convert_r(LlvmSingle::from_bits(single.into()), round, &mut lost);
            assert_eq!((Double::convert::<8, 23>(single, mode, &mut raised), raised), (bits(wide.value, Double::NAN), flags(wide.status)));

            for (low, high, width, signed) in [
                (i128::from(i32::MIN), i128::from(i32::MAX), 32, true),
                (0, i128::from(u32::MAX), 32, false),
                (i128::from(i64::MIN), i128::from(i64::MAX), 64, true),
                (0, i128::from(u64::MAX), 64, false),
            ] {
                let mut raised = 0;
                let got = Double::to_int(double, low, high, mode, &mut raised);
                let value = LlvmDouble::from_bits(double.into());
                let mut exact = false;
                let (theirs, status) = if signed {
                    let found = value.to_i128_r(width, round, &mut exact);
                    (found.value, found.status)
                } else {
                    let found = value.to_u128_r(width, round, &mut exact);
                    (found.value as i128, found.status)
                };
                let theirs = if value.is_nan() { high } else { theirs };
                assert_eq!((got, raised), (theirs, flags(status)), "{double:#x} {mode:?} {width} {signed}");
            }
            for value in [i128::from(whole), i128::from(whole as u64)] {
                let mut raised = 0;
                let theirs = LlvmSingle::from_i128_r(value, round);
                assert_eq!((Single::from_int(value, mode, &mut raised), raised), (theirs.value.to_bits() as u64, flags(theirs.status)));
                let mut raised = 0;
                let theirs = LlvmDouble::from_i128_r(value, round);
                assert_eq!((Double::from_int(value, mode, &mut raised), raised), (theirs.value.to_bits() as u64, flags(theirs.status)));
            }
        }
    }
}

/// Karekök LLVM'de yok. Donanımınki en yakına yuvarlar, öteki kipler tanımından denetlenir.
#[test]
fn square_root() {
    let mut dice = Dice(seed() ^ 99);
    for _ in 0..rounds() {
        let bits = dice.number(11, 52) & !(1 << 63);
        let value = f64::from_bits(bits);
        if value.is_nan() {
            continue;
        }
        let mut raised = 0;
        let near = Double::sqrt(bits, Rounding::Even, &mut raised);
        assert_eq!(near, value.sqrt().to_bits(), "{bits:#x}");
        let [down, up, zero] = [Rounding::Down, Rounding::Up, Rounding::Zero].map(|mode| Double::sqrt(bits, mode, &mut 0));
        assert_eq!(down, zero);
        assert_eq!(raised, if down == up { 0 } else { NX });
        assert!(up - down <= 1 && (near == down || near == up), "{bits:#x}");

        let small = dice.number(8, 23) & !(1 << 31);
        let value = f32::from_bits(small as u32);
        if !value.is_nan() {
            assert_eq!(Single::sqrt(small, Rounding::Even, &mut 0), u64::from(value.sqrt().to_bits()), "{small:#x}");
        }
    }
    let mut raised = 0;
    assert_eq!(Double::sqrt((-1.0f64).to_bits(), Rounding::Even, &mut raised), Double::NAN);
    assert_eq!(raised, NV);
    assert_eq!(Double::sqrt((-0.0f64).to_bits(), Rounding::Even, &mut 0), (-0.0f64).to_bits());
}

#[test]
fn comparisons() {
    let mut dice = Dice(seed() ^ 5);
    for _ in 0..rounds() {
        let (a, b) = (dice.number(11, 52), dice.number(11, 52));
        let (x, y) = (f64::from_bits(a), f64::from_bits(b));
        let mut raised = 0;
        assert_eq!(Double::equal(a, b, &mut raised), x == y);
        assert_eq!(Double::less(a, b, false, &mut raised), x < y);
        assert_eq!(Double::less(a, b, true, &mut raised), x <= y);
        assert_eq!(raised, if x.is_nan() || y.is_nan() { NV } else { 0 });
    }
    let (zero, minus) = (0.0f64.to_bits(), (-0.0f64).to_bits());
    assert_eq!(Double::pick(zero, minus, false, &mut 0), minus);
    assert_eq!(Double::pick(minus, zero, true, &mut 0), zero);
    assert_eq!(Double::pick(Double::NAN, zero, true, &mut 0), zero);
}
