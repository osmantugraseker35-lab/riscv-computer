//! Bellek adresiyle erişilen aygıtlar. Adresler QEMU'nun `virt` makinesindekilerle aynıdır.

use crate::disk::Disk;
use crate::durum::FREQUENCY;
use crate::seri::Serial;

pub const TEST: u64 = 0x10_0000;
pub const RTC: u64 = 0x10_1000;
pub const CLINT: u64 = 0x200_0000;
pub const PLIC: u64 = 0xc00_0000;
pub const SERIAL: u64 = 0x1000_0000;
pub const DISK: u64 = 0x1000_1000;

pub const DISK_LINE: u32 = 1;
pub const SERIAL_LINE: u32 = 10;
pub const RTC_LINE: u32 = 11;

/// Zamanlayıcı ve yazılım kesmesi.
pub struct Clint {
    pub software: bool,
    pub compare: u64,
    /// Okunabilsin diye her dilim başında yenilenir.
    pub time: u64,
    /// `mtime`'a yazılan değer, işlemci saatini buna göre kaydırır.
    pub moved: Option<u64>,
}

/// Aygıt kesmelerini sıralayıp işlemciye ileten birim. Bağlam 0 M kipi, 1 S kipidir.
#[derive(Default)]
pub struct Plic {
    priority: [u32; 32],
    /// Aygıtların hatları.
    lines: u32,
    pending: u32,
    /// Alınmış, bittiği bildirilmemiş kesmeler.
    claimed: u32,
    enabled: [u32; 2],
    threshold: [u32; 2],
}

impl Plic {
    pub fn set_line(&mut self, source: u32, up: bool) {
        let bit = 1 << source;
        self.lines = if up { self.lines | bit } else { self.lines & !bit };
        self.pending = self.pending & !bit | self.lines & bit & !self.claimed;
    }

    /// Bağlamın almasını bekleyen en öncelikli kaynak.
    fn best(&self, context: usize) -> u32 {
        let ready = self.pending & self.enabled[context];
        let mut best = (self.threshold[context], 0);
        for source in 1..32 {
            if ready >> source & 1 == 1 && self.priority[source as usize] > best.0 {
                best = (self.priority[source as usize], source);
            }
        }
        best.1
    }

    pub fn raised(&self, context: usize) -> bool {
        self.pending & self.enabled[context] != 0 && self.best(context) != 0
    }

    fn read(&mut self, offset: u64) -> u32 {
        match offset {
            0..0x80 => self.priority[offset as usize / 4],
            0x1000 => self.pending,
            0x2000 | 0x2080 => self.enabled[(offset as usize - 0x2000) / 0x80],
            0x20_0000 | 0x20_1000 => self.threshold[(offset as usize - 0x20_0000) / 0x1000],
            0x20_0004 | 0x20_1004 => {
                let source = self.best((offset as usize - 0x20_0000) / 0x1000);
                let bit = if source == 0 { 0 } else { 1 << source };
                self.pending &= !bit;
                self.claimed |= bit;
                source
            }
            _ => 0,
        }
    }

    fn write(&mut self, offset: u64, value: u32) {
        match offset {
            4..0x80 => self.priority[offset as usize / 4] = value & 7,
            0x2000 | 0x2080 => self.enabled[(offset as usize - 0x2000) / 0x80] = value & !1,
            0x20_0000 | 0x20_1000 => self.threshold[(offset as usize - 0x20_0000) / 0x1000] = value & 7,
            0x20_0004 | 0x20_1004 if value < 32 => {
                self.claimed &= !(1 << value);
                self.pending |= self.lines & 1 << value & !self.claimed;
            }
            _ => {}
        }
    }
}

pub struct Devices {
    pub clint: Clint,
    pub plic: Plic,
    pub serial: Serial,
    pub disk: Disk,
    /// Makine açılırken takvim, 1970'ten beri nanosaniye.
    pub date: u64,
    /// Takvimin okunan alt yarısıyla birlikte saklanan üst yarısı.
    date_high: u64,
    /// Makine kapandıysa çıkış kodu.
    pub off: Option<u32>,
    pub restart: bool,
}

