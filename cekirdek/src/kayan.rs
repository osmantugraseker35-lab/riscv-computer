//! IEEE 754 kayan nokta: beş yuvarlama kipi ve hata bayrakları.
//!
//! Donanımın işlemleri hem yalnızca en yakına yuvarlar hem de bayrakları vermez, bu yüzden sonuçlar tam sayıyla kurulur:
//! işlem 128 bitte yapılır, sığmayan kısım en alt bite "bir şey vardı" diye işlenir, tek bir yerde yuvarlanır.

use std::cmp::Ordering;

pub const NX: u32 = 1;
pub const UF: u32 = 2;
pub const OF: u32 = 4;
pub const DZ: u32 = 8;
pub const NV: u32 = 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rounding {
    /// En yakına, ortadaysa çifte.
    Even,
    Zero,
    Down,
    Up,
    /// En yakına, ortadaysa sıfırdan uzağa.
    Away,
}

impl Rounding {
    pub fn from_bits(bits: u32) -> Option<Self> {
        [Self::Even, Self::Zero, Self::Down, Self::Up, Self::Away].get(bits as usize).copied()
    }
}

/// `E` bit üs, `M` bit kesir. Değerler 64 bitin altında, NaN kutusu dışarıda taşınır.
#[derive(Clone, Copy)]
pub struct Format<const E: u32, const M: u32>;

pub type Single = Format<8, 23>;
pub type Double = Format<11, 52>;

#[derive(Clone, Copy, Debug)]
enum Value {
    Zero,
    /// `sig * 2^exp`, `sig` sıfır değildir.
    Finite {
        exp: i32,
        sig: u128,
    },
    Infinite,
    Nan {
        signaling: bool,
    },
}

use Value::{Finite, Infinite, Nan, Zero};

/// Sağa kaydırır, düşen bitlerden biri bile doluysa en alt biti doldurur.
fn jam(sig: u128, by: u32) -> u128 {
    match by {
        0 => sig,
        1..=127 => (sig >> by) | u128::from(sig << (128 - by) != 0),
        _ => u128::from(sig != 0),
    }
}

/// Üst biti 126. yere getirir, toplama için bir bit boş kalır.
fn lift(exp: i32, sig: u128) -> (i32, u128) {
    let by = sig.leading_zeros() as i32 - 1;
    if by >= 0 { (exp - by, sig << by) } else { (exp + 1, jam(sig, 1)) }
}

impl<const E: u32, const M: u32> Format<E, M> {
    const SIGN: u64 = 1 << (E + M);
    const INFINITY: u64 = ((1 << E) - 1) << M;
    pub const NAN: u64 = Self::INFINITY | 1 << (M - 1);
    const BIAS: i32 = (1 << (E - 1)) - 1;
    /// En küçük üsteki son kesir bitinin üssü.
    const LEAST: i32 = 1 - Self::BIAS - M as i32;

    fn unpack(bits: u64) -> (bool, Value) {
        let exp = (bits >> M) as i32 & ((1 << E) - 1);
        let fraction = bits & ((1 << M) - 1);
        let value = match (exp, fraction) {
            (0, 0) => Zero,
            (0, _) => Finite { exp: Self::LEAST, sig: fraction.into() },
            (_, 0) if exp == (1 << E) - 1 => Infinite,
            _ if exp == (1 << E) - 1 => Nan { signaling: fraction >> (M - 1) == 0 },
            _ => Finite { exp: Self::LEAST + exp - 1, sig: (fraction | 1 << M).into() },
        };
        (bits & Self::SIGN != 0, value)
    }

    fn signed(negative: bool, bits: u64) -> u64 {
        if negative { bits | Self::SIGN } else { bits }
    }

    fn zero(negative: bool) -> u64 {
        Self::signed(negative, 0)
    }

    fn infinity(negative: bool) -> u64 {
        Self::signed(negative, Self::INFINITY)
    }

    fn invalid(flags: &mut u32) -> u64 {
        *flags |= NV;
        Self::NAN
    }

    /// İşlenenlerden biri NaN ise sonuç budur.
    fn nan(values: &[Value], flags: &mut u32) -> Option<u64> {
        if values.iter().any(|value| matches!(value, Nan { signaling: true })) {
            *flags |= NV;
        }
        values.iter().any(|value| matches!(value, Nan { .. })).then_some(Self::NAN)
    }

