//! Fiziksel bellek koruması (PMP): 16 bölge, en küçük parça 4 KiB.

use crate::bellek::Access;

const LOCKED: u8 = 0x80;

#[derive(Clone, Default)]
pub struct Guard {
    settings: [u8; 16],
    addresses: [u64; 16],
}

impl Guard {
    pub fn settings(&self, register: usize) -> u64 {
        // RV64'te yalnızca çift numaralı yazmaçlar var, her biri sekiz bölge tutar.
        let mut bytes = [0; 8];
        bytes.copy_from_slice(&self.settings[register * 4..][..8]);
        u64::from_le_bytes(bytes)
    }

    pub fn set_settings(&mut self, register: usize, value: u64) {
        for (place, new) in self.settings[register * 4..][..8].iter_mut().zip(value.to_le_bytes()) {
            if *place & LOCKED == 0 {
                // Yazılabilir ama okunamaz bölge yok, 4 baytlık bölge (NA4) bu parça boyunda seçilemez.
                let new = if new & 3 == 2 { new & !2 } else { new };
                *place = if new >> 3 & 3 == 2 { new & 0x87 } else { new & 0x9f };
            }
        }
    }

    pub fn address(&self, index: usize) -> u64 {
        // Parçadan küçük bitler NAPOT'ta 1, ötekilerde 0 okunur.
        if self.settings[index] >> 3 & 3 == 3 { self.addresses[index] | 0x1ff } else { self.addresses[index] & !0x3ff }
    }

    pub fn set_address(&mut self, index: usize, value: u64) {
        let next = self.settings.get(index + 1).copied().unwrap_or(0);
        let locked = self.settings[index] & LOCKED != 0 || next & LOCKED != 0 && next >> 3 & 3 == 1;
        if !locked {
            self.addresses[index] = value & ((1 << 54) - 1);
        }
    }

    /// Bölgenin başı ve sonu, 4 baytlık birimlerle.
    fn range(&self, index: usize) -> Option<(u64, u64)> {
        let address = self.address(index);
        match self.settings[index] >> 3 & 3 {
            1 => Some((if index == 0 { 0 } else { self.addresses[index - 1] & !0x3ff }, address)),
            3 => {
                let size = 1u64.checked_shl(address.trailing_ones() + 1).unwrap_or(0);
                let base = address & !size.wrapping_sub(1);
                Some((base, if size == 0 { u64::MAX } else { base.saturating_add(size) }))
            }
            _ => None,
        }
    }

    /// Erişime izin var mı? M kipi yalnızca kilitli bölgelere takılır.
    pub fn allows(&self, address: u64, access: Access, machine: bool) -> bool {
        let place = address >> 2;
        for (index, settings) in self.settings.iter().enumerate() {
            let Some((from, to)) = self.range(index) else { continue };
            if place < from || place >= to {
                continue;
            }
            let bit = match access {
                Access::Load => 1,
                Access::Store => 2,
                Access::Fetch => 4,
            };
            return machine && settings & LOCKED == 0 || settings & bit != 0;
        }
        machine
    }
}
