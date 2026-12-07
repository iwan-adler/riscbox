//! The RV64GC hart: integer, multiply/divide, atomics, single and double
//! precision floating point, compressed instructions, Sv39 virtual memory,
//! supervisor-mode traps and interrupts.
//!
//! Machine mode is not emulated instruction-by-instruction. Like a firmware
//! would, the emulator itself answers SBI calls (`ecall` from S-mode), which
//! is how Linux asks for timers, console output and shutdown.

use crate::devices::*;

pub const PAGE: u64 = 4096;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    User = 0,
    Supervisor = 1,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    Fetch,
    Load,
    Store,
}

/// A synchronous exception: (cause, tval).
#[derive(Debug, Clone, Copy)]
pub struct Trap(pub u64, pub u64);

pub mod cause {
    pub const INST_ACCESS: u64 = 1;
    pub const ILLEGAL: u64 = 2;
    pub const BREAKPOINT: u64 = 3;
    pub const LOAD_ACCESS: u64 = 5;
    pub const STORE_ACCESS: u64 = 7;
    pub const ECALL_U: u64 = 8;
    pub const ECALL_S: u64 = 9;
    pub const INST_PAGE: u64 = 12;
    pub const LOAD_PAGE: u64 = 13;
    pub const STORE_PAGE: u64 = 15;
}

// sstatus bits
const SIE: u64 = 1 << 1;
const SPIE: u64 = 1 << 5;
const SPP: u64 = 1 << 8;
const FS: u64 = 3 << 13;
const SUM: u64 = 1 << 18;
const MXR: u64 = 1 << 19;
const SSTATUS_MASK: u64 = SIE | SPIE | SPP | FS | SUM | MXR;
// interrupt bits
pub const SSIP: u64 = 1 << 1;
pub const STIP: u64 = 1 << 5;
pub const SEIP: u64 = 1 << 9;

const TLB_SIZE: usize = 512;

#[derive(Clone, Copy, Default)]
struct TlbEntry {
    tag: u64, // vpn + 1 (0 = invalid)
    ppage: u64,
    flags: u8, // PTE R/W/X/U/A/D bits
}

pub struct Cpu {
    pub x: [u64; 32],
    pub f: [u64; 32],
    pub pc: u64,
    pub mode: Mode,
    pub status: u64,
    pub sie: u64,
    pub sip: u64,
    pub stvec: u64,
    pub sscratch: u64,
    pub sepc: u64,
    pub scause: u64,
    pub stval: u64,
    pub satp: u64,
    pub scounteren: u64,
    pub senvcfg: u64,
    pub fcsr: u32,
    pub instret: u64,
    pub mtime: u64,
    pub stimecmp: u64,
    reservation: Option<u64>,
    tlb: Vec<[TlbEntry; 3]>,
    pub ram: Vec<u8>,
    pub uart: Uart,
    pub plic: Plic,
    pub halted: Option<u64>, // shutdown / reset requested
    pub wfi: bool,
}

#[inline]
fn sext(v: u64, bits: u32) -> u64 {
    let s = 64 - bits;
    (((v << s) as i64) >> s) as u64
}

const CANON_F32: u32 = 0x7fc0_0000;

// fflags bits
const NX: u32 = 1;
const UF: u32 = 2;
const OF: u32 = 4;
const DZ: u32 = 8;
const NV: u32 = 16;

fn snan32(v: f32) -> bool {
    v.is_nan() && v.to_bits() & (1 << 22) == 0
}
fn snan64(v: f64) -> bool {
    v.is_nan() && v.to_bits() & (1 << 51) == 0
}

/// Exception flags shared by all arithmetic: invalid, overflow, underflow.
fn common_flags(r: f64, inputs_nan: bool, any_snan: bool, inputs_finite: bool, inexact: bool, tiny: bool) -> u32 {
    let mut f = 0;
    if any_snan || (r.is_nan() && !inputs_nan) {
        f |= NV;
    }
    if r.is_infinite() && inputs_finite {
        f |= OF | NX;
    }
    if inexact && r.is_finite() {
        f |= NX;
        if tiny {
            f |= UF;
        }
    }
    f
}

/// Single precision op computed through f64, where add/sub/mul are exact,
/// so inexactness is just "did rounding to f32 change the value".
fn arith32(op: u32, x: f32, y: f32) -> (f32, u32) {
    let (a, b) = (x as f64, y as f64);
    let unary = op == 0x0b;
    let (r, exact) = match op {
        0x00 => (x + y, a + b),
        0x01 => (x - y, a - b),
        0x02 => (x * y, a * b),
        0x03 => (x / y, a / b),
        _ => (x.sqrt(), a.sqrt()),
    };
    let inputs_nan = x.is_nan() || (!unary && y.is_nan());
    let any_snan = snan32(x) || (!unary && snan32(y));
    let mut flags = common_flags(r as f64, inputs_nan, any_snan, x.is_finite() && (unary || y.is_finite()), (r as f64) != exact, (r != 0.0 && r.abs() < f32::MIN_POSITIVE) || (r == 0.0 && exact != 0.0));
    if op == 0x03 && y == 0.0 && x.is_finite() && x != 0.0 {
        flags |= DZ;
    }
    if unary && x < 0.0 {
        flags |= NV;
    }
    (r, flags)
}

/// Double precision: inexactness from error-free transformations (TwoSum,
/// and fused multiply-add residuals for mul/div/sqrt).
fn arith64(op: u32, x: f64, y: f64, _xb: u64, _yb: u64) -> (f64, u32) {
    let unary = op == 0x0b;
    let r = match op {
        0x00 => x + y,
        0x01 => x - y,
        0x02 => x * y,
        0x03 => x / y,
        _ => x.sqrt(),
    };
    let inexact = r.is_finite()
        && match op {
            0x00 | 0x01 => {
                let y2 = if op == 0 { y } else { -y };
                let bb = r - x;
                let err = (x - (r - bb)) + (y2 - bb); // TwoSum
                err != 0.0
            }
            0x02 => x.mul_add(y, -r) != 0.0 || (r != 0.0 && r.abs() < f64::MIN_POSITIVE),
            0x03 => y != 0.0 && (-r).mul_add(y, x) != 0.0,
            _ => x >= 0.0 && (-r).mul_add(r, x) != 0.0,
        };
    let inputs_nan = x.is_nan() || (!unary && y.is_nan());
    let any_snan = snan64(x) || (!unary && snan64(y));
    let mut flags = common_flags(r, inputs_nan, any_snan, x.is_finite() && (unary || y.is_finite()), inexact, r != 0.0 && r.abs() < f64::MIN_POSITIVE);
    if op == 0x03 && y == 0.0 && x.is_finite() && x != 0.0 {
        flags |= DZ;
    }
    if unary && x < 0.0 {
        flags |= NV;
    }
    (r, flags)
}
const CANON_F64: u64 = 0x7ff8_0000_0000_0000;

