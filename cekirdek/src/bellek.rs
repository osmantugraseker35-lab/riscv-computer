//! Ana bellek, sanal adres çevirisi ve çözülmüş komutların sayfaları.

use crate::aygit::Devices;
use crate::komut::{Insn, is_short};
use crate::koruma::Guard;

pub const RAM: u64 = 0x8000_0000;
pub const PAGE: u64 = 4096;
const SLOTS: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    Fetch,
    Load,
    Store,
}

/// Komutun yarıda kalma nedeni.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Trap {
    pub cause: u64,
    pub value: u64,
}

impl Access {
    fn page_fault(self, address: u64) -> Trap {
        Trap { cause: [12, 13, 15][self as usize], value: address }
    }

    fn denied(self, address: u64) -> Trap {
        Trap { cause: [1, 5, 7][self as usize], value: address }
    }

    fn misaligned(self, address: u64) -> Trap {
        Trap { cause: [0, 4, 6][self as usize], value: address }
    }
}

#[derive(Clone, Copy)]
struct Entry {
    /// Sayfanın sanal adresi. Boşsa 1'dir, hiçbir adresle eşleşmez.
    tag: u64,
    /// Sanal adrese eklenince bellekteki yeri verir.
    base: u64,
}

const EMPTY: Entry = Entry { tag: 1, base: 0 };

#[derive(Clone)]
struct Lookaside {
    fetch: [Entry; SLOTS],
    load: [Entry; SLOTS],
    store: [Entry; SLOTS],
}

impl Lookaside {
    const NEW: Self = Self { fetch: [EMPTY; SLOTS], load: [EMPTY; SLOTS], store: [EMPTY; SLOTS] };

    fn of(&mut self, access: Access) -> &mut [Entry; SLOTS] {
        match access {
            Access::Fetch => &mut self.fetch,
            Access::Load => &mut self.load,
            Access::Store => &mut self.store,
        }
    }
}

/// Adresin hangi gözle çevrildiği. Kip değişince önbellek boşalmasın diye her birinin yeri ayrıdır.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    User,
    Supervisor,
    /// Çekirdek, kullanıcının sayfalarına erişme izniyle (`sstatus.SUM`).
    Reaching,
    /// M kipi, çevirisiz.
    Physical,
}

pub type Code = [Insn; PAGE as usize / 2];

pub struct Memory {
    pub ram: Vec<u8>,
    pub devices: Devices,
    /// Çalıştırılmış sayfaların çözülmüş komutları.
    code: Vec<Option<Box<Code>>>,
    /// Çözülmüş komutu olan sayfalar. Buralara yazınca komutlar atılır.
    marked: Vec<bool>,
    /// Sayfalara nasıl dokunulduğu: 1 komut, 2 okuma, 4 yazma. Ekrandaki harita bunu okuyup sıfırlar.
    pub touched: Vec<u8>,
    lookaside: Box<[Lookaside; 4]>,
    /// Veri erişimlerinin gözü.
    pub view: View,
    /// Kök sayfa tablosu, çeviri kapalıysa boş.
    pub root: Option<u64>,
    pub guard: Guard,
    /// Yalnızca çalıştırılabilir sayfalar okunabilir (`mstatus.MXR`).
    pub readable: bool,
    running: usize,
    /// İşlemci çalıştığı sayfayı bırakıp yeniden bakmalı.
    pub leave: bool,
    reservation: Option<u64>,
}

impl Memory {
    pub fn new(size: usize) -> Self {
        let size = size.next_multiple_of(PAGE as usize);
        let frames = size / PAGE as usize;
        Self {
            ram: vec![0; size],
            devices: Devices::default(),
            code: (0..frames).map(|_| None).collect(),
            marked: vec![false; frames],
            touched: vec![0; frames],
            lookaside: vec![Lookaside::NEW; 4].into_boxed_slice().try_into().unwrap_or_else(|_| unreachable!()),
            view: View::Physical,
            root: None,
            guard: Guard::default(),
            readable: false,
            running: usize::MAX,
            leave: false,
            reservation: None,
        }
    }

    /// Fiziksel adresten başlayan parça, tamamı ana bellekteyse.
    pub fn slice(&mut self, address: u64, size: usize) -> Option<&mut [u8]> {
        let at = usize::try_from(address.checked_sub(RAM)?).ok()?;
        self.ram.get_mut(at..at.checked_add(size)?)
    }

