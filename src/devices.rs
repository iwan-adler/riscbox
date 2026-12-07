//! Memory-mapped devices: RAM, a 16550 UART, the PLIC interrupt controller and
//! the CLINT timer. Addresses follow QEMU's `virt` machine so stock Linux
//! drivers work unchanged.

use std::collections::VecDeque;

pub const RAM_BASE: u64 = 0x8000_0000;
pub const CLINT_BASE: u64 = 0x0200_0000;
pub const CLINT_SIZE: u64 = 0x1_0000;
pub const PLIC_BASE: u64 = 0x0c00_0000;
pub const PLIC_SIZE: u64 = 0x40_0000;
pub const UART_BASE: u64 = 0x1000_0000;
pub const UART_SIZE: u64 = 0x100;
pub const UART_IRQ: u32 = 10;

/// 16550-compatible UART. Output bytes are queued for the host to drain.
#[derive(Default)]
pub struct Uart {
    pub input: VecDeque<u8>,
    pub output: Vec<u8>,
    ier: u8,
    lcr: u8,
    mcr: u8,
    scr: u8,
    dll: u8,
    dlm: u8,
    thre_ip: bool,
}

impl Uart {
    pub fn read(&mut self, off: u64) -> u8 {
        let dlab = self.lcr & 0x80 != 0;
        match off {
            0 if dlab => self.dll,
            0 => self.input.pop_front().unwrap_or(0),
            1 if dlab => self.dlm,
            1 => self.ier,
            2 => {
                // IIR: highest priority pending interrupt
                if self.ier & 1 != 0 && !self.input.is_empty() {
                    0xc4
                } else if self.ier & 2 != 0 && self.thre_ip {
                    self.thre_ip = false; // reading IIR clears THRE
                    0xc2
                } else {
                    0xc1
                }
            }
            3 => self.lcr,
            4 => self.mcr,
            5 => 0x60 | (!self.input.is_empty()) as u8, // THR empty, transmitter empty, data ready
            6 => 0xb0,                                  // DCD, DSR, CTS
            7 => self.scr,
            _ => 0,
        }
    }

    pub fn write(&mut self, off: u64, v: u8) {
        let dlab = self.lcr & 0x80 != 0;
        match off {
            0 if dlab => self.dll = v,
            0 => {
                self.output.push(v);
                self.thre_ip = true; // transmission is instant
            }
            1 if dlab => self.dlm = v,
            1 => {
                if v & 2 != 0 && self.ier & 2 == 0 {
                    self.thre_ip = true;
                }
                self.ier = v & 0x0f;
            }
            3 => self.lcr = v,
            4 => self.mcr = v,
            7 => self.scr = v,
            _ => {}
        }
    }

    pub fn irq(&self) -> bool {
        (self.ier & 1 != 0 && !self.input.is_empty()) || (self.ier & 2 != 0 && self.thre_ip)
    }
}

/// Platform-Level Interrupt Controller with two contexts (hart 0 M-mode, hart 0 S-mode).
pub struct Plic {
    priority: [u32; 32],
    pending: u32,
    enable: [u32; 2],
    threshold: [u32; 2],
    claimed: u32,
}

impl Default for Plic {
    fn default() -> Self {
        Plic { priority: [0; 32], pending: 0, enable: [0; 2], threshold: [0; 2], claimed: 0 }
    }
}

impl Plic {
    pub fn set_level(&mut self, irq: u32, high: bool) {
        if high {
            self.pending |= 1 << irq;
        } else {
            self.pending &= !(1 << irq);
        }
    }

    fn best(&self, ctx: usize) -> u32 {
        let mut best = (0u32, 0u32);
        for irq in 1..32u32 {
            let bit = 1 << irq;
            if self.pending & bit != 0 && self.enable[ctx] & bit != 0 && self.claimed & bit == 0 {
                let p = self.priority[irq as usize];
                if p > self.threshold[ctx] && p > best.1 {
                    best = (irq, p);
                }
            }
        }
        best.0
    }

    /// Is an interrupt pending for the S-mode context?
    pub fn s_pending(&self) -> bool {
        self.best(1) != 0
    }

    pub fn read(&mut self, off: u64) -> u32 {
        match off {
            0..=0x7c => self.priority[(off / 4) as usize],
            0x1000 => self.pending,
            0x2000 => self.enable[0],
            0x2080 => self.enable[1],
            0x20_0000 => self.threshold[0],
            0x20_1000 => self.threshold[1],
            0x20_0004 | 0x20_1004 => {
                let ctx = if off == 0x20_0004 { 0 } else { 1 };
                let irq = self.best(ctx);
                if irq != 0 {
                    self.claimed |= 1 << irq;
                }
                irq
            }
            _ => 0,
        }
    }

    pub fn write(&mut self, off: u64, v: u32) {
        match off {
            0..=0x7c => self.priority[(off / 4) as usize] = v & 7,
            0x2000 => self.enable[0] = v,
            0x2080 => self.enable[1] = v,
            0x20_0000 => self.threshold[0] = v & 7,
            0x20_1000 => self.threshold[1] = v & 7,
            0x20_0004 | 0x20_1004 => {
                if v < 32 {
                    self.claimed &= !(1 << v);
                }
            }
            _ => {}
        }
    }
}
