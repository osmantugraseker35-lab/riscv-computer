//! ELF64 dosyasını belleğe yerleştirir.

use crate::bellek::Memory;

pub struct Image<'a> {
    bytes: &'a [u8],
    pub entry: u64,
}

fn number<const N: usize>(bytes: &[u8], at: usize) -> Option<u64> {
    let mut whole = [0; 8];
    whole[..N].copy_from_slice(bytes.get(at..at.checked_add(N)?)?);
    Some(u64::from_le_bytes(whole))
}

impl<'a> Image<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, String> {
        // 64 bit, küçük uçlu, RISC-V.
        if !bytes.starts_with(b"\x7fELF\x02\x01") || number::<2>(bytes, 18) != Some(243) {
            return Err("64 bitlik RISC-V ELF dosyası değil".into());
        }
        Ok(Self { bytes, entry: number::<8>(bytes, 24).ok_or("dosya yarım")? })
    }

    fn table(&self, at: usize, size: usize, count: usize) -> impl Iterator<Item = &'a [u8]> {
        let start = number::<8>(self.bytes, at).unwrap_or(0) as usize;
        let size = number::<2>(self.bytes, size).unwrap_or(0) as usize;
        let count = number::<2>(self.bytes, count).unwrap_or(0) as usize;
        let bytes = self.bytes;
        (0..count).map_while(move |index| bytes.get(start.checked_add(index * size)?..)?.get(..size))
    }

    /// Yüklenecek parçaları fiziksel adreslerine yazar.
    pub fn load(&self, memory: &mut Memory) -> Result<(), String> {
        for header in self.table(32, 54, 56) {
            let field = |at| number::<8>(header, at).unwrap_or(0);
            if number::<4>(header, 0) != Some(1) {
                continue;
            }
            let (offset, address, stored, size) = (field(8) as usize, field(24), field(32) as usize, field(40) as usize);
            let content = offset.checked_add(stored).and_then(|end| self.bytes.get(offset..end)).ok_or("dosya yarım")?;
            let place = memory.slice(address, size.max(stored)).ok_or(format!("{address:#x} adresi belleğe sığmıyor"))?;
            place.fill(0);
            memory.write(address, content);
        }
        Ok(())
    }

    /// Adın gösterdiği adres.
    pub fn symbol(&self, name: &str) -> Option<u64> {
        let sections: Vec<_> = self.table(40, 58, 60).collect();
        let content = |header: &[u8]| {
            let (at, size) = (number::<8>(header, 24)? as usize, number::<8>(header, 32)? as usize);
            self.bytes.get(at..at.checked_add(size)?)
        };
        let table = sections.iter().find(|header| number::<4>(header, 4) == Some(2))?;
        let names = content(sections.get(number::<4>(table, 40)? as usize)?)?;
        let entry = content(table)?.as_chunks::<24>().0.iter().find(|entry| {
            let from = number::<4>(&entry[..], 0).and_then(|at| names.get(at as usize..));
            from.is_some_and(|text| text.strip_prefix(name.as_bytes()).is_some_and(|rest| rest.first() == Some(&0)))
        })?;
        number::<8>(&entry[..], 8)
    }
}