    /// Dışarıdan (aygıt, yükleyici) yazar, üstüne yazılan komutlar atılır.
    pub fn write(&mut self, address: u64, bytes: &[u8]) -> bool {
        let Some(place) = self.slice(address, bytes.len()) else { return false };
        place.copy_from_slice(bytes);
        let first = (address - RAM) / PAGE;
        for frame in first..(address - RAM + bytes.len() as u64).div_ceil(PAGE) {
            self.forget(frame as usize);
        }
        true
    }

    pub fn flush(&mut self) {
        for view in self.lookaside.iter_mut() {
            *view = Lookaside::NEW;
        }
        self.leave = true;
    }

    fn forget(&mut self, frame: usize) {
        if std::mem::take(&mut self.marked[frame]) {
            self.code[frame] = None;
            if frame == self.running {
                self.running = usize::MAX;
                self.leave = true;
            }
        }
    }

    /// Sayfanın komutlarını çalıştırılmak üzere verir, iş bitince `put_back` ile geri konur.
    pub fn take(&mut self, frame: usize) -> Box<Code> {
        self.running = frame;
        if !self.marked[frame] {
            self.marked[frame] = true;
            // Bu sayfaya hızlı yoldan yazılırsa değişen komut fark edilmez.
            let place = frame as u64 * PAGE;
            for view in self.lookaside.iter_mut() {
                for entry in &mut view.store {
                    if entry.tag != 1 && entry.tag.wrapping_add(entry.base) == place {
                        *entry = EMPTY;
                    }
                }
            }
        }
        self.code[frame].take().unwrap_or_else(|| Box::new([Insn::UNKNOWN; PAGE as usize / 2]))
    }

    pub fn put_back(&mut self, frame: usize, code: Box<Code>) {
        if self.running == frame {
            self.code[frame] = Some(code);
            self.running = usize::MAX;
        }
    }

    /// Sanal adresin fiziksel karşılığı.
    fn translate(&mut self, address: u64, access: Access, view: View) -> Result<u64, Trap> {
        let Some(mut table) = self.root.filter(|_| view != View::Physical) else { return Ok(address) };
        let fault = access.page_fault(address);
        if (address as i64) << 25 >> 25 != address as i64 {
            return Err(fault);
        }
        for level in (0..3).rev() {
            let shift = 12 + 9 * level;
            let place = table + (address >> shift & 511) * 8;
            if !self.guard.allows(place, Access::Load, false) {
                return Err(access.denied(address));
            }
            let entry = self.slice(place, 8).ok_or(access.denied(address))?;
            let bits = u64::from_le_bytes(entry.try_into().unwrap_or_default());
            let [valid, read, write, execute, user] = [0, 1, 2, 3, 4].map(|bit| bits >> bit & 1 == 1);
            if !valid || write && !read || bits >> 54 != 0 {
                return Err(fault);
            }
            let target = (bits >> 10 & ((1 << 44) - 1)) << 12;
            if !read && !execute {
                if bits & 0xd0 != 0 {
                    return Err(fault);
                }
                table = target;
                continue;
            }
            let allowed = match access {
                Access::Fetch => execute,
                Access::Load => read || self.readable && execute,
                Access::Store => write,
            };
            let reachable = match view {
                View::User => user,
                View::Reaching => !user || access != Access::Fetch,
                _ => !user,
            };
            let inside = (1 << shift) - 1;
            if !allowed || !reachable || target & inside != 0 {
                return Err(fault);
            }
            // Erişildi ve yazıldı bitlerini donanım koyar.
            let seen = bits | 0x40 | if access == Access::Store { 0x80 } else { 0 };
            if seen != bits {
                self.write(place, &seen.to_le_bytes());
            }
            return Ok(target | address & inside);
        }
        Err(fault)
    }

    /// Adresin çevirisinde sırayla okunan sayfa tablosu girdileri: girdinin yeri ve değeri.
    pub fn walk(&mut self, address: u64) -> Vec<(u64, u64)> {
        let mut steps = Vec::new();
        let Some(mut table) = self.root else { return steps };
        for level in (0..3).rev() {
            let place = table + (address >> (12 + 9 * level) & 511) * 8;
            let Some(entry) = self.slice(place, 8) else { break };
            let bits = u64::from_le_bytes(entry.try_into().unwrap_or_default());
            steps.push((place, bits));
            // Geçersizse ya da son sayfaysa bitti.
            if bits & 1 == 0 || bits & 0xe != 0 {
                break;
            }
            table = (bits >> 10 & ((1 << 44) - 1)) << 12;
        }
        steps
    }