    /// `sig * 2^exp`'i yuvarlar. `sig`'in en alt biti "gerisi de var" demek olabilir.
    fn round(negative: bool, exp: i32, sig: u128, mode: Rounding, flags: &mut u32) -> u64 {
        if sig == 0 {
            return Self::zero(negative);
        }
        let top = exp + 127 - sig.leading_zeros() as i32;
        let last = (top - M as i32).max(Self::LEAST);
        let (mut kept, exact) = Self::cut(negative, exp, sig, last, mode);
        // Kırpılmamış üsle yuvarlansa en küçük olağan sayıya yetişecek olan küçük sayılmaz.
        let tiny = top < 1 - Self::BIAS && {
            let (free, _) = Self::cut(negative, exp, sig, top - M as i32, mode);
            top < -Self::BIAS || free >> (M + 1) == 0
        };
        let mut last = last;
        if kept >> (M + 1) != 0 {
            kept >>= 1;
            last += 1;
        }
        if !exact {
            *flags |= NX;
            if tiny {
                *flags |= UF;
            }
        }
        let normal = kept >> M != 0;
        let biased = if normal { last - Self::LEAST + 1 } else { 0 };
        if biased >= (1 << E) - 1 {
            *flags |= OF | NX;
            let largest = Self::INFINITY - 1;
            let inward = match mode {
                Rounding::Zero => true,
                Rounding::Down => !negative,
                Rounding::Up => negative,
                _ => false,
            };
            return Self::signed(negative, if inward { largest } else { Self::INFINITY });
        }
        Self::signed(negative, (biased as u64) << M | kept as u64 & ((1 << M) - 1))
    }

    /// Son biti `2^last` olacak biçimde yuvarlar, ikinci değer sonucun tam olup olmadığıdır.
    fn cut(negative: bool, exp: i32, sig: u128, last: i32, mode: Rounding) -> (u128, bool) {
        let drop = last - exp;
        if drop <= 0 {
            return (sig << -drop, true);
        }
        // En alta iki bit: yarım ve ondan sonrası.
        let sig = if drop >= 2 { jam(sig, drop as u32 - 2) } else { sig << 1 };
        let (kept, rest) = (sig >> 2, sig & 3);
        let up = match mode {
            Rounding::Even => rest == 3 || rest == 2 && kept & 1 == 1,
            Rounding::Zero => false,
            Rounding::Down => negative && rest != 0,
            Rounding::Up => !negative && rest != 0,
            Rounding::Away => rest >= 2,
        };
        (kept + u128::from(up), rest == 0)
    }

    fn sum((an, ae, a): (bool, i32, u128), (bn, be, b): (bool, i32, u128), mode: Rounding, flags: &mut u32) -> u64 {
        let ((ae, a), (be, b)) = (lift(ae, a), lift(be, b));
        let (big, small) = if (ae, a) >= (be, b) { ((an, ae, a), (bn, be, b)) } else { ((bn, be, b), (an, ae, a)) };
        let moved = jam(small.2, (big.1 - small.1) as u32);
        let sig = if big.0 == small.0 { big.2 + moved } else { big.2 - moved };
        if sig == 0 {
            return Self::zero(mode == Rounding::Down);
        }
        Self::round(big.0, big.1, sig, mode, flags)
    }

    pub fn add(a: u64, b: u64, mode: Rounding, flags: &mut u32) -> u64 {
        let ((an, av), (bn, bv)) = (Self::unpack(a), Self::unpack(b));
        if let Some(nan) = Self::nan(&[av, bv], flags) {
            return nan;
        }
        match (av, bv) {
            (Infinite, Infinite) if an != bn => Self::invalid(flags),
            (Infinite, _) => a,
            (_, Infinite) => b,
            (Zero, Zero) if an != bn => Self::zero(mode == Rounding::Down),
            (Zero, _) => b,
            (_, Zero) => a,
            (Finite { exp: ae, sig: a }, Finite { exp: be, sig: b }) => Self::sum((an, ae, a), (bn, be, b), mode, flags),
            _ => unreachable!(),
        }
    }