impl Cpu {
    pub fn new(ram_size: usize) -> Cpu {
        Cpu {
            x: [0; 32],
            f: [0; 32],
            pc: RAM_BASE,
            mode: Mode::Supervisor,
            status: 0,
            sie: 0,
            sip: 0,
            stvec: 0,
            sscratch: 0,
            sepc: 0,
            scause: 0,
            stval: 0,
            satp: 0,
            scounteren: 0,
            senvcfg: 0,
            fcsr: 0,
            instret: 0,
            mtime: 0,
            stimecmp: u64::MAX,
            reservation: None,
            tlb: vec![[TlbEntry::default(); 3]; TLB_SIZE],
            ram: vec![0; ram_size],
            uart: Uart::default(),
            plic: Plic::default(),
            halted: None,
            wfi: false,
        }
    }

    // ------------------------------------------------------------ physical bus

    fn phys_read(&mut self, pa: u64, size: u32) -> Option<u64> {
        if pa >= RAM_BASE {
            let o = (pa - RAM_BASE) as usize;
            if o + size as usize <= self.ram.len() {
                let r = &self.ram[o..o + size as usize];
                return Some(match size {
                    1 => r[0] as u64,
                    2 => u16::from_le_bytes([r[0], r[1]]) as u64,
                    4 => u32::from_le_bytes(r.try_into().unwrap()) as u64,
                    _ => u64::from_le_bytes(r.try_into().unwrap()),
                });
            }
            return None;
        }
        if (UART_BASE..UART_BASE + UART_SIZE).contains(&pa) {
            let v = self.uart.read(pa - UART_BASE) as u64;
            self.update_irqs();
            return Some(v);
        }
        if (PLIC_BASE..PLIC_BASE + PLIC_SIZE).contains(&pa) {
            let v = self.plic.read(pa - PLIC_BASE) as u64;
            self.update_irqs();
            return Some(v);
        }
        if (CLINT_BASE..CLINT_BASE + CLINT_SIZE).contains(&pa) {
            return Some(match pa - CLINT_BASE {
                0xbff8 => self.mtime,
                0xbffc => self.mtime >> 32,
                _ => 0,
            });
        }
        None
    }

    fn phys_write(&mut self, pa: u64, size: u32, v: u64) -> bool {
        if pa >= RAM_BASE {
            let o = (pa - RAM_BASE) as usize;
            if o + size as usize <= self.ram.len() {
                self.ram[o..o + size as usize].copy_from_slice(&v.to_le_bytes()[..size as usize]);
                return true;
            }
            return false;
        }
        if (UART_BASE..UART_BASE + UART_SIZE).contains(&pa) {
            self.uart.write(pa - UART_BASE, v as u8);
            self.update_irqs();
            return true;
        }
        if (PLIC_BASE..PLIC_BASE + PLIC_SIZE).contains(&pa) {
            self.plic.write(pa - PLIC_BASE, v as u32);
            self.update_irqs();
            return true;
        }
        (CLINT_BASE..CLINT_BASE + CLINT_SIZE).contains(&pa)
    }

    pub fn update_irqs(&mut self) {
        self.plic.set_level(UART_IRQ, self.uart.irq());
        if self.plic.s_pending() {
            self.sip |= SEIP;
        } else {
            self.sip &= !SEIP;
        }
    }

    // ------------------------------------------------------------ Sv39 MMU

    pub fn flush_tlb(&mut self) {
        for e in self.tlb.iter_mut() {
            *e = [TlbEntry::default(); 3];
        }
    }

    fn page_fault(acc: Access, va: u64) -> Trap {
        Trap(
            match acc {
                Access::Fetch => cause::INST_PAGE,
                Access::Load => cause::LOAD_PAGE,
                Access::Store => cause::STORE_PAGE,
            },
            va,
        )
    }

    /// Translate a virtual address. Permission bits are re-checked on every
    /// TLB hit, so entries stay valid across privilege and SUM/MXR changes.
    #[inline]
    pub fn translate(&mut self, va: u64, acc: Access) -> Result<u64, Trap> {
        if self.satp >> 60 != 8 {
            return Ok(va);
        }
        let vpn = va >> 12;
        let slot = (vpn as usize) & (TLB_SIZE - 1);
        let ai = acc as usize;
        let e = self.tlb[slot][ai];
        if e.tag == vpn + 1 && self.perm_ok(e.flags, acc) {
            return Ok(e.ppage | (va & 0xfff));
        }
        self.walk(va, acc)
    }

    #[inline]
    fn perm_ok(&self, flags: u8, acc: Access) -> bool {
        let (r, w, x, u, d) = (flags & 2 != 0, flags & 4 != 0, flags & 8 != 0, flags & 16 != 0, flags & 128 != 0);
        let user_ok = match self.mode {
            Mode::User => u,
            Mode::Supervisor => !u || (acc != Access::Fetch && self.status & SUM != 0),
        };
        user_ok
            && match acc {
                Access::Fetch => x,
                Access::Load => r || (x && self.status & MXR != 0),
                Access::Store => w && d,
            }
    }

