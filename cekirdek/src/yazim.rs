//! Komutların okunur yazılışı.

use crate::komut::{Insn, Op, SINK, field};

const NAMES: [&str; 32] = [
    "zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2", "a3", "a4", "a5", "a6", "a7", "s2", "s3", "s4", "s5",
    "s6", "s7", "s8", "s9", "s10", "s11", "t3", "t4", "t5", "t6",
];

pub fn register(index: u8) -> &'static str {
    NAMES[index as usize & 31]
}

fn float(index: u32) -> String {
    let name = NAMES[index as usize & 31];
    match index {
        0..=7 => format!("ft{index}"),
        28..=31 => format!("ft{}", index - 20),
        _ => format!("f{name}"),
    }
}

fn atomic(bits: u32) -> String {
    let name = match bits >> 27 {
        0x02 => "lr",
        0x03 => "sc",
        0x01 => "amoswap",
        0x00 => "amoadd",
        0x04 => "amoxor",
        0x0c => "amoand",
        0x08 => "amoor",
        0x10 => "amomin",
        0x14 => "amomax",
        0x18 => "amominu",
        0x1c => "amomaxu",
        _ => return "geçersiz".into(),
    };
    let size = if field(bits, 14, 12) == 2 { "w" } else { "d" };
    let [rd, rs1, rs2] = [field(bits, 11, 7), field(bits, 19, 15), field(bits, 24, 20)].map(|index| register(index as u8));
    if name == "lr" { format!("lr.{size} {rd}, ({rs1})") } else { format!("{name}.{size} {rd}, {rs2}, ({rs1})") }
}

fn arithmetic(bits: u32) -> String {
    let (rd, a, b) = (field(bits, 11, 7), field(bits, 19, 15), field(bits, 24, 20));
    let kind = field(bits, 14, 12) as usize;
    let size = match field(bits, 26, 25) {
        0 => "s",
        1 => "d",
        _ => return "geçersiz".into(),
    };
    let whole = |index: u32| register(index as u8);
    if bits & 0x7f != 0x53 {
        let name = ["fmadd", "fmsub", "fnmsub", "fnmadd"][field(bits, 3, 2) as usize];
        return format!("{name}.{size} {}, {}, {}, {}", float(rd), float(a), float(b), float(bits >> 27));
    }
    let three = |name: &str| format!("{name}.{size} {}, {}, {}", float(rd), float(a), float(b));
    let integer = ["w", "wu", "l", "lu"][b as usize & 3];
    match bits >> 27 {
        0x00 => three("fadd"),
        0x01 => three("fsub"),
        0x02 => three("fmul"),
        0x03 => three("fdiv"),
        0x04 => three(["fsgnj", "fsgnjn", "fsgnjx"][kind.min(2)]),
        0x05 => three(["fmin", "fmax"][kind & 1]),
        0x0b => format!("fsqrt.{size} {}, {}", float(rd), float(a)),
        0x08 => format!("fcvt.{size}.{} {}, {}", if size == "s" { "d" } else { "s" }, float(rd), float(a)),
        0x14 => format!("{}.{size} {}, {}, {}", ["fle", "flt", "feq"][kind.min(2)], whole(rd), float(a), float(b)),
        0x18 => format!("fcvt.{integer}.{size} {}, {}", whole(rd), float(a)),
        0x1a => format!("fcvt.{size}.{integer} {}, {}", float(rd), whole(a)),
        0x1c if kind == 1 => format!("fclass.{size} {}, {}", whole(rd), float(a)),
        0x1c => format!("fmv.x.{} {}, {}", if size == "s" { "w" } else { "d" }, whole(rd), float(a)),
        0x1e => format!("fmv.{}.x {}, {}", if size == "s" { "w" } else { "d" }, float(rd), whole(a)),
        _ => "geçersiz".into(),
    }
}

fn system(bits: u32) -> String {
    let kind = field(bits, 14, 12) as usize;
    if kind != 0 {
        let source = field(bits, 19, 15);
        let source = if kind >= 4 { source.to_string() } else { register(source as u8).into() };
        let name = ["", "csrrw", "csrrs", "csrrc", "", "csrrwi", "csrrsi", "csrrci"][kind];
        return format!("{name} {}, {}, {source}", register(field(bits, 11, 7) as u8), control(bits >> 20));
    }
    match bits {
        0x0000_0073 => "ecall".into(),
        0x0010_0073 => "ebreak".into(),
        0x3020_0073 => "mret".into(),
        0x1020_0073 => "sret".into(),
        0x1050_0073 => "wfi".into(),
        _ => format!("sfence.vma {}, {}", register(field(bits, 19, 15) as u8), register(field(bits, 24, 20) as u8)),
    }
}