    pub fn sub(a: u64, b: u64, mode: Rounding, flags: &mut u32) -> u64 {
        // NaN'ın işareti sonucu değiştirmez.
        Self::add(a, b ^ Self::SIGN, mode, flags)
    }

    pub fn mul(a: u64, b: u64, mode: Rounding, flags: &mut u32) -> u64 {
        let ((an, a), (bn, b)) = (Self::unpack(a), Self::unpack(b));
        if let Some(nan) = Self::nan(&[a, b], flags) {
            return nan;
        }
        match (a, b) {
            (Infinite, Zero) | (Zero, Infinite) => Self::invalid(flags),
            (Infinite, _) | (_, Infinite) => Self::infinity(an != bn),
            (Finite { exp: ae, sig: a }, Finite { exp: be, sig: b }) => Self::round(an != bn, ae + be, a * b, mode, flags),
            _ => Self::zero(an != bn),
        }
    }

    pub fn div(a: u64, b: u64, mode: Rounding, flags: &mut u32) -> u64 {
        let ((an, a), (bn, b)) = (Self::unpack(a), Self::unpack(b));
        if let Some(nan) = Self::nan(&[a, b], flags) {
            return nan;
        }
        match (a, b) {
            (Infinite, Infinite) | (Zero, Zero) => Self::invalid(flags),
            (Infinite, _) => Self::infinity(an != bn),
            (_, Infinite) | (Zero, _) => Self::zero(an != bn),
            (_, Zero) => {
                *flags |= DZ;
                Self::infinity(an != bn)
            }
            (Finite { exp: ae, sig: a }, Finite { exp: be, sig: b }) => {
                let (ae, a) = lift(ae, a);
                let quotient = a / b;
                Self::round(an != bn, ae - be, quotient | u128::from(quotient * b != a), mode, flags)
            }
            _ => unreachable!(),
        }
    }

    pub fn sqrt(a: u64, mode: Rounding, flags: &mut u32) -> u64 {
        let (negative, value) = Self::unpack(a);
        if let Some(nan) = Self::nan(&[value], flags) {
            return nan;
        }
        match value {
            Zero => a,
            _ if negative => Self::invalid(flags),
            Finite { exp, sig } => {
                let (exp, sig) = lift(exp, sig);
                let (exp, sig) = if exp & 1 == 0 { (exp, sig) } else { (exp - 1, sig << 1) };
                let root = sig.isqrt();
                // Kökün altında kesirli kısım da olabilir, bir bit yer açılıp oraya işlenir.
                Self::round(false, exp / 2 - 1, root << 1 | u128::from(root * root != sig), mode, flags)
            }
            _ => a,
        }
    }

    /// `a * b + c`, tek yuvarlamayla.
    pub fn fused(a: u64, b: u64, c: u64, mode: Rounding, flags: &mut u32) -> u64 {
        let ((an, a), (bn, b), (cn, cv)) = (Self::unpack(a), Self::unpack(b), Self::unpack(c));
        let negative = an != bn;
        if matches!((a, b), (Infinite, Zero) | (Zero, Infinite)) {
            return Self::invalid(flags);
        }
        if let Some(nan) = Self::nan(&[a, b, cv], flags) {
            return nan;
        }
        match (a, b, cv) {
            (Infinite, _, Infinite) | (_, Infinite, Infinite) if negative != cn => Self::invalid(flags),
            (Infinite, ..) | (_, Infinite, _) => Self::infinity(negative),
            (.., Infinite) => c,
            (Finite { exp: ae, sig: a }, Finite { exp: be, sig: b }, Finite { exp, sig }) => {
                Self::sum((negative, ae + be, a * b), (cn, exp, sig), mode, flags)
            }
            (Finite { exp: ae, sig: a }, Finite { exp: be, sig: b }, _) => Self::round(negative, ae + be, a * b, mode, flags),
            (_, _, Zero) if negative != cn => Self::zero(mode == Rounding::Down),
            _ => c,
        }
    }

    pub fn negate(a: u64) -> u64 {
        a ^ Self::SIGN
    }

