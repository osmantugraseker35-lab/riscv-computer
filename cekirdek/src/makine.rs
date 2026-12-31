//! Makinenin tamamı: işlemci, bellek ve aygıtlar bir araya gelir, donanım yazılımı yüklenir.

use crate::agac::{Tree, Wide};
use crate::aygit::{CLINT, DISK, DISK_LINE, PLIC, RTC, RTC_LINE, SERIAL, SERIAL_LINE, TEST};
use crate::bellek::{Memory, RAM};
use crate::disk::Disk;
use crate::durum::FREQUENCY;
use crate::elf::Image;
use crate::islemci::{Cpu, State};

/// Çekirdeğin yeri: donanım yazılımının 2 MiB üstü.
const KERNEL: u64 = RAM + 0x20_0000;
const EXTENSIONS: [&str; 11] = ["i", "m", "a", "f", "d", "c", "zicntr", "zicsr", "zifencei", "zihpm", "sstc"];

#[derive(Clone)]
pub struct Setup {
    pub ram: usize,
    /// M kipinde çalışan donanım yazılımı: OpenSBI `fw_dynamic`, ham ya da ELF.
    pub firmware: Vec<u8>,
    /// S kipine geçince çalışacak çekirdek.
    pub kernel: Vec<u8>,
    pub disk: Vec<u8>,
    pub arguments: String,
    /// Çekirdeğin rastgele sayı üretecine tohum.
    pub seed: [u8; 32],
    /// 1970'ten beri geçen nanosaniye.
    pub date: u64,
}

pub struct Machine {
    pub cpu: Cpu,
}

impl Machine {
    pub fn new(mut setup: Setup) -> Result<Self, String> {
        let mut memory = Memory::new(setup.ram);
        let size = memory.ram.len() as u64;
        memory.devices.disk = Disk::new(std::mem::take(&mut setup.disk));
        memory.devices.date = setup.date;

        let entry = match Image::parse(&setup.firmware) {
            Ok(image) => {
                image.load(&mut memory)?;
                image.entry
            }
            Err(_) if memory.write(RAM, &setup.firmware) => RAM,
            Err(_) => return Err("donanım yazılımı belleğe sığmıyor".into()),
        };
        if !setup.kernel.is_empty() && !memory.write(KERNEL, &setup.kernel) {
            return Err("çekirdek belleğe sığmıyor".into());
        }

        // Ağaç belleğin sonuna, çekirdeğin üstüne yazmayacağı yere konur.
        let tree = describe(size, &setup);
        let place = RAM + size - 0x20_0000;
        // `fw_dynamic` sıradaki aşamayı buradan öğrenir: işaret, sürüm, adres, kip (S), seçenekler, çekirdek numarası.
        let next: Vec<u8> = [0x4942_534f, 2, KERNEL, 1, 0, 0].iter().flat_map(|field: &u64| field.to_le_bytes()).collect();
        if size < 0x100_0000 || !memory.write(place, &tree) || !memory.write(place - 0x1000, &next) {
            return Err("bellek en az 16 MiB olmalı".into());
        }

        let mut cpu = Cpu::new(memory);
        cpu.pc = entry;
        cpu.x[11] = place;
        cpu.x[12] = place - 0x1000;
        Ok(Self { cpu })
    }

    pub fn run(&mut self, budget: u64) -> State {
        self.cpu.run(budget)
    }

    /// Klavyeden gelenler.
    pub fn send(&mut self, bytes: &[u8]) {
        self.cpu.memory.devices.serial.receive(bytes);
    }

    /// Ekrana yazılanlar.
    pub fn receive(&mut self) -> Vec<u8> {
        self.cpu.memory.devices.serial.take()
    }
}

fn describe(size: u64, setup: &Setup) -> Vec<u8> {
    const CPU: u32 = 1;
    const INTERRUPTS: u32 = 2;
    const POWER: u32 = 3;
    let mut tree = Tree::default();
    let device = |tree: &mut Tree, name: &str, kind: &str, place: u64, size: u64, line: u32| {
        tree.node(&format!("{name}@{place:x}"), |node| {
            node.set("compatible", kind).set("reg", Wide([place, size])).set("interrupts", [line]).set("interrupt-parent", [INTERRUPTS]);
            if name == "serial" {
                node.set("clock-frequency", [3_686_400]);
            }
        });
    };
    tree.node("", |root| {
        root.set("#address-cells", [2]).set("#size-cells", [2]).set("compatible", "riscv-virtio").set("model", "kirmik");
        root.node("chosen", |node| {
            node.set("bootargs", setup.arguments.as_str());
            node.set("stdout-path", format!("/soc/serial@{SERIAL:x}").as_str());
            node.set("rng-seed", &setup.seed[..]);
        });
        root.node(&format!("memory@{RAM:x}"), |node| {
            node.set("device_type", "memory").set("reg", Wide([RAM, size]));
        });
        root.node("cpus", |node| {
            node.set("#address-cells", [1]).set("#size-cells", [0]).set("timebase-frequency", [FREQUENCY as u32]);
            node.node("cpu@0", |node| {
                node.set("device_type", "cpu").set("reg", [0]).set("status", "okay").set("compatible", "riscv");
                node.set("riscv,isa", "rv64imafdc_zicntr_zicsr_zifencei_zihpm_sstc").set("riscv,isa-base", "rv64i");
                node.set("riscv,isa-extensions", EXTENSIONS).set("mmu-type", "riscv,sv39");
                node.node("interrupt-controller", |node| {
                    node.set("#interrupt-cells", [1]).mark("interrupt-controller").set("compatible", "riscv,cpu-intc");
                    node.set("phandle", [CPU]);
                });
            });
        });
        root.node("soc", |soc| {
            soc.set("#address-cells", [2]).set("#size-cells", [2]).set("compatible", "simple-bus").mark("ranges");
            soc.node(&format!("clint@{CLINT:x}"), |node| {
                node.set("compatible", ["sifive,clint0", "riscv,clint0"]).set("reg", Wide([CLINT, 0x1_0000]));
                node.set("interrupts-extended", [CPU, 3, CPU, 7]);
            });
            soc.node(&format!("plic@{PLIC:x}"), |node| {
                node.set("compatible", ["sifive,plic-1.0.0", "riscv,plic0"]).set("reg", Wide([PLIC, 0x60_0000]));
                node.set("#interrupt-cells", [1]).set("#address-cells", [0]).mark("interrupt-controller");
                node.set("interrupts-extended", [CPU, 11, CPU, 9]).set("riscv,ndev", [31]).set("phandle", [INTERRUPTS]);
            });
            device(soc, "serial", "ns16550a", SERIAL, 0x100, SERIAL_LINE);
            device(soc, "virtio_mmio", "virtio,mmio", DISK, 0x1000, DISK_LINE);
            device(soc, "rtc", "google,goldfish-rtc", RTC, 0x1000, RTC_LINE);
            soc.node(&format!("test@{TEST:x}"), |node| {
                node.set("compatible", ["sifive,test1", "sifive,test0", "syscon"]).set("reg", Wide([TEST, 0x1000])).set("phandle", [POWER]);
            });
        });
        for (name, value) in [("poweroff", 0x5555), ("reboot", 0x7777)] {
            root.node(name, |node| {
                node.set("compatible", format!("syscon-{name}").as_str()).set("regmap", [POWER]).set("offset", [0]);
                node.set("value", [value]);
            });
        }
    });
    tree.finish()
}
