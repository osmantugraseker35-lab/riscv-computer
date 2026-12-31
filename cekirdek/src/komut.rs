//! Komut çözücü: 16 ve 32 bitlik komutlar aynı kısa biçime açılır.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
#[rustfmt::skip]
pub enum Op {
    /// Henüz çözülmedi.
    Unknown,
    /// İkinci yarısı sonraki sayfada.
    Split,
    Illegal,
    Lui, Auipc, Jal, Jalr,
    Beq, Bne, Blt, Bge, Bltu, Bgeu,
    Lb, Lh, Lw, Ld, Lbu, Lhu, Lwu,
    Sb, Sh, Sw, Sd,
    Addi, Slti, Sltiu, Xori, Ori, Andi, Slli, Srli, Srai,
    Add, Sub, Sll, Slt, Sltu, Xor, Srl, Sra, Or, And,
    Addiw, Slliw, Srliw, Sraiw, Addw, Subw, Sllw, Srlw, Sraw,
    Mul, Mulh, Mulhsu, Mulhu, Div, Divu, Rem, Remu,
    Mulw, Divw, Divuw, Remw, Remuw,
    Flw, Fld, Fsw, Fsd,
    /// Aşağıdakilerin `imm`'i komutun kendisidir, seyrek geçtikleri için ayrı yerde çözülür.
    Float, Atomic, System,
    Fence, FenceI,
}

/// `x0`'a yazılanlar buraya gider, her komutta sıfırlamak gerekmez.
pub const SINK: u8 = 32;
/// `rs2`'nin bu biti komutun 16 bitlik olduğunu söyler.
pub const SHORT: u8 = 0x80;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Insn {
    pub op: Op,
    pub rd: u8,
    pub rs1: u8,
    pub rs2: u8,
    pub imm: i32,
}

impl Insn {
    pub const UNKNOWN: Self = Self { op: Op::Unknown, rd: 0, rs1: 0, rs2: 0, imm: 0 };

    fn new(op: Op, rd: u32, rs1: u32, rs2: u32, imm: i32) -> Self {
        let rd = if rd == 0 { SINK } else { rd as u8 };
        Self { op, rd, rs1: rs1 as u8, rs2: rs2 as u8, imm }
    }

    fn raw(op: Op, bits: u32) -> Self {
        Self { op, rd: 0, rs1: 0, rs2: 0, imm: bits as i32 }
    }
}

pub fn is_short(bits: u32) -> bool {
    bits & 3 != 3
}

/// `low..=high` bitleri.
pub fn field(bits: u32, high: u32, low: u32) -> u32 {
    bits >> low & ((1 << (high - low + 1)) - 1)
}

fn signed(value: u32, width: u32) -> i32 {
    (value << (32 - width)) as i32 >> (32 - width)
}

pub fn decode(bits: u32) -> Insn {
    if is_short(bits) {
        let mut insn = compressed(bits & 0xffff).unwrap_or(Insn::raw(Op::Illegal, bits & 0xffff));
        insn.rs2 |= SHORT;
        return insn;
    }
    full(bits).unwrap_or(Insn::raw(Op::Illegal, bits))
}

