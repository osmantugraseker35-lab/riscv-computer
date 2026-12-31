//! virtio blok aygıtı (mmio, sürüm 2). İstekler bellekteki halkadan okunur, sonuç aynı yere yazılır.

use crate::bellek::Memory;

pub const SECTOR: usize = 512;
const QUEUE: u32 = 128;
/// VERSION_1 ve FLUSH.
const FEATURES: u64 = 1 << 32 | 1 << 9;

const NEXT: u16 = 1;
const WRITABLE: u16 = 2;

#[derive(Default)]
pub struct Disk {
    pub content: Vec<u8>,
    /// Okunan ve yazılan sektörler.
    pub traffic: [u64; 2],
    page: u32,
    driver_page: u32,
    status: u32,
    interrupt: u32,
    size: u32,
    ready: bool,
    /// Tanımlar, bekleyenler ve bitenler halkası.
    rings: [u64; 3],
    seen: u16,
    pub kicked: bool,
}

struct Piece {
    address: u64,
    length: usize,
    writable: bool,
}

impl Disk {
    pub fn new(mut content: Vec<u8>) -> Self {
        content.resize(content.len().next_multiple_of(SECTOR), 0);
        Self { content, ..Self::default() }
    }

    pub fn raised(&self) -> bool {
        self.interrupt != 0
    }

    pub fn read(&self, offset: u64, size: usize) -> u64 {
        if offset >= 0x100 {
            let capacity = (self.content.len() / SECTOR) as u64;
            return match offset - 0x100 {
                at @ 0..8 => capacity >> (8 * at) & if size == 8 { u64::MAX } else { (1 << (8 * size)) - 1 },
                _ => 0,
            };
        }
        let value = match offset {
            0x000 => 0x7472_6976,
            0x004 => 2,
            // Diski olmayan makinede yuva boş görünür.
            0x008 => 2 * u32::from(!self.content.is_empty()),
            0x00c => 0x4b52_4d4b,
            0x010 => (FEATURES >> (32 * self.page.min(1))) as u32 * u32::from(self.page < 2),
            0x034 => QUEUE,
            0x044 => self.ready.into(),
            0x060 => self.interrupt,
            0x070 => self.status,
            _ => 0,
        };
        value.into()
    }

    pub fn write(&mut self, offset: u64, value: u32) {
        let half = |old: u64, high: bool| {
            if high { old & 0xffff_ffff | u64::from(value) << 32 } else { old & !0xffff_ffff | u64::from(value) }
        };
        match offset {
            0x014 => self.page = value,
            0x024 => self.driver_page = value,
            0x038 => self.size = value.min(QUEUE),
            0x044 => self.ready = value & 1 == 1,
            0x050 => self.kicked = true,
            0x064 => self.interrupt &= !value,
            0x070 if value == 0 => {
                let old = std::mem::take(self);
                *self = Self { content: old.content, traffic: old.traffic, ..Self::default() };
            }
            0x070 => self.status = value,
            0x080 | 0x084 | 0x090 | 0x094 | 0x0a0 | 0x0a4 => {
                let ring = &mut self.rings[(offset as usize - 0x80) / 0x10];
                *ring = half(*ring, offset & 4 != 0);
            }
            _ => {}
        }
    }

    /// Bekleyen istekleri bitirir.
    pub fn serve(&mut self, memory: &mut Memory) {
        self.kicked = false;
        if !self.ready || self.size == 0 {
            return;
        }
        let [_, waiting, finished] = self.rings;
        let Some(end) = number::<2>(memory, waiting + 2) else { return };
        // Sürücü sayacı bozsa bile halkadan fazlasına bakılmaz.
        for _ in 0..self.size {
            if self.seen == end as u16 {
                break;
            }
            let slot = u64::from(self.seen) % u64::from(self.size);
            let Some(head) = number::<2>(memory, waiting + 4 + 2 * slot) else { return };
            let written = self.request(memory, head as u16).unwrap_or(0);
            memory.write(finished + 4 + 8 * slot, &(head | (written as u64) << 32).to_le_bytes());
            self.seen = self.seen.wrapping_add(1);
            memory.write(finished + 2, &self.seen.to_le_bytes());
            self.interrupt |= 1;
        }
    }

    fn chain(&self, memory: &mut Memory, head: u16) -> Option<Vec<Piece>> {
        let mut pieces = Vec::new();
        let mut index = u64::from(head);
        for _ in 0..self.size {
            if index >= self.size.into() {
                return None;
            }
            let at = self.rings[0] + 16 * index;
            let rest = number::<8>(memory, at + 8)?;
            let flags = (rest >> 32) as u16;
            pieces.push(Piece {
                address: number::<8>(memory, at)?,
                length: (rest & 0xffff_ffff) as usize,
                writable: flags & WRITABLE != 0,
            });
            if flags & NEXT == 0 {
                return Some(pieces);
            }
            index = rest >> 48;
        }
        None
    }

    /// Tek istek: başlık, veri parçaları, bir baytlık sonuç. Belleğe yazılan bayt sayısını verir.
    fn request(&mut self, memory: &mut Memory, head: u16) -> Option<usize> {
        let pieces = self.chain(memory, head)?;
        let (header, rest) = pieces.split_first()?;
        let (result, data) = rest.split_last()?;
        let kind = number::<4>(memory, header.address)?;
        let sector = number::<8>(memory, header.address + 8)?;
        let mut at = (sector as usize).checked_mul(SECTOR)?;
        let mut written = 0;
        let mut done = true;
        for piece in data {
            let place = at.checked_add(piece.length).and_then(|end| self.content.get_mut(at..end));
            done &= match (kind, place) {
                (0, Some(place)) if piece.writable => {
                    written += piece.length;
                    self.traffic[0] += (piece.length / SECTOR) as u64;
                    memory.write(piece.address, place)
                }
                (1, Some(place)) if !piece.writable => {
                    self.traffic[1] += (piece.length / SECTOR) as u64;
                    memory.slice(piece.address, piece.length).map(|bytes| place.copy_from_slice(bytes)).is_some()
                }
                (8, _) if piece.writable => {
                    let mut name = b"kirmik".to_vec();
                    name.resize(piece.length.min(20), 0);
                    written += name.len();
                    memory.write(piece.address, &name)
                }
                _ => false,
            };
            at = at.saturating_add(piece.length);
        }
        let status = match kind {
            0 | 1 | 8 if done => 0,
            4 => 0,
            0 | 1 | 8 => 1,
            _ => 2,
        };
        memory.write(result.address, &[status]);
        Some(written + 1)
    }
}

fn number<const N: usize>(memory: &mut Memory, address: u64) -> Option<u64> {
    let mut whole = [0; 8];
    whole[..N].copy_from_slice(memory.slice(address, N)?);
    Some(u64::from_le_bytes(whole))
}