    fn walk(&mut self, va: u64, acc: Access) -> Result<u64, Trap> {
        // the upper bits must be a sign extension of bit 38
        if sext(va, 39) != va {
            return Err(Self::page_fault(acc, va));
        }
        let mut table = (self.satp & ((1 << 44) - 1)) * PAGE;
        for level in (0..3).rev() {
            let idx = (va >> (12 + 9 * level)) & 0x1ff;
            let pte_addr = table + idx * 8;
            let pte = self.phys_read(pte_addr, 8).ok_or(Trap(cause::LOAD_ACCESS, va))?;
            let (v, r, w, x) = (pte & 1, pte >> 1 & 1, pte >> 2 & 1, pte >> 3 & 1);
            if v == 0 || (r == 0 && w == 1) {
                return Err(Self::page_fault(acc, va));
            }
            let ppn = (pte >> 10) & ((1 << 44) - 1);
            if r == 0 && x == 0 {
                table = ppn * PAGE; // pointer to next level
                continue;
            }
            // leaf: superpages must be aligned
            if level > 0 && ppn & ((1 << (9 * level)) - 1) != 0 {
                return Err(Self::page_fault(acc, va));
            }
            let mut flags = (pte & 0xff) as u8;
            if !self.perm_ok(flags | 128, acc) {
                return Err(Self::page_fault(acc, va));
            }
            // hardware-managed accessed/dirty bits
            let mut new = pte | 0x40;
            if acc == Access::Store {
                new |= 0x80;
            }
            if new != pte {
                self.phys_write(pte_addr, 8, new);
            }
            flags = (new & 0xff) as u8;
            let off_mask = (1u64 << (12 + 9 * level)) - 1;
            let pa = (ppn * PAGE & !off_mask) | (va & off_mask);
            let vpn = va >> 12;
            let slot = (vpn as usize) & (TLB_SIZE - 1);
            self.tlb[slot][acc as usize] = TlbEntry { tag: vpn + 1, ppage: pa & !0xfff, flags };
            return Ok(pa);
        }
        Err(Self::page_fault(acc, va))
    }

    // ------------------------------------------------------------ virtual memory access

    #[inline]
    pub fn load(&mut self, va: u64, size: u32) -> Result<u64, Trap> {
        if (va & 0xfff) + size as u64 > PAGE {
            // crosses a page: assemble byte by byte
            let mut v = 0u64;
            for i in 0..size as u64 {
                v |= self.load(va + i, 1)? << (8 * i);
            }
            return Ok(v);
        }
        let pa = self.translate(va, Access::Load)?;
        self.phys_read(pa, size).ok_or(Trap(cause::LOAD_ACCESS, va))
    }

    #[inline]
    pub fn store(&mut self, va: u64, size: u32, v: u64) -> Result<(), Trap> {
        if (va & 0xfff) + size as u64 > PAGE {
            for i in 0..size as u64 {
                self.store(va + i, 1, v >> (8 * i))?;
            }
            return Ok(());
        }
        let pa = self.translate(va, Access::Store)?;
        if self.reservation.is_some_and(|r| r >> 3 == pa >> 3) {
            self.reservation = None;
        }
        if self.phys_write(pa, size, v) {
            Ok(())
        } else {
            Err(Trap(cause::STORE_ACCESS, va))
        }
    }

    #[inline]
    fn fetch16(&mut self, va: u64) -> Result<u32, Trap> {
        let pa = self.translate(va, Access::Fetch)?;
        if pa >= RAM_BASE {
            let o = (pa - RAM_BASE) as usize;
            if o + 2 <= self.ram.len() {
                return Ok(u16::from_le_bytes([self.ram[o], self.ram[o + 1]]) as u32);
            }
        }
        Err(Trap(cause::INST_ACCESS, va))
    }

    // ------------------------------------------------------------ traps

    pub fn take_trap(&mut self, cause: u64, tval: u64, interrupt: bool) {
        self.sepc = self.pc;
        self.scause = cause | if interrupt { 1 << 63 } else { 0 };
        self.stval = tval;
        let spie = if self.status & SIE != 0 { SPIE } else { 0 };
        let spp = if self.mode == Mode::Supervisor { SPP } else { 0 };
        self.status = (self.status & !(SIE | SPIE | SPP)) | spie | spp;
        self.mode = Mode::Supervisor;
        let base = self.stvec & !3;
        self.pc = if interrupt && self.stvec & 1 == 1 { base + 4 * cause } else { base };
    }

    /// Deliver the highest priority enabled interrupt, if any.
    pub fn check_interrupts(&mut self) -> bool {
        if self.mtime >= self.stimecmp {
            self.sip |= STIP;
        }
        let pending = self.sip & self.sie;
        if pending == 0 {
            return false;
        }
        self.wfi = false;
        if self.mode == Mode::Supervisor && self.status & SIE == 0 {
            return false;
        }
        for bit in [9u64, 1, 5] {
            if pending & (1 << bit) != 0 {
                self.take_trap(bit, 0, true);
                return true;
            }
        }
        false
    }

    // ------------------------------------------------------------ CSRs

    fn csr_read(&mut self, n: u32) -> Result<u64, ()> {
        Ok(match n {
            0x001 => (self.fcsr & 0x1f) as u64,
            0x002 => (self.fcsr >> 5) as u64,
            0x003 => self.fcsr as u64,
            0x100 => {
                let s = self.status & SSTATUS_MASK | (2 << 32); // UXL = 64-bit
                if s & FS == FS {
                    s | 1 << 63
                } else {
                    s
                }
            }
            0x104 => self.sie,
            0x105 => self.stvec,
            0x106 => self.scounteren,
            0x10a => self.senvcfg,
            0x140 => self.sscratch,
            0x141 => self.sepc,
            0x142 => self.scause,
            0x143 => self.stval,
            0x144 => self.sip,
            0x180 => self.satp,
            0xc00 | 0xc02 => self.instret,
            0xc01 => self.mtime,
            _ => return Err(()),
        })
    }

