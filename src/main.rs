//! Native front end: run a kernel with the host terminal as the serial console.
//!
//!   riscbox <Image> [--initrd FILE] [--mem MB] [--append "ARGS"] [--deterministic] [--max-insns N]
//!
//! Press Ctrl-A then X to quit.

use riscbox::{BootConfig, Clock, Exit, Machine};
use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

struct RawTerm(bool);
impl RawTerm {
    fn enable() -> RawTerm {
        let tty = std::io::IsTerminal::is_terminal(&std::io::stdin());
        if tty {
            let _ = std::process::Command::new("stty").args(["raw", "-echo"]).stdin(std::process::Stdio::inherit()).status();
        }
        RawTerm(tty)
    }
}
impl Drop for RawTerm {
    fn drop(&mut self) {
        if self.0 {
            let _ = std::process::Command::new("stty").arg("sane").stdin(std::process::Stdio::inherit()).status();
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut kernel = None;
    let mut initrd = None;
    let mut mem = 128usize;
    let mut append = "console=ttyS0 earlycon=sbi".to_string();
    let mut clock = Clock::Host;
    let mut max_insns = u64::MAX;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--initrd" => { i += 1; initrd = Some(std::fs::read(&args[i]).expect("read initrd")); }
            "--mem" => { i += 1; mem = args[i].parse().expect("--mem MB"); }
            "--append" => { i += 1; append = args[i].clone(); }
            "--deterministic" => clock = Clock::Instructions,
            "--max-insns" => { i += 1; max_insns = args[i].parse().expect("--max-insns N"); }
            "-h" | "--help" => { eprintln!("usage: riscbox <Image> [--initrd FILE] [--mem MB] [--append ARGS] [--deterministic] [--max-insns N]"); return; }
            a => kernel = Some(std::fs::read(a).unwrap_or_else(|e| panic!("{}: {}", a, e))),
        }
        i += 1;
    }
    let kernel = kernel.expect("usage: riscbox <Image>");
    let mut m = Machine::boot(&BootConfig { kernel: &kernel, initrd: initrd.as_deref(), ram_mb: mem, bootargs: &append, clock })
        .unwrap_or_else(|e| panic!("{}", e));

    let _raw = RawTerm::enable();
    let (tx, rx) = mpsc::channel::<u8>();
    std::thread::spawn(move || {
        let mut b = [0u8; 1];
        while std::io::stdin().read(&mut b).map_or(false, |n| n == 1) {
            if tx.send(b[0]).is_err() { break; }
        }
    });

    let start = Instant::now();
    let mut out = std::io::stdout();
    let mut ctrl_a = false;
    let code = loop {
        m.set_host_time_us(start.elapsed().as_micros() as u64);
        let exit = m.run(2_000_000);
        let o = m.take_output();
        if !o.is_empty() {
            let _ = out.write_all(&o);
            let _ = out.flush();
        }
        let mut input = Vec::new();
        while let Ok(c) = rx.try_recv() {
            if ctrl_a && (c == b'x' || c == b'X') {
                eprintln!("\r\n[riscbox] quit after {} instructions\r", m.cpu.instret);
                return;
            }
            ctrl_a = c == 1;
            if !ctrl_a { input.push(c); }
        }
        if !input.is_empty() { m.send_input(&input); }
        if m.cpu.instret >= max_insns { break 0; }
        match exit {
            Exit::Halted(c) => break c,
            Exit::Idle => {
                // sleep until the guest's next timer tick or 5 ms, whichever comes first
                let now = start.elapsed().as_micros() as u64;
                let wake = m.next_timer_us().unwrap_or(now + 5000).min(now + 5000);
                if wake > now { std::thread::sleep(Duration::from_micros(wake - now)); }
            }
            Exit::Budget => {}
        }
    };
    let secs = start.elapsed().as_secs_f64();
    eprintln!("\r\n[riscbox] halted ({}) after {} instructions in {:.2}s ({:.0} MIPS)\r", code, m.cpu.instret, secs, m.cpu.instret as f64 / secs / 1e6);
}
