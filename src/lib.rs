//! riscbox: a RISC-V system emulator that boots Linux.
//!
//! The same core runs as a native command-line program and, compiled to
//! WebAssembly, inside a browser tab (see `web/`).

pub mod cpu;
pub mod devices;
pub mod fdt;
pub mod rvc;
#[cfg(target_arch = "wasm32")]
pub mod wasm;

use cpu::Cpu;
use devices::RAM_BASE;

pub const TIMEBASE_HZ: u32 = 10_000_000;
const KERNEL_OFFSET: u64 = 0x20_0000; // RV64 Linux Image is linked to run 2 MiB above RAM start

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Clock {
    /// Guest time advances one tick per instruction: runs are reproducible.
    Instructions,
    /// Guest time follows the host clock (set with `Machine::set_host_time_us`).
    Host,
}

pub struct Machine {
    pub cpu: Cpu,
    pub clock: Clock,
    host_us: u64,
}

pub struct BootConfig<'a> {
    pub kernel: &'a [u8],
    pub initrd: Option<&'a [u8]>,
    pub ram_mb: usize,
    pub bootargs: &'a str,
    pub clock: Clock,
}

pub enum Exit {
    /// Budget used up; call `run` again.
    Budget,
    /// The guest is idle (WFI) and waiting for a timer or input.
    Idle,
    /// The guest asked to power off / reboot.
    Halted(u64),
}

impl Machine {
    pub fn boot(cfg: &BootConfig) -> Result<Machine, String> {
        let ram_size = cfg.ram_mb << 20;
        let mut cpu = Cpu::new(ram_size);
        let k = KERNEL_OFFSET as usize;
        if k + cfg.kernel.len() > ram_size / 2 {
            return Err("kernel image too large for this RAM size".into());
        }
        cpu.ram[k..k + cfg.kernel.len()].copy_from_slice(cfg.kernel);
        // device tree at the top of RAM, initrd just below it
        let mut initrd_range = None;
        let mut top = ram_size as u64;
        if let Some(rd) = cfg.initrd {
            let start = (top - 0x10_0000 - rd.len() as u64) & !0xfff;
            cpu.ram[start as usize..start as usize + rd.len()].copy_from_slice(rd);
            initrd_range = Some((RAM_BASE + start, RAM_BASE + start + rd.len() as u64));
            top = start;
        }
        let dtb = fdt::build(&fdt::BootInfo {
            ram_base: RAM_BASE,
            ram_size: ram_size as u64,
            bootargs: cfg.bootargs,
            initrd: initrd_range,
            timebase: TIMEBASE_HZ,
        });
        let dtb_off = (top - 0x1_0000) & !0xfff;
        cpu.ram[dtb_off as usize..dtb_off as usize + dtb.len()].copy_from_slice(&dtb);
        // the boot protocol: a0 = hart id, a1 = device tree, start in S-mode with the MMU off
        cpu.x[10] = 0;
        cpu.x[11] = RAM_BASE + dtb_off;
        cpu.pc = RAM_BASE + KERNEL_OFFSET;
        Ok(Machine { cpu, clock: cfg.clock, host_us: 0 })
    }

    pub fn set_host_time_us(&mut self, us: u64) {
        self.host_us = us;
    }

    /// Run up to `budget` instructions.
    pub fn run(&mut self, budget: u64) -> Exit {
        let tick_per_us = TIMEBASE_HZ as u64 / 1_000_000;
        if self.clock == Clock::Host {
            self.cpu.mtime = self.cpu.mtime.max(self.host_us * tick_per_us);
        }
        let mut done = 0;
        while done < budget {
            // inner loop without any host interaction
            let chunk = (budget - done).min(4096);
            for _ in 0..chunk {
                self.cpu.step();
                if self.cpu.wfi || self.cpu.halted.is_some() {
                    break;
                }
            }
            done += chunk;
            if self.clock == Clock::Instructions {
                self.cpu.mtime = self.cpu.instret / 4; // 40 MIPS nominal guest speed
            }
            if let Some(code) = self.cpu.halted {
                return Exit::Halted(code);
            }
            if self.cpu.wfi {
                self.cpu.check_interrupts();
                if !self.cpu.wfi {
                    continue;
                }
                match self.clock {
                    Clock::Host => return Exit::Idle,
                    Clock::Instructions => {
                        // nothing can happen before the next timer interrupt: skip ahead
                        if self.cpu.stimecmp != u64::MAX && self.cpu.uart.input.is_empty() {
                            let target = self.cpu.stimecmp.max(self.cpu.mtime);
                            self.cpu.instret = self.cpu.instret.max(target * 4);
                            self.cpu.mtime = target;
                        }
                        self.cpu.check_interrupts();
                        self.cpu.wfi = false;
                    }
                }
            }
        }
        Exit::Budget
    }

    pub fn send_input(&mut self, bytes: &[u8]) {
        self.cpu.uart.input.extend(bytes);
        self.cpu.update_irqs();
        self.cpu.wfi = false;
    }

    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.cpu.uart.output)
    }

    /// When the guest next needs attention, in host microseconds (for idle sleeping).
    pub fn next_timer_us(&self) -> Option<u64> {
        let t = self.cpu.stimecmp;
        (t != u64::MAX).then(|| t / (TIMEBASE_HZ as u64 / 1_000_000))
    }
}