    fn csr_write(&mut self, n: u32, v: u64) -> Result<(), ()> {
        match n {
            0x001 => {
                self.fcsr = (self.fcsr & !0x1f) | (v as u32 & 0x1f);
                self.status |= FS;
            }
            0x002 => {
                self.fcsr = (self.fcsr & 0x1f) | ((v as u32 & 7) << 5);
                self.status |= FS;
            }
            0x003 => {
                self.fcsr = v as u32 & 0xff;
                self.status |= FS;
            }
            0x100 => self.status = (self.status & !SSTATUS_MASK) | (v & SSTATUS_MASK),
            0x104 => self.sie = v & (SSIP | STIP | SEIP),
            0x105 => self.stvec = v,
            0x106 => self.scounteren = v,
            0x10a => self.senvcfg = v,
            0x140 => self.sscratch = v,
            0x141 => self.sepc = v & !1,
            0x142 => self.scause = v,
            0x143 => self.stval = v,
            0x144 => self.sip = (self.sip & !SSIP) | (v & SSIP),
            0x180 => {
                let mode = v >> 60;
                if mode == 0 || mode == 8 {
                    self.satp = v;
                    self.flush_tlb();
                }
            }
            0xc00..=0xc02 => return Err(()),
            _ => return Err(()),
        }
        Ok(())
    }

    // ------------------------------------------------------------ SBI (the firmware we pretend to be)

    fn sbi_call(&mut self) {
        let (eid, fid) = (self.x[17], self.x[16]);
        let a0 = self.x[10];
        let (mut err, mut val) = (0i64, 0u64);
        const NOT_SUPPORTED: i64 = -2;
        match eid {
            0x00 | 0x54494d45 => {
                // legacy set_timer / TIME extension
                self.stimecmp = a0;
                self.sip &= !STIP;
            }
            0x01 => self.uart.output.push(a0 as u8), // legacy console_putchar
            0x02 => {
                err = self.uart.input.pop_front().map_or(-1, |c| c as i64); // legacy console_getchar
                self.x[10] = err as u64;
                return;
            }
            0x08 => self.halted = Some(0), // legacy shutdown
            0x10 => match fid {
                0 => val = 1 << 24, // SBI spec v1.0
                1 => val = 0x7262, // implementation id
                2 => val = 1,
                3 => val = matches!(a0, 0x54494d45 | 0x735049 | 0x52464e43 | 0x48534d | 0x53525354 | 0x4442434e) as u64,
                _ => val = 0,
            },
            0x735049 => {
                // IPI: single hart, so a self-IPI is a supervisor software interrupt
                self.sip |= SSIP;
            }
            0x52464e43 => self.flush_tlb(), // remote fences: just flush our TLB
            0x48534d => match fid {
                2 => val = 0, // hart_get_status: started
                _ => err = NOT_SUPPORTED,
            },
            0x53525354 => self.halted = Some(a0), // system reset
            0x4442434e => match fid {
                0 => {
                    // console_write(num_bytes, base_lo, base_hi): physical address
                    for i in 0..a0 {
                        if let Some(b) = self.phys_read(self.x[11] + i, 1) {
                            self.uart.output.push(b as u8);
                        }
                    }
                    val = a0;
                }
                2 => self.uart.output.push(a0 as u8),
                _ => err = NOT_SUPPORTED,
            },
            _ => err = NOT_SUPPORTED,
        }
        self.x[10] = err as u64;
        self.x[11] = val;
    }

    // ------------------------------------------------------------ execution

    /// Execute one instruction (or take one pending interrupt).
    #[inline]
    pub fn step(&mut self) {
        self.instret += 1;
        if self.instret & 0xff == 0 && self.check_interrupts() {
            return;
        }
        if let Err(Trap(c, tval)) = self.exec_one() {
            self.take_trap(c, tval, false);
        }
    }

    fn exec_one(&mut self) -> Result<(), Trap> {
        let pc = self.pc;
        let pa = self.translate(pc, Access::Fetch)?;
        // fast path: the whole 32-bit word is inside this page and in RAM
        if pc & 0xfff <= 0xffc && pa >= RAM_BASE {
            let o = (pa - RAM_BASE) as usize;
            if o + 4 <= self.ram.len() {
                let w = u32::from_le_bytes(self.ram[o..o + 4].try_into().unwrap());
                return if w & 3 != 3 { self.exec_c(w as u16) } else { self.exec(w, 4) };
            }
        }
        let lo = self.fetch16(pc)?;
        if lo & 3 != 3 {
            self.exec_c(lo as u16)
        } else {
            let hi = self.fetch16(pc + 2)?;
            self.exec(lo | (hi << 16), 4)
        }
    }

    #[inline]
    fn exec_c(&mut self, c: u16) -> Result<(), Trap> {
        let inst = crate::rvc::expand(c);
        if inst == 0 {
            return Err(Trap(cause::ILLEGAL, c as u64));
        }
        self.exec(inst, 2)
    }

    #[inline]
    fn wr(&mut self, rd: usize, v: u64) {
        if rd != 0 {
            self.x[rd] = v;
        }
    }

    fn fs_check(&mut self, inst: u32) -> Result<(), Trap> {
        if self.status & FS == 0 {
            return Err(Trap(cause::ILLEGAL, inst as u64));
        }
        Ok(())
    }

    #[inline]
    fn set_f32(&mut self, rd: usize, v: f32) {
        let b = if v.is_nan() { CANON_F32 } else { v.to_bits() };
        self.f[rd] = 0xffff_ffff_0000_0000 | b as u64; // NaN-boxed
        self.status |= FS;
    }
    #[inline]
    fn set_f64(&mut self, rd: usize, v: f64) {
        self.f[rd] = if v.is_nan() { CANON_F64 } else { v.to_bits() };
        self.status |= FS;
    }
    #[inline]
    fn get_f32(&self, r: usize) -> f32 {
        let v = self.f[r];
        if v >> 32 != 0xffff_ffff {
            f32::from_bits(CANON_F32) // improperly boxed values read as NaN
        } else {
            f32::from_bits(v as u32)
        }
    }
    #[inline]
    fn get_f64(&self, r: usize) -> f64 {
        f64::from_bits(self.f[r])
    }
    fn fflag(&mut self, flags: u32) {
        self.fcsr |= flags;
    }