    /// `sign`'ın işaretini `a`'ya verir.
    pub fn with_sign(a: u64, sign: u64) -> u64 {
        a & !Self::SIGN | sign & Self::SIGN
    }

    fn order(a: u64, b: u64) -> Ordering {
        // İşaretli tam sayıya çevrilince sıra korunur, iki sıfır da 0 olur.
        let key = |bits: u64| {
            let size = (bits & (Self::SIGN - 1)) as i64;
            if bits & Self::SIGN != 0 { -size } else { size }
        };
        key(a).cmp(&key(b))
    }

    pub fn equal(a: u64, b: u64, flags: &mut u32) -> bool {
        Self::nan(&[Self::unpack(a).1, Self::unpack(b).1], flags).is_none() && Self::order(a, b).is_eq()
    }

    /// `a < b`, `or_equal` ise `a <= b`. NaN sessiz de olsa geçersiz işlemdir.
    pub fn less(a: u64, b: u64, or_equal: bool, flags: &mut u32) -> bool {
        if Self::is_nan(a) || Self::is_nan(b) {
            *flags |= NV;
            return false;
        }
        let order = Self::order(a, b);
        order.is_lt() || or_equal && order.is_eq()
    }

    fn is_nan(a: u64) -> bool {
        a & (Self::SIGN - 1) > Self::INFINITY
    }

    /// Küçüğü ya da büyüğü. Biri NaN ise ötekidir, -0 +0'dan küçüktür.
    pub fn pick(a: u64, b: u64, largest: bool, flags: &mut u32) -> u64 {
        let nan = Self::nan(&[Self::unpack(a).1, Self::unpack(b).1], flags).is_some();
        if nan {
            return match (Self::is_nan(a), Self::is_nan(b)) {
                (true, true) => Self::NAN,
                (true, false) => b,
                _ => a,
            };
        }
        let order = Self::order(a, b);
        let first = if order.is_eq() { a & Self::SIGN != 0 } else { order.is_lt() };
        if first != largest { a } else { b }
    }

    /// `fclass` komutunun on sınıfından birinin biti.
    pub fn class(a: u64) -> u64 {
        let (negative, value) = Self::unpack(a);
        let normal = a & Self::INFINITY != 0;
        1 << match (negative, value) {
            (true, Infinite) => 0,
            (true, Finite { .. }) if normal => 1,
            (true, Finite { .. }) => 2,
            (true, Zero) => 3,
            (false, Zero) => 4,
            (false, Finite { .. }) if !normal => 5,
            (false, Finite { .. }) => 6,
            (false, Infinite) => 7,
            (_, Nan { signaling }) => 8 + u32::from(!signaling),
        }
    }

    pub fn from_int(value: i128, mode: Rounding, flags: &mut u32) -> u64 {
        Self::round(value < 0, 0, value.unsigned_abs(), mode, flags)
    }

    /// `[low, high]` aralığında tam sayı. Sığmayan uca çekilir, NaN en büyüğe.
    pub fn to_int(a: u64, low: i128, high: i128, mode: Rounding, flags: &mut u32) -> i128 {
        let (negative, value) = Self::unpack(a);
        let (size, exact) = match value {
            Zero => return 0,
            Nan { .. } => {
                *flags |= NV;
                return high;
            }
            Finite { exp, sig } if exp <= 0 => Self::cut(negative, exp, sig, 0, mode),
            Finite { exp, sig } if exp < 70 => (sig << exp, true),
            _ => (1 << 126, true),
        };
        let whole = if negative { -(size as i128) } else { size as i128 };
        if whole < low || whole > high {
            *flags |= NV;
            return if negative { low } else { high };
        }
        if !exact {
            *flags |= NX;
        }
        whole
    }

    /// Öteki biçimden çevirir.
    pub fn convert<const F: u32, const N: u32>(a: u64, mode: Rounding, flags: &mut u32) -> u64 {
        let (negative, value) = Format::<F, N>::unpack(a);
        match value {
            Zero => Self::zero(negative),
            Infinite => Self::infinity(negative),
            Finite { exp, sig } => Self::round(negative, exp, sig, mode, flags),
            Nan { .. } => Self::nan(&[value], flags).unwrap_or(Self::NAN),
        }
    }
}