impl Default for Devices {
    fn default() -> Self {
        let clint = Clint { software: false, compare: u64::MAX, time: 0, moved: None };
        Self {
            clint,
            plic: Plic::default(),
            serial: Serial::default(),
            disk: Disk::default(),
            date: 0,
            date_high: 0,
            off: None,
            restart: false,
        }
    }
}

/// Sekiz baytlık yazmacın istenen parçası.
fn part(whole: u64, address: u64, size: usize) -> u64 {
    let value = whole >> (8 * (address & 7));
    if size == 8 { value } else { value & ((1 << (8 * size)) - 1) }
}

/// Sekiz baytlık yazmacın bir parçasını değiştirir.
fn merge(whole: u64, address: u64, size: usize, value: u64) -> u64 {
    let mask = if size == 8 { u64::MAX } else { (1 << (8 * size)) - 1 };
    let shift = 8 * (address & 7);
    whole & !(mask << shift) | (value & mask) << shift
}

impl Devices {
    /// Aygıtların kesme hatlarını PLIC'e bildirir.
    pub fn refresh(&mut self) {
        self.plic.set_line(DISK_LINE, self.disk.raised());
        self.plic.set_line(SERIAL_LINE, self.serial.raised());
    }

    pub fn read(&mut self, address: u64, size: usize) -> Option<u64> {
        let value = self.read_register(address, size);
        self.refresh();
        value
    }

    pub fn write(&mut self, address: u64, size: usize, value: u64) -> Option<()> {
        let done = self.write_register(address, size, value);
        self.refresh();
        done
    }

    fn read_register(&mut self, address: u64, size: usize) -> Option<u64> {
        Some(match address {
            TEST..0x10_1000 => 0,
            RTC..0x10_2000 => match address - RTC {
                0 => {
                    let now = self.date.wrapping_add(self.clint.time.wrapping_mul(1_000_000_000 / FREQUENCY));
                    self.date_high = now >> 32;
                    now & 0xffff_ffff
                }
                4 => self.date_high,
                _ => 0,
            },
            CLINT..0x201_0000 => match address - CLINT {
                0..4 => self.clint.software.into(),
                0x4000..0x4008 => part(self.clint.compare, address, size),
                0xbff8..0xc000 => part(self.clint.time, address, size),
                _ => 0,
            },
            PLIC..0x1000_0000 => self.plic.read(address - PLIC).into(),
            SERIAL..0x1000_0100 => self.serial.read(address - SERIAL).into(),
            DISK..0x1000_2000 => self.disk.read(address - DISK, size),
            _ => return None,
        })
    }

    fn write_register(&mut self, address: u64, size: usize, value: u64) -> Option<()> {
        match address {
            TEST => match value & 0xffff {
                0x5555 => self.off = Some(0),
                0x3333 => self.off = Some((value >> 16) as u32),
                0x7777 => (self.off, self.restart) = (Some(0), true),
                _ => {}
            },
            CLINT..0x201_0000 => match address - CLINT {
                0..4 => self.clint.software = value & 1 == 1,
                0x4000..0x4008 => self.clint.compare = merge(self.clint.compare, address, size, value),
                0xbff8..0xc000 => self.clint.moved = Some(merge(self.clint.time, address, size, value)),
                _ => {}
            },
            // Alarmı yok, yazılanların etkisi olmaz.
            RTC..0x10_2000 => {}
            PLIC..0x1000_0000 => self.plic.write(address - PLIC, value as u32),
            SERIAL..0x1000_0100 => self.serial.write(address - SERIAL, value as u8),
            DISK..0x1000_2000 => self.disk.write(address - DISK, value as u32),
            _ => return None,
        }
        Some(())
    }
}
