//! WebAssembly exports used by web/riscbox.js. Plain C ABI, no bindings
//! generator: JavaScript copies the kernel into linear memory, then calls
//! `rb_run` from a timer loop and drains the console output buffer.

use crate::{BootConfig, Clock, Exit, Machine};
use std::cell::RefCell;

thread_local! {
    static KERNEL: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static MACHINE: RefCell<Option<Machine>> = const { RefCell::new(None) };
    static OUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Reserve `len` bytes for the kernel image and return where JS should write it.
#[no_mangle]
pub extern "C" fn rb_kernel_buf(len: usize) -> *mut u8 {
    KERNEL.with(|k| {
        let mut k = k.borrow_mut();
        k.clear();
        k.resize(len, 0);
        k.as_mut_ptr()
    })
}

#[no_mangle]
pub extern "C" fn rb_boot(ram_mb: u32) -> i32 {
    let m = KERNEL.with(|k| {
        Machine::boot(&BootConfig { kernel: &k.borrow(), initrd: None, ram_mb: ram_mb as usize, bootargs: "console=ttyS0", clock: Clock::Host })
    });
    match m {
        Ok(m) => {
            MACHINE.with(|s| *s.borrow_mut() = Some(m));
            KERNEL.with(|k| *k.borrow_mut() = Vec::new());
            0
        }
        Err(_) => -1,
    }
}

/// Run up to `budget` instructions. Returns 0 = more work, 1 = idle, 2 = powered off.
#[no_mangle]
pub extern "C" fn rb_run(budget: u32, now_us: f64) -> i32 {
    MACHINE.with(|s| {
        let mut s = s.borrow_mut();
        let Some(m) = s.as_mut() else { return 2 };
        m.set_host_time_us(now_us as u64);
        let r = match m.run(budget as u64) {
            Exit::Budget => 0,
            Exit::Idle => 1,
            Exit::Halted(_) => 2,
        };
        let o = m.take_output();
        OUT.with(|out| out.borrow_mut().extend_from_slice(&o));
        r
    })
}

#[no_mangle]
pub extern "C" fn rb_output_len() -> usize {
    OUT.with(|o| o.borrow().len())
}

#[no_mangle]
pub extern "C" fn rb_output_ptr() -> *const u8 {
    OUT.with(|o| o.borrow().as_ptr())
}

#[no_mangle]
pub extern "C" fn rb_output_clear() {
    OUT.with(|o| o.borrow_mut().clear())
}

#[no_mangle]
pub extern "C" fn rb_input(byte: u32) {
    MACHINE.with(|s| {
        if let Some(m) = s.borrow_mut().as_mut() {
            m.send_input(&[byte as u8]);
        }
    })
}

#[no_mangle]
pub extern "C" fn rb_instret() -> f64 {
    MACHINE.with(|s| s.borrow().as_ref().map_or(0.0, |m| m.cpu.instret as f64))
}