    fn exec(&mut self, inst: u32, len: u64) -> Result<(), Trap> {
        let opcode = inst & 0x7f;
        let rd = ((inst >> 7) & 31) as usize;
        let rs1 = ((inst >> 15) & 31) as usize;
        let rs2 = ((inst >> 20) & 31) as usize;
        let f3 = (inst >> 12) & 7;
        let f7 = inst >> 25;
        let imm_i = sext((inst >> 20) as u64, 12);
        let imm_s = sext((((inst >> 25) << 5) | ((inst >> 7) & 31)) as u64, 12);
        let (a, b) = (self.x[rs1], self.x[rs2]);
        let mut next = self.pc.wrapping_add(len);
        let illegal = Trap(cause::ILLEGAL, inst as u64);

        match opcode {
            0x37 => self.wr(rd, sext((inst & 0xffff_f000) as u64, 32)), // LUI
            0x17 => self.wr(rd, self.pc.wrapping_add(sext((inst & 0xffff_f000) as u64, 32))), // AUIPC
            0x6f => {
                // JAL
                let imm = ((inst >> 31) << 20) | (((inst >> 12) & 0xff) << 12) | (((inst >> 20) & 1) << 11) | (((inst >> 21) & 0x3ff) << 1);
                self.wr(rd, next);
                next = self.pc.wrapping_add(sext(imm as u64, 21));
            }
            0x67 => {
                // JALR
                let t = a.wrapping_add(imm_i) & !1;
                self.wr(rd, next);
                next = t;
            }
            0x63 => {
                let imm = ((inst >> 31) << 12) | (((inst >> 7) & 1) << 11) | (((inst >> 25) & 0x3f) << 5) | (((inst >> 8) & 0xf) << 1);
                let take = match f3 {
                    0 => a == b,
                    1 => a != b,
                    4 => (a as i64) < (b as i64),
                    5 => (a as i64) >= (b as i64),
                    6 => a < b,
                    7 => a >= b,
                    _ => return Err(illegal),
                };
                if take {
                    next = self.pc.wrapping_add(sext(imm as u64, 13));
                }
            }
            0x03 => {
                let addr = a.wrapping_add(imm_i);
                let v = match f3 {
                    0 => sext(self.load(addr, 1)?, 8),
                    1 => sext(self.load(addr, 2)?, 16),
                    2 => sext(self.load(addr, 4)?, 32),
                    3 => self.load(addr, 8)?,
                    4 => self.load(addr, 1)?,
                    5 => self.load(addr, 2)?,
                    6 => self.load(addr, 4)?,
                    _ => return Err(illegal),
                };
                self.wr(rd, v);
            }
            0x23 => {
                let addr = a.wrapping_add(imm_s);
                match f3 {
                    0 => self.store(addr, 1, b)?,
                    1 => self.store(addr, 2, b)?,
                    2 => self.store(addr, 4, b)?,
                    3 => self.store(addr, 8, b)?,
                    _ => return Err(illegal),
                }
            }
            0x13 => {
                let sh = (inst >> 20) & 0x3f;
                let v = match f3 {
                    0 => a.wrapping_add(imm_i),
                    1 if inst >> 26 == 0 => a << sh,
                    2 => ((a as i64) < (imm_i as i64)) as u64,
                    3 => (a < imm_i) as u64,
                    4 => a ^ imm_i,
                    5 if inst >> 26 == 0 => a >> sh,
                    5 if inst >> 26 == 0x10 => ((a as i64) >> sh) as u64,
                    6 => a | imm_i,
                    7 => a & imm_i,
                    _ => return Err(illegal),
                };
                self.wr(rd, v);
            }
            0x1b => {
                let sh = (inst >> 20) & 0x1f;
                let v = match (f3, f7) {
                    (0, _) => sext(a.wrapping_add(imm_i) & 0xffff_ffff, 32),
                    (1, 0) => sext((a << sh) & 0xffff_ffff, 32),
                    (5, 0) => sext(((a as u32) >> sh) as u64, 32),
                    (5, 0x20) => ((a as i32) >> sh) as i64 as u64,
                    _ => return Err(illegal),
                };
                self.wr(rd, v);
            }
            0x33 => {
                let v = match (f7, f3) {
                    (0, 0) => a.wrapping_add(b),
                    (0x20, 0) => a.wrapping_sub(b),
                    (0, 1) => a << (b & 63),
                    (0, 2) => ((a as i64) < (b as i64)) as u64,
                    (0, 3) => (a < b) as u64,
                    (0, 4) => a ^ b,
                    (0, 5) => a >> (b & 63),
                    (0x20, 5) => ((a as i64) >> (b & 63)) as u64,
                    (0, 6) => a | b,
                    (0, 7) => a & b,
                    (1, 0) => a.wrapping_mul(b),
                    (1, 1) => ((a as i64 as i128 * b as i64 as i128) >> 64) as u64,
                    (1, 2) => ((a as i64 as i128 * b as u128 as i128) >> 64) as u64,
                    (1, 3) => ((a as u128 * b as u128) >> 64) as u64,
                    (1, 4) => {
                        if b == 0 {
                            u64::MAX
                        } else if a as i64 == i64::MIN && b as i64 == -1 {
                            a
                        } else {
                            ((a as i64) / (b as i64)) as u64
                        }
                    }
                    (1, 5) => a.checked_div(b).unwrap_or(u64::MAX),
                    (1, 6) => {
                        if b == 0 {
                            a
                        } else if a as i64 == i64::MIN && b as i64 == -1 {
                            0
                        } else {
                            ((a as i64) % (b as i64)) as u64
                        }
                    }
                    (1, 7) => if b == 0 { a } else { a % b },
                    _ => return Err(illegal),
                };
                self.wr(rd, v);
            }
            0x3b => {
                let (aw, bw) = (a as u32, b as u32);
                let v: u32 = match (f7, f3) {
                    (0, 0) => aw.wrapping_add(bw),
                    (0x20, 0) => aw.wrapping_sub(bw),
                    (0, 1) => aw << (bw & 31),
                    (0, 5) => aw >> (bw & 31),
                    (0x20, 5) => ((aw as i32) >> (bw & 31)) as u32,
                    (1, 0) => aw.wrapping_mul(bw),
                    (1, 4) => {
                        if bw == 0 {
                            u32::MAX
                        } else if aw as i32 == i32::MIN && bw as i32 == -1 {
                            aw
                        } else {
                            ((aw as i32) / (bw as i32)) as u32
                        }
                    }
                    (1, 5) => aw.checked_div(bw).unwrap_or(u32::MAX),
                    (1, 6) => {
                        if bw == 0 {
                            aw
                        } else if aw as i32 == i32::MIN && bw as i32 == -1 {
                            0
                        } else {
                            ((aw as i32) % (bw as i32)) as u32
                        }
                    }
                    (1, 7) => if bw == 0 { aw } else { aw % bw },
                    _ => return Err(illegal),
                };
                self.wr(rd, v as i32 as i64 as u64);
            }
            0x0f => {
                // FENCE / FENCE.I: single in-order hart, nothing to do
            }
            0x2f => self.amo(inst, rd, a, b, f3)?,
            0x73 => return self.system(inst, rd, rs1, f3, a, len),
            0x07 | 0x27 | 0x43 | 0x47 | 0x4b | 0x4f | 0x53 => {
                self.fs_check(inst)?;
                self.fp(inst, opcode, rd, rs1, rs2, f3, f7, a, imm_i, imm_s)?;
            }
            _ => return Err(illegal),
        }
        self.pc = next;
        Ok(())
    }