fn full(bits: u32) -> Option<Insn> {
    use Op::*;
    let (rd, rs1, rs2) = (field(bits, 11, 7), field(bits, 19, 15), field(bits, 24, 20));
    let (kind, extra) = (field(bits, 14, 12) as usize, field(bits, 31, 25));
    let imm = bits as i32 >> 20;
    let pick = |ops: [Op; 8]| Some(ops[kind]).filter(|op| *op != Illegal);
    Some(match bits & 0x7f {
        0x37 => Insn::new(Lui, rd, 0, 0, (bits & 0xffff_f000) as i32),
        0x17 => Insn::new(Auipc, rd, 0, 0, (bits & 0xffff_f000) as i32),
        0x6f => {
            let far = field(bits, 31, 31) << 20 | field(bits, 19, 12) << 12 | field(bits, 20, 20) << 11 | field(bits, 30, 21) << 1;
            Insn::new(Jal, rd, 0, 0, signed(far, 21))
        }
        0x67 if kind == 0 => Insn::new(Jalr, rd, rs1, 0, imm),
        0x63 => {
            let near = field(bits, 31, 31) << 12 | field(bits, 7, 7) << 11 | field(bits, 30, 25) << 5 | field(bits, 11, 8) << 1;
            Insn::new(pick([Beq, Bne, Illegal, Illegal, Blt, Bge, Bltu, Bgeu])?, 0, rs1, rs2, signed(near, 13))
        }
        0x03 => Insn::new(pick([Lb, Lh, Lw, Ld, Lbu, Lhu, Lwu, Illegal])?, rd, rs1, 0, imm),
        0x23 => {
            Insn::new(pick([Sb, Sh, Sw, Sd, Illegal, Illegal, Illegal, Illegal])?, 0, rs1, rs2, bits as i32 >> 25 << 5 | rd as i32)
        }
        0x13 => {
            let shift = field(bits, 25, 20) as i32;
            match (kind, extra >> 1) {
                (1, 0) => Insn::new(Slli, rd, rs1, 0, shift),
                (5, 0) => Insn::new(Srli, rd, rs1, 0, shift),
                (5, 0x10) => Insn::new(Srai, rd, rs1, 0, shift),
                (1 | 5, _) => return None,
                _ => Insn::new(pick([Addi, Illegal, Slti, Sltiu, Xori, Illegal, Ori, Andi])?, rd, rs1, 0, imm),
            }
        }
        0x1b => match (kind, extra) {
            (0, _) => Insn::new(Addiw, rd, rs1, 0, imm),
            (1, 0) => Insn::new(Slliw, rd, rs1, 0, rs2 as i32),
            (5, 0) => Insn::new(Srliw, rd, rs1, 0, rs2 as i32),
            (5, 0x20) => Insn::new(Sraiw, rd, rs1, 0, rs2 as i32),
            _ => return None,
        },
        0x33 => {
            let op = match extra {
                0 => pick([Add, Sll, Slt, Sltu, Xor, Srl, Or, And]),
                0x20 => pick([Sub, Illegal, Illegal, Illegal, Illegal, Sra, Illegal, Illegal]),
                1 => pick([Mul, Mulh, Mulhsu, Mulhu, Div, Divu, Rem, Remu]),
                _ => None,
            };
            Insn::new(op?, rd, rs1, rs2, 0)
        }
        0x3b => {
            let op = match extra {
                0 => pick([Addw, Sllw, Illegal, Illegal, Illegal, Srlw, Illegal, Illegal]),
                0x20 => pick([Subw, Illegal, Illegal, Illegal, Illegal, Sraw, Illegal, Illegal]),
                1 => pick([Mulw, Illegal, Illegal, Illegal, Divw, Divuw, Remw, Remuw]),
                _ => None,
            };
            Insn::new(op?, rd, rs1, rs2, 0)
        }
        // Kayan yazmaçların sıfırıncısı da yazılır, `rd` olduğu gibi kalır.
        0x07 => Insn { rd: rd as u8, ..Insn::new(pick([Illegal, Illegal, Flw, Fld, Illegal, Illegal, Illegal, Illegal])?, 0, rs1, 0, imm) },
        0x27 => Insn::new(
            pick([Illegal, Illegal, Fsw, Fsd, Illegal, Illegal, Illegal, Illegal])?,
            0,
            rs1,
            rs2,
            bits as i32 >> 25 << 5 | rd as i32,
        ),
        0x43 | 0x47 | 0x4b | 0x4f | 0x53 => Insn::raw(Float, bits),
        0x2f if kind == 2 || kind == 3 => Insn::raw(Atomic, bits),
        0x73 => Insn::raw(System, bits),
        0x0f if kind == 0 => Insn::raw(Fence, bits),
        0x0f if kind == 1 => Insn::raw(FenceI, bits),
        _ => return None,
    })
}