    /// Fiziksel adres, izinlere bakmadan ve hiçbir şeyi değiştirmeden.
    pub fn resolve(&mut self, address: u64, physical: bool) -> Option<u64> {
        if physical || self.root.is_none() {
            return Some(address);
        }
        let steps = self.walk(address);
        let (_, entry) = steps.last().filter(|(_, entry)| entry & 1 == 1 && entry & 0xe != 0)?;
        let inside = (1 << (12 + 9 * (3 - steps.len()))) - 1;
        Some((entry >> 10 & ((1 << 44) - 1)) << 12 & !inside | address & inside)
    }

    /// Adresi çevirir, ana bellekteyse sonraki erişimler için saklar. İkinci değer bellekteki yeridir.
    fn place(&mut self, address: u64, access: Access, view: View) -> Result<(u64, Option<usize>), Trap> {
        let physical = self.translate(address, access, view)?;
        if !self.guard.allows(physical, access, view == View::Physical) {
            return Err(access.denied(address));
        }
        let Some(at) = physical.checked_sub(RAM).filter(|at| *at < self.ram.len() as u64) else { return Ok((physical, None)) };
        let frame = (at / PAGE) as usize;
        self.touched[frame] |= 1 << access as u8;
        if access == Access::Store {
            self.forget(frame);
        }
        let tag = address & !(PAGE - 1);
        let entry = Entry { tag, base: (at & !(PAGE - 1)).wrapping_sub(tag) };
        self.lookaside[view as usize].of(access)[(address / PAGE) as usize % SLOTS] = entry;
        Ok((physical, Some(at as usize)))
    }

    /// Komutun bulunduğu sayfa.
    #[inline]
    pub fn frame(&mut self, address: u64, view: View) -> Result<usize, Trap> {
        let entry = self.lookaside[view as usize].fetch[(address / PAGE) as usize % SLOTS];
        if entry.tag == address & !(PAGE - 1) {
            return Ok((address.wrapping_add(entry.base) / PAGE) as usize);
        }
        match self.place(address, Access::Fetch, view)? {
            (_, Some(at)) => Ok(at / PAGE as usize),
            _ => Err(Access::Fetch.denied(address)),
        }
    }

    /// Sayfanın `at`'inci baytındaki 16 bit.
    pub fn half(&self, frame: usize, at: usize) -> u32 {
        let start = frame * PAGE as usize + at;
        u16::from_le_bytes([self.ram[start], self.ram[start + 1]]).into()
    }

    /// `at`'inci bayttan başlayan komut. Yarısı sonraki sayfadaysa boş.
    pub fn bits(&self, frame: usize, at: usize) -> Option<u32> {
        let low = self.half(frame, at);
        if is_short(low) {
            Some(low)
        } else if at + 4 <= PAGE as usize {
            Some(low | self.half(frame, at + 2) << 16)
        } else {
            None
        }
    }

    /// Aygıtların ertelenmiş işlerini yapar.
    pub fn settle(&mut self) {
        if self.devices.disk.kicked {
            let mut disk = std::mem::take(&mut self.devices.disk);
            disk.serve(self);
            self.devices.disk = disk;
        }
        self.devices.refresh();
    }

    #[inline(always)]
    pub fn load<const N: usize>(&mut self, address: u64) -> Result<u64, Trap> {
        let entry = self.lookaside[self.view as usize].load[(address / PAGE) as usize % SLOTS];
        // Hizasız adres de etikete uymaz, yavaş yola düşer.
        if address & (!(PAGE - 1) | (N as u64 - 1)) == entry.tag {
            let at = address.wrapping_add(entry.base) as usize;
            if let Some(bytes) = self.ram.get(at..at + N) {
                let mut whole = [0; 8];
                whole[..N].copy_from_slice(bytes);
                return Ok(u64::from_le_bytes(whole));
            }
        }
        self.load_slow::<N>(address)
    }