    fn amo(&mut self, inst: u32, rd: usize, a: u64, b: u64, f3: u32) -> Result<(), Trap> {
        let size = match f3 {
            2 => 4,
            3 => 8,
            _ => return Err(Trap(cause::ILLEGAL, inst as u64)),
        };
        let op = inst >> 27;
        let ext = |v: u64| if size == 4 { sext(v, 32) } else { v };
        match op {
            0x02 => {
                // LR
                let v = self.load(a, size)?;
                let pa = self.translate(a, Access::Load)?;
                self.reservation = Some(pa);
                self.wr(rd, ext(v));
            }
            0x03 => {
                // SC: translate as a store first so faults are reported correctly
                let pa = self.translate(a, Access::Store)?;
                if self.reservation == Some(pa) {
                    self.store(a, size, b)?;
                    self.wr(rd, 0);
                } else {
                    self.wr(rd, 1);
                }
                self.reservation = None;
            }
            _ => {
                self.translate(a, Access::Store)?; // AMOs need write permission even to read
                let old = ext(self.load(a, size)?);
                let (o32, b32) = (old as i32, b as i32);
                let new = match op {
                    0x01 => b,
                    0x00 => old.wrapping_add(b),
                    0x04 => old ^ b,
                    0x0c => old & b,
                    0x08 => old | b,
                    0x10 => if size == 4 { o32.min(b32) as u64 } else { (old as i64).min(b as i64) as u64 },
                    0x14 => if size == 4 { o32.max(b32) as u64 } else { (old as i64).max(b as i64) as u64 },
                    0x18 => if size == 4 { (old as u32).min(b as u32) as u64 } else { old.min(b) },
                    0x1c => if size == 4 { (old as u32).max(b as u32) as u64 } else { old.max(b) },
                    _ => return Err(Trap(cause::ILLEGAL, inst as u64)),
                };
                self.store(a, size, new)?;
                self.wr(rd, old);
            }
        }
        Ok(())
    }