fn control(number: u32) -> String {
    let name = match number {
        0x001 => "fflags",
        0x002 => "frm",
        0x003 => "fcsr",
        0x100 => "sstatus",
        0x104 => "sie",
        0x105 => "stvec",
        0x140 => "sscratch",
        0x141 => "sepc",
        0x142 => "scause",
        0x143 => "stval",
        0x144 => "sip",
        0x14d => "stimecmp",
        0x180 => "satp",
        0x300 => "mstatus",
        0x302 => "medeleg",
        0x303 => "mideleg",
        0x304 => "mie",
        0x305 => "mtvec",
        0x340 => "mscratch",
        0x341 => "mepc",
        0x342 => "mcause",
        0x343 => "mtval",
        0x344 => "mip",
        0xc00 => "cycle",
        0xc01 => "time",
        0xc02 => "instret",
        _ => return format!("{number:#x}"),
    };
    name.into()
}

impl Insn {
    /// Komutun yazılışı, `pc` dallanma hedefini göstermek için.
    pub fn text(&self, pc: u64) -> String {
        let (rd, a, b) = (register(if self.rd == SINK { 0 } else { self.rd }), register(self.rs1), register(self.rs2));
        let imm = self.imm;
        let target = pc.wrapping_add(imm as i64 as u64);
        let name = format!("{:?}", self.op).to_lowercase();
        match self.op {
            Op::Unknown | Op::Split | Op::Illegal => "geçersiz".into(),
            Op::Float => arithmetic(imm as u32),
            Op::Atomic => atomic(imm as u32),
            Op::System => system(imm as u32),
            Op::Fence => "fence".into(),
            Op::FenceI => "fence.i".into(),
            Op::Lui | Op::Auipc => format!("{name} {rd}, {:#x}", imm as u32 >> 12),
            Op::Jal if rd == "zero" => format!("j {target:#x}"),
            Op::Jal => format!("jal {rd}, {target:#x}"),
            Op::Jalr if rd == "zero" && a == "ra" && imm == 0 => "ret".into(),
            Op::Jalr => format!("jalr {rd}, {imm}({a})"),
            Op::Beq | Op::Bne | Op::Blt | Op::Bge | Op::Bltu | Op::Bgeu => format!("{name} {a}, {b}, {target:#x}"),
            Op::Lb | Op::Lh | Op::Lw | Op::Ld | Op::Lbu | Op::Lhu | Op::Lwu => format!("{name} {rd}, {imm}({a})"),
            Op::Sb | Op::Sh | Op::Sw | Op::Sd => format!("{name} {b}, {imm}({a})"),
            Op::Flw | Op::Fld => format!("{name} {}, {imm}({a})", float(self.rd.into())),
            Op::Fsw | Op::Fsd => format!("{name} {}, {imm}({a})", float(self.rs2 as u32 & 31)),
            Op::Addi if rd == "zero" && a == "zero" => "nop".into(),
            Op::Addi if a == "zero" => format!("li {rd}, {imm}"),
            Op::Addi if imm == 0 => format!("mv {rd}, {a}"),
            Op::Add if a == "zero" => format!("mv {rd}, {b}"),
            Op::Addi | Op::Slti | Op::Sltiu | Op::Xori | Op::Ori | Op::Andi | Op::Slli | Op::Srli | Op::Srai => {
                format!("{name} {rd}, {a}, {imm}")
            }
            Op::Addiw | Op::Slliw | Op::Srliw | Op::Sraiw => format!("{name} {rd}, {a}, {imm}"),
            _ => format!("{name} {rd}, {a}, {b}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::komut::decode;

    #[test]
    fn readable_forms() {
        // GNU objdump'ın yazdıkları, dallanma hedefleri 0x1000'e göre.
        for (bits, text) in [
            (0xff01_0113, "addi sp, sp, -16"),
            (0x0011_3423, "sd ra, 8(sp)"),
            (0x8082, "ret"),
            (0x4501, "li a0, 0"),
            (0x952e, "add a0, a0, a1"),
            (0x0000_0517, "auipc a0, 0x0"),
            (0x00b5_0463, "beq a0, a1, 0x1008"),
            (0xffdf_f06f, "j 0xffc"),
            (0x1005_2573, "csrrs a0, sstatus, a0"),
            (0x12a5_f553, "fmul.d fa0, fa1, fa0"),
            (0xe205_0553, "fmv.x.d a0, fa0"),
            (0x1005_252f, "lr.w a0, (a0)"),
            (0x00b5_252f, "amoadd.w a0, a1, (a0)"),
            (0x1050_0073, "wfi"),
        ] {
            assert_eq!(decode(bits).text(0x1000), text);
        }
    }
}