    #[inline(never)]
    fn load_slow<const N: usize>(&mut self, address: u64) -> Result<u64, Trap> {
        if !address.is_multiple_of(N as u64) {
            let mut whole = 0;
            for at in 0..N {
                let byte = self.load_slow::<1>(address.wrapping_add(at as u64)).map_err(|trap| Trap { value: address, ..trap })?;
                whole |= byte << (8 * at);
            }
            return Ok(whole);
        }
        match self.place(address, Access::Load, self.view)? {
            (_, Some(at)) => {
                let mut whole = [0; 8];
                whole[..N].copy_from_slice(&self.ram[at..at + N]);
                Ok(u64::from_le_bytes(whole))
            }
            (physical, None) => self.devices.read(physical, N).ok_or(Access::Load.denied(address)),
        }
    }

    #[inline(always)]
    pub fn store<const N: usize>(&mut self, address: u64, value: u64) -> Result<(), Trap> {
        let entry = self.lookaside[self.view as usize].store[(address / PAGE) as usize % SLOTS];
        if address & (!(PAGE - 1) | (N as u64 - 1)) == entry.tag {
            let at = address.wrapping_add(entry.base) as usize;
            if let Some(bytes) = self.ram.get_mut(at..at + N) {
                bytes.copy_from_slice(&value.to_le_bytes()[..N]);
                return Ok(());
            }
        }
        self.store_slow::<N>(address, value)
    }

    #[inline(never)]
    fn store_slow<const N: usize>(&mut self, address: u64, value: u64) -> Result<(), Trap> {
        if !address.is_multiple_of(N as u64) {
            // İkinci sayfaya yazılamayacaksa birinciye de yazılmamalı.
            let last = address.wrapping_add(N as u64 - 1);
            for end in [address, last] {
                self.place(end, Access::Store, self.view).map_err(|trap| Trap { value: address.max(trap.value & !(PAGE - 1)), ..trap })?;
            }
            for at in 0..N {
                self.store_slow::<1>(address.wrapping_add(at as u64), value >> (8 * at) & 255)?;
            }
            return Ok(());
        }
        match self.place(address, Access::Store, self.view)? {
            (_, Some(at)) => {
                self.ram[at..at + N].copy_from_slice(&value.to_le_bytes()[..N]);
                Ok(())
            }
            (physical, None) => {
                let done = self.devices.write(physical, N, value);
                // Aygıta yazmak kesme doğurabilir.
                self.leave = true;
                done.ok_or(Access::Store.denied(address))
            }
        }
    }

    /// `lr`: okur ve adresi ayırır.
    pub fn reserve<const N: usize>(&mut self, address: u64) -> Result<u64, Trap> {
        if !address.is_multiple_of(N as u64) {
            return Err(Access::Load.misaligned(address));
        }
        let (physical, place) = self.place(address, Access::Load, self.view)?;
        place.ok_or(Access::Load.denied(address))?;
        self.reservation = Some(physical);
        self.load::<N>(address)
    }

    /// `sc`: ayırma duruyorsa yazar.
    pub fn conditional<const N: usize>(&mut self, address: u64, value: u64) -> Result<bool, Trap> {
        if !address.is_multiple_of(N as u64) {
            return Err(Access::Store.misaligned(address));
        }
        let held = self.reservation.take();
        let (physical, place) = self.place(address, Access::Store, self.view)?;
        place.ok_or(Access::Store.denied(address))?;
        if held != Some(physical) {
            return Ok(false);
        }
        self.store::<N>(address, value)?;
        Ok(true)
    }

    /// Okuyup `change`'in verdiğini yazar, eskisini döndürür.
    pub fn swap<const N: usize>(&mut self, address: u64, change: impl FnOnce(u64) -> u64) -> Result<u64, Trap> {
        if !address.is_multiple_of(N as u64) {
            return Err(Access::Store.misaligned(address));
        }
        let (_, place) = self.place(address, Access::Store, self.view)?;
        let at = place.ok_or(Access::Store.denied(address))?;
        let mut whole = [0; 8];
        whole[..N].copy_from_slice(&self.ram[at..at + N]);
        let old = u64::from_le_bytes(whole);
        self.ram[at..at + N].copy_from_slice(&change(old).to_le_bytes()[..N]);
        Ok(old)
    }

    pub fn unreserve(&mut self) {
        self.reservation = None;
    }
}
