//! Aygıt ağacı: işletim sistemine makinede ne olduğunu anlatan ikili tablo.

#[derive(Default)]
pub struct Tree {
    body: Vec<u8>,
    names: Vec<u8>,
}

/// 64 bitlik hücreler.
pub struct Wide<const N: usize>(pub [u64; N]);

/// Özelliğin değeri.
pub trait Value {
    fn bytes(&self) -> Vec<u8>;
}

impl Value for &str {
    fn bytes(&self) -> Vec<u8> {
        [self.as_bytes(), &[0]].concat()
    }
}

impl<const N: usize> Value for [&str; N] {
    fn bytes(&self) -> Vec<u8> {
        self.iter().flat_map(Value::bytes).collect()
    }
}

impl<const N: usize> Value for [u32; N] {
    fn bytes(&self) -> Vec<u8> {
        self.iter().flat_map(|cell| cell.to_be_bytes()).collect()
    }
}

impl<const N: usize> Value for Wide<N> {
    fn bytes(&self) -> Vec<u8> {
        self.0.iter().flat_map(|cell| cell.to_be_bytes()).collect()
    }
}

impl Value for &[u8] {
    fn bytes(&self) -> Vec<u8> {
        self.to_vec()
    }
}

impl Tree {
    fn cell(&mut self, value: u32) {
        self.body.extend(value.to_be_bytes());
    }

    fn align(&mut self) {
        self.body.resize(self.body.len().next_multiple_of(4), 0);
    }

    pub fn node(&mut self, name: &str, fill: impl FnOnce(&mut Self)) {
        self.cell(1);
        self.body.extend(name.bytes());
        self.body.push(0);
        self.align();
        fill(self);
        self.cell(2);
    }

    pub fn set(&mut self, name: &str, value: impl Value) -> &mut Self {
        let bytes = value.bytes();
        let label = [name.as_bytes(), &[0]].concat();
        let at = self.names.windows(label.len()).position(|part| part == label).unwrap_or_else(|| {
            self.names.extend(&label);
            self.names.len() - label.len()
        });
        self.cell(3);
        self.cell(bytes.len() as u32);
        self.cell(at as u32);
        self.body.extend(bytes);
        self.align();
        self
    }

    /// Değersiz özellik.
    pub fn mark(&mut self, name: &str) -> &mut Self {
        self.set(name, &[][..])
    }

    pub fn finish(mut self) -> Vec<u8> {
        const HEADER: usize = 40;
        // Boş bir "ayrılmış bellek" girdisi.
        const RESERVED: usize = 16;
        self.cell(9);
        let (body, names) = (HEADER + RESERVED, HEADER + RESERVED + self.body.len());
        let total = names + self.names.len();
        let header = [0xd00d_feed, total, body, names, HEADER, 17, 16, 0, self.names.len(), self.body.len()];
        let mut bytes: Vec<u8> = header.iter().flat_map(|field| (*field as u32).to_be_bytes()).collect();
        bytes.extend([0; RESERVED]);
        bytes.extend(self.body);
        bytes.extend(self.names);
        bytes
    }
}