    fn system(&mut self, inst: u32, rd: usize, rs1: usize, f3: u32, a: u64, len: u64) -> Result<(), Trap> {
        let illegal = Trap(cause::ILLEGAL, inst as u64);
        if f3 == 0 {
            match inst {
                0x0000_0073 => {
                    // ECALL
                    if self.mode == Mode::Supervisor {
                        self.sbi_call();
                        self.pc += len;
                        return Ok(());
                    }
                    return Err(Trap(cause::ECALL_U, 0));
                }
                0x0010_0073 => return Err(Trap(cause::BREAKPOINT, self.pc)),
                0x1020_0073 => {
                    // SRET
                    if self.mode != Mode::Supervisor {
                        return Err(illegal);
                    }
                    self.mode = if self.status & SPP != 0 { Mode::Supervisor } else { Mode::User };
                    let sie = if self.status & SPIE != 0 { SIE } else { 0 };
                    self.status = (self.status & !(SIE | SPP)) | sie | SPIE;
                    self.pc = self.sepc;
                    return Ok(());
                }
                0x1050_0073 => {
                    // WFI: idle until an interrupt; the run loop fast-forwards time
                    self.wfi = true;
                    self.pc += len;
                    return Ok(());
                }
                _ if inst >> 25 == 0x09 => {
                    // SFENCE.VMA
                    if self.mode != Mode::Supervisor {
                        return Err(illegal);
                    }
                    self.flush_tlb();
                    self.pc += len;
                    return Ok(());
                }
                _ => return Err(illegal),
            }
        }
        let csr = inst >> 20;
        // privilege: CSRs 0x1xx are supervisor-only; counters need scounteren in U-mode
        if self.mode == Mode::User && ((csr >> 8) & 3) != 0 {
            return Err(illegal);
        }
        if (0xc00..0xc03).contains(&csr) && self.mode == Mode::User && self.scounteren & (1 << (csr - 0xc00)) == 0 {
            return Err(illegal);
        }
        if (1..=3).contains(&csr) {
            self.fs_check(inst)?;
        }
        let src = if f3 >= 5 { rs1 as u64 } else { a };
        let write = !(matches!(f3, 2 | 3 | 6 | 7) && rs1 == 0);
        let old = if rd != 0 || f3 & 3 != 1 { self.csr_read(csr).map_err(|_| illegal)? } else { 0 };
        if write {
            let new = match f3 & 3 {
                1 => src,
                2 => old | src,
                3 => old & !src,
                _ => return Err(illegal),
            };
            self.csr_write(csr, new).map_err(|_| illegal)?;
        }
        self.wr(rd, old);
        self.pc += len;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn fp(&mut self, inst: u32, opcode: u32, rd: usize, rs1: usize, rs2: usize, f3: u32, f7: u32, a: u64, imm_i: u64, imm_s: u64) -> Result<(), Trap> {
        let illegal = Trap(cause::ILLEGAL, inst as u64);
        let rs3 = (inst >> 27) as usize;
        let dbl = (inst >> 25) & 3 == 1;
        match opcode {
            0x07 => {
                let addr = a.wrapping_add(imm_i);
                match f3 {
                    2 => {
                        let v = self.load(addr, 4)?;
                        self.f[rd] = 0xffff_ffff_0000_0000 | v;
                    }
                    3 => self.f[rd] = self.load(addr, 8)?,
                    _ => return Err(illegal),
                }
                self.status |= FS;
            }
            0x27 => {
                let addr = a.wrapping_add(imm_s);
                match f3 {
                    2 => self.store(addr, 4, self.f[rs2] & 0xffff_ffff)?,
                    3 => self.store(addr, 8, self.f[rs2])?,
                    _ => return Err(illegal),
                }
            }
            0x43 | 0x47 | 0x4b | 0x4f => {
                // fused multiply-add family: exact single rounding via mul_add
                let (neg_prod, neg_add) = match opcode {
                    0x43 => (false, false), // fmadd
                    0x47 => (false, true),  // fmsub
                    0x4b => (true, false),  // fnmsub
                    _ => (true, true),      // fnmadd
                };
                if dbl {
                    let (x, y, z) = (self.get_f64(rs1), self.get_f64(rs2), self.get_f64(rs3));
                    let x = if neg_prod { -x } else { x };
                    let z = if neg_add { -z } else { z };
                    let r = x.mul_add(y, z);
                    // inexact if the exact a*b + c (product error + TwoSum error) differs from r
                    let p = x * y;
                    let perr = x.mul_add(y, -p);
                    let sum = p + z;
                    let bb = sum - p;
                    let serr = (p - (sum - bb)) + (z - bb);
                    let inexact = r.is_finite() && (r != sum || perr + serr != 0.0);
                    let any_snan = snan64(self.get_f64(rs1)) || snan64(y) || snan64(self.get_f64(rs3));
                    let fl = common_flags(r, x.is_nan() || y.is_nan() || z.is_nan(), any_snan, x.is_finite() && y.is_finite() && z.is_finite(), inexact, r != 0.0 && r.abs() < f64::MIN_POSITIVE);
                    self.fflag(fl);
                    self.set_f64(rd, r);
                } else {
                    let (x, y, z) = (self.get_f32(rs1), self.get_f32(rs2), self.get_f32(rs3));
                    let any_snan = snan32(x) || snan32(y) || snan32(z);
                    let x = if neg_prod { -x } else { x };
                    let z = if neg_add { -z } else { z };
                    let r = x.mul_add(y, z);
                    // the product is exact in f64; TwoSum recovers the addition error
                    let p = x as f64 * y as f64;
                    let sum = p + z as f64;
                    let bb = sum - p;
                    let serr = (p - (sum - bb)) + (z as f64 - bb);
                    let inexact = r as f64 != sum || serr != 0.0;
                    let fl = common_flags(r as f64, x.is_nan() || y.is_nan() || z.is_nan(), any_snan, x.is_finite() && y.is_finite() && z.is_finite(), inexact, r != 0.0 && r.abs() < f32::MIN_POSITIVE);
                    self.fflag(fl);
                    self.set_f32(rd, r);
                }
            }
            0x53 => return self.fp_op(inst, rd, rs1, rs2, f3, f7, a),
            _ => return Err(illegal),
        }
        Ok(())
    }

    fn rounding(&self, f3: u32) -> u32 {
        if f3 == 7 {
            self.fcsr >> 5
        } else {
            f3
        }
    }

    fn round_mode(v: f64, rm: u32) -> f64 {
        match rm {
            0 => {
                // round to nearest, ties to even
                let r = v.round();
                if (v - v.trunc()).abs() == 0.5 && r % 2.0 != 0.0 {
                    r - v.signum()
                } else {
                    r
                }
            }
            1 => v.trunc(),
            2 => v.floor(),
            3 => v.ceil(),
            _ => v.round(), // RMM: ties away from zero
        }
    }

    /// Float -> integer conversion with RISC-V saturation rules.
    fn f2i(&mut self, v: f64, rm: u32, signed: bool, bits: u32) -> u64 {
        let (lo, hi): (f64, f64) = match (signed, bits) {
            (true, 32) => (i32::MIN as f64, i32::MAX as f64),
            (false, 32) => (0.0, u32::MAX as f64),
            (true, _) => (i64::MIN as f64, i64::MAX as f64),
            (false, _) => (0.0, u64::MAX as f64),
        };
        let r = Self::round_mode(v, rm);
        let out_of_range = v.is_nan() || r < lo || r > hi || (bits == 64 && r >= hi);
        if out_of_range {
            self.fflag(0x10); // NV
            let sat = |neg: bool| -> u64 {
                match (signed, bits, neg) {
                    (true, 32, false) => i32::MAX as i64 as u64,
                    (true, 32, true) => i32::MIN as i64 as u64,
                    (false, 32, false) => u32::MAX as i32 as i64 as u64,
                    (false, 32, true) => 0,
                    (true, _, false) => i64::MAX as u64,
                    (true, _, true) => i64::MIN as u64,
                    (false, _, false) => u64::MAX,
                    (false, _, true) => 0,
                }
            };
            if v.is_nan() {
                return sat(false);
            }
            // -1 < v < 0 rounding to 0 is in range for unsigned; handled above
            return sat(r < 0.0);
        }
        if r != v {
            self.fflag(1); // NX
        }
        match (signed, bits) {
            (true, 32) => r as i32 as i64 as u64,
            (false, 32) => r as u32 as i32 as i64 as u64,
            (true, _) => r as i64 as u64,
            (false, _) => r as u64,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn fp_op(&mut self, inst: u32, rd: usize, rs1: usize, rs2: usize, f3: u32, f7: u32, a: u64) -> Result<(), Trap> {
        let illegal = Trap(cause::ILLEGAL, inst as u64);
        let dbl = f7 & 1 == 1;
        let rm = self.rounding(f3);
        match f7 >> 2 {
            0x00..=0x03 | 0x0b => {
                let op = f7 >> 2;
                if dbl {
                    let (x, y) = (self.get_f64(rs1), self.get_f64(rs2));
                    let (r, flags) = arith64(op, x, y, self.f[rs1], self.f[rs2]);
                    self.fflag(flags);
                    self.set_f64(rd, r);
                } else {
                    let (x, y) = (self.get_f32(rs1), self.get_f32(rs2));
                    let (r, flags) = arith32(op, x, y);
                    self.fflag(flags);
                    self.set_f32(rd, r);
                }
            }
            0x04 => {
                // sign injection works on raw bits (no canonicalisation)
                if dbl {
                    let (x, y) = (self.f[rs1], self.f[rs2]);
                    let s = 1u64 << 63;
                    let sign = match f3 {
                        0 => y & s,
                        1 => !y & s,
                        2 => (x ^ y) & s,
                        _ => return Err(illegal),
                    };
                    self.f[rd] = (x & !s) | sign;
                } else {
                    let (x, y) = (self.get_f32(rs1).to_bits(), self.get_f32(rs2).to_bits());
                    let s = 1u32 << 31;
                    let sign = match f3 {
                        0 => y & s,
                        1 => !y & s,
                        2 => (x ^ y) & s,
                        _ => return Err(illegal),
                    };
                    self.f[rd] = 0xffff_ffff_0000_0000 | ((x & !s) | sign) as u64;
                }
                self.status |= FS;
            }
            0x05 => {
                // FMIN / FMAX: a NaN operand loses; -0 < +0
                let pick_max = f3 == 1;
                if dbl {
                    let (x, y) = (self.get_f64(rs1), self.get_f64(rs2));
                    if snan64(x) || snan64(y) {
                        self.fflag(NV);
                    }
                    let r = if x.is_nan() && y.is_nan() {
                        f64::NAN
                    } else if x.is_nan() {
                        y
                    } else if y.is_nan() {
                        x
                    } else if x == y {
                        if pick_max == (x.is_sign_negative()) { y } else { x }
                    } else if (x < y) != pick_max {
                        x
                    } else {
                        y
                    };
                    self.set_f64(rd, r);
                } else {
                    let (x, y) = (self.get_f32(rs1), self.get_f32(rs2));
                    if snan32(x) || snan32(y) {
                        self.fflag(NV);
                    }
                    let r = if x.is_nan() && y.is_nan() {
                        f32::NAN
                    } else if x.is_nan() {
                        y
                    } else if y.is_nan() {
                        x
                    } else if x == y {
                        if pick_max == (x.is_sign_negative()) { y } else { x }
                    } else if (x < y) != pick_max {
                        x
                    } else {
                        y
                    };
                    self.set_f32(rd, r);
                }
            }
            0x08 => {
                // FCVT.S.D / FCVT.D.S
                if dbl {
                    let v = self.get_f32(rs1) as f64;
                    self.set_f64(rd, v);
                } else {
                    let v = self.get_f64(rs1) as f32;
                    self.set_f32(rd, v);
                }
            }
            0x14 => {
                // FEQ / FLT / FLE
                let (x, y, sn) = if dbl {
                    let (x, y) = (self.get_f64(rs1), self.get_f64(rs2));
                    (x, y, snan64(x) || snan64(y))
                } else {
                    let (x, y) = (self.get_f32(rs1), self.get_f32(rs2));
                    (x as f64, y as f64, snan32(x) || snan32(y))
                };
                // FLT/FLE signal on any NaN, FEQ only on signaling NaNs
                if ((x.is_nan() || y.is_nan()) && f3 != 2) || sn {
                    self.fflag(NV);
                }
                let r = match f3 {
                    0 => x <= y,
                    1 => x < y,
                    2 => x == y,
                    _ => return Err(illegal),
                };
                self.wr(rd, r as u64);
            }
            0x18 => {
                // FCVT.{W,WU,L,LU}.{S,D}
                let v = if dbl { self.get_f64(rs1) } else { self.get_f32(rs1) as f64 };
                let r = match rs2 {
                    0 => self.f2i(v, rm, true, 32),
                    1 => self.f2i(v, rm, false, 32),
                    2 => self.f2i(v, rm, true, 64),
                    3 => self.f2i(v, rm, false, 64),
                    _ => return Err(illegal),
                };
                self.wr(rd, r);
            }
            0x1a => {
                // FCVT.{S,D}.{W,WU,L,LU}
                if dbl {
                    let v = match rs2 {
                        0 => a as i32 as f64,
                        1 => a as u32 as f64,
                        2 => a as i64 as f64,
                        3 => a as f64,
                        _ => return Err(illegal),
                    };
                    self.set_f64(rd, v);
                } else {
                    let v = match rs2 {
                        0 => a as i32 as f32,
                        1 => a as u32 as f32,
                        2 => a as i64 as f32,
                        3 => a as f32,
                        _ => return Err(illegal),
                    };
                    self.set_f32(rd, v);
                }
            }
            0x1c => {
                if f3 == 0 {
                    // FMV.X.W / FMV.X.D
                    let v = if dbl { self.f[rs1] } else { sext(self.f[rs1] & 0xffff_ffff, 32) };
                    self.wr(rd, v);
                } else if f3 == 1 {
                    // FCLASS
                    let (neg, inf, nan, zero, sub, snan) = if dbl {
                        let v = self.get_f64(rs1);
                        let bits = v.to_bits();
                        (v.is_sign_negative(), v.is_infinite(), v.is_nan(), v == 0.0, v.is_subnormal(), v.is_nan() && bits & (1 << 51) == 0)
                    } else {
                        let v = self.get_f32(rs1);
                        let bits = v.to_bits();
                        (v.is_sign_negative(), v.is_infinite(), v.is_nan(), v == 0.0, v.is_subnormal(), v.is_nan() && bits & (1 << 22) == 0)
                    };
                    let bit = if nan {
                        if snan { 8 } else { 9 }
                    } else if inf {
                        if neg { 0 } else { 7 }
                    } else if zero {
                        if neg { 3 } else { 4 }
                    } else if sub {
                        if neg { 2 } else { 5 }
                    } else if neg {
                        1
                    } else {
                        6
                    };
                    self.wr(rd, 1 << bit);
                } else {
                    return Err(illegal);
                }
            }
            0x1e => {
                // FMV.W.X / FMV.D.X
                self.f[rd] = if dbl { a } else { 0xffff_ffff_0000_0000 | (a & 0xffff_ffff) };
                self.status |= FS;
            }
            _ => return Err(illegal),
        }
        Ok(())
    }
}