fn compressed(bits: u32) -> Option<Insn> {
    use Op::*;
    let (rd, rs2) = (field(bits, 11, 7), field(bits, 6, 2));
    // Üç bitlik yazmaç alanları x8'den başlar.
    let (high, low) = (field(bits, 9, 7) + 8, field(bits, 4, 2) + 8);
    let small = signed(field(bits, 12, 12) << 5 | rs2, 6);
    let shift = small & 63;
    let word = (field(bits, 5, 5) << 6 | field(bits, 12, 10) << 3 | field(bits, 6, 6) << 2) as i32;
    let double = (field(bits, 6, 5) << 6 | field(bits, 12, 10) << 3) as i32;
    let float = |insn: Insn, rd: u32| Insn { rd: rd as u8, ..insn };
    Some(match (bits & 3, bits >> 13) {
        (0, 0) => {
            let imm = field(bits, 10, 7) << 6 | field(bits, 12, 11) << 4 | field(bits, 5, 5) << 3 | field(bits, 6, 6) << 2;
            if imm == 0 {
                return None;
            }
            Insn::new(Addi, low, 2, 0, imm as i32)
        }
        (0, 1) => float(Insn::new(Fld, 0, high, 0, double), low),
        (0, 2) => Insn::new(Lw, low, high, 0, word),
        (0, 3) => Insn::new(Ld, low, high, 0, double),
        (0, 5) => Insn::new(Fsd, 0, high, low, double),
        (0, 6) => Insn::new(Sw, 0, high, low, word),
        (0, 7) => Insn::new(Sd, 0, high, low, double),
        (1, 0) => Insn::new(Addi, rd, rd, 0, small),
        (1, 1) if rd != 0 => Insn::new(Addiw, rd, rd, 0, small),
        (1, 2) => Insn::new(Addi, rd, 0, 0, small),
        (1, 3) if rd == 2 => {
            let imm = field(bits, 12, 12) << 9
                | field(bits, 4, 3) << 7
                | field(bits, 5, 5) << 6
                | field(bits, 2, 2) << 5
                | field(bits, 6, 6) << 4;
            if imm == 0 {
                return None;
            }
            Insn::new(Addi, 2, 2, 0, signed(imm, 10))
        }
        (1, 3) if small != 0 => Insn::new(Lui, rd, 0, 0, small << 12),
        (1, 4) => match (field(bits, 11, 10), field(bits, 12, 12), field(bits, 6, 5)) {
            (0, ..) => Insn::new(Srli, high, high, 0, shift),
            (1, ..) => Insn::new(Srai, high, high, 0, shift),
            (2, ..) => Insn::new(Andi, high, high, 0, small),
            (_, 0, kind) => Insn::new([Sub, Xor, Or, And][kind as usize], high, high, low, 0),
            (_, _, 0) => Insn::new(Subw, high, high, low, 0),
            (_, _, 1) => Insn::new(Addw, high, high, low, 0),
            _ => return None,
        },
        (1, 5) => {
            let far = field(bits, 12, 12) << 11
                | field(bits, 8, 8) << 10
                | field(bits, 10, 9) << 8
                | field(bits, 6, 6) << 7
                | field(bits, 7, 7) << 6
                | field(bits, 2, 2) << 5
                | field(bits, 11, 11) << 4
                | field(bits, 5, 3) << 1;
            Insn::new(Jal, 0, 0, 0, signed(far, 12))
        }
        (1, kind @ (6 | 7)) => {
            let near = field(bits, 12, 12) << 8
                | field(bits, 6, 5) << 6
                | field(bits, 2, 2) << 5
                | field(bits, 11, 10) << 3
                | field(bits, 4, 3) << 1;
            Insn::new(if kind == 6 { Beq } else { Bne }, 0, high, 0, signed(near, 9))
        }
        (2, 0) => Insn::new(Slli, rd, rd, 0, shift),
        (2, 1) => {
            let imm = field(bits, 4, 2) << 6 | field(bits, 12, 12) << 5 | field(bits, 6, 5) << 3;
            float(Insn::new(Fld, 0, 2, 0, imm as i32), rd)
        }
        (2, 2) if rd != 0 => {
            let imm = field(bits, 3, 2) << 6 | field(bits, 12, 12) << 5 | field(bits, 6, 4) << 2;
            Insn::new(Lw, rd, 2, 0, imm as i32)
        }
        (2, 3) if rd != 0 => {
            let imm = field(bits, 4, 2) << 6 | field(bits, 12, 12) << 5 | field(bits, 6, 5) << 3;
            Insn::new(Ld, rd, 2, 0, imm as i32)
        }
        (2, 4) => match (field(bits, 12, 12), rd, rs2) {
            (0, 0, 0) => return None,
            (0, _, 0) => Insn::new(Jalr, 0, rd, 0, 0),
            (0, ..) => Insn::new(Add, rd, 0, rs2, 0),
            (_, 0, 0) => Insn::raw(System, 0x0010_0073),
            (_, _, 0) => Insn::new(Jalr, 1, rd, 0, 0),
            _ => Insn::new(Add, rd, rd, rs2, 0),
        },
        (2, 5) => Insn::new(Fsd, 0, 2, rs2, (field(bits, 9, 7) << 6 | field(bits, 12, 10) << 3) as i32),
        (2, 6) => Insn::new(Sw, 0, 2, rs2, (field(bits, 8, 7) << 6 | field(bits, 12, 9) << 2) as i32),
        (2, 7) => Insn::new(Sd, 0, 2, rs2, (field(bits, 9, 7) << 6 | field(bits, 12, 10) << 3) as i32),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn short(bits: u32) -> Insn {
        let insn = decode(bits);
        assert_eq!(insn.rs2 & SHORT, SHORT);
        Insn { rs2: insn.rs2 & !SHORT, ..insn }
    }

    #[test]
    fn short_forms_match_long_ones() {
        // Karşılıkları GNU as çıktısından.
        for (compact, long) in [
            (0x1141, 0xff01_0113), // addi sp,sp,-16
            (0xe406, 0x0011_3423), // sd ra,8(sp)
            (0x60a2, 0x0081_3083), // ld ra,8(sp)
            (0x8082, 0x0000_8067), // ret
            (0x4501, 0x0000_0513), // li a0,0
            (0x952e, 0x00b5_0533), // add a0,a0,a1
            (0x6785, 0x0000_17b7), // lui a5,1
            (0x0808, 0x0101_0513), // addi a0,sp,16
            (0x9d0d, 0x40b5_053b), // subw a0,a0,a1
            (0xb7fd, 0xfe1f_f06f), // j .-18
        ] {
            let (compact, long) = (short(compact), decode(long));
            if long.op == Op::Jal {
                assert_eq!((compact.op, compact.rd), (long.op, long.rd));
                assert_eq!(compact.imm, -18);
            } else {
                assert_eq!(compact, long);
            }
        }
    }

    #[test]
    fn zero_and_ones_are_illegal() {
        assert_eq!(decode(0).op, Op::Illegal);
        assert_eq!(decode(0xffff_ffff).op, Op::Illegal);
    }

    #[test]
    fn no_encoding_panics() {
        for bits in 0..=0xffff {
            decode(bits);
        }
        let mut bits = 1u32;
        for _ in 0..3_000_000 {
            bits = bits.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            decode(bits | 3);
        }
    }
}
