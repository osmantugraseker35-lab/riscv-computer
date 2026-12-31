//! 16550 seri port. Gönderim anında biter, gelenler kuyrukta bekler.

use std::collections::VecDeque;

#[derive(Default)]
pub struct Serial {
    input: VecDeque<u8>,
    output: Vec<u8>,
    enabled: u8,
    line: u8,
    modem: u8,
    scratch: u8,
    divisor: [u8; 2],
    fifo: bool,
    /// "Gönderim bitti" kesmesi bildirilmedi.
    sent: bool,
}

impl Serial {
    pub fn receive(&mut self, bytes: &[u8]) {
        self.input.extend(bytes);
    }

    /// Gönderilenleri alır.
    pub fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.output)
    }

    fn cause(&self) -> u8 {
        if self.enabled & 1 != 0 && !self.input.is_empty() {
            4
        } else if self.enabled & 2 != 0 && self.sent {
            2
        } else {
            1
        }
    }

    pub fn raised(&self) -> bool {
        self.cause() != 1
    }

    pub fn read(&mut self, offset: u64) -> u8 {
        let latched = self.line & 0x80 != 0;
        match offset {
            0 | 1 if latched => self.divisor[offset as usize],
            0 => self.input.pop_front().unwrap_or(0),
            1 => self.enabled,
            2 => {
                let cause = self.cause();
                if cause == 2 {
                    self.sent = false;
                }
                cause | if self.fifo { 0xc0 } else { 0 }
            }
            3 => self.line,
            4 => self.modem,
            5 => 0x60 | u8::from(!self.input.is_empty()),
            6 => 0xb0,
            7 => self.scratch,
            _ => 0,
        }
    }

    pub fn write(&mut self, offset: u64, value: u8) {
        let latched = self.line & 0x80 != 0;
        match offset {
            0 | 1 if latched => self.divisor[offset as usize] = value,
            // Geri besleme kipinde yazılan geri gelir, sürücü portu böyle tanır.
            0 if self.modem & 0x10 != 0 => self.input.push_back(value),
            0 => {
                self.output.push(value);
                self.sent = true;
            }
            1 => {
                self.sent |= value & 2 != 0 && self.enabled & 2 == 0;
                self.enabled = value & 15;
            }
            2 => {
                self.fifo = value & 1 != 0;
                if value & 2 != 0 {
                    self.input.clear();
                }
            }
            3 => self.line = value,
            4 => self.modem = value & 0x1f,
            7 => self.scratch = value,
            _ => {}
        }
    }
}
