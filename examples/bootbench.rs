//! Measure: wall time from power-on to the shell prompt, and raw interpreter
//! speed on a CPU-bound guest workload.
use riscbox::{BootConfig, Clock, Exit, Machine};
use std::time::Instant;

fn main() {
    let k = std::fs::read(std::env::args().nth(1).unwrap_or("linux/Image".into())).unwrap();
    let mut m = Machine::boot(&BootConfig { kernel: &k, initrd: None, ram_mb: 128, bootargs: "console=ttyS0", clock: Clock::Host }).unwrap();
    let t0 = Instant::now();
    let mut out = Vec::new();
    let mut busy_insns = 0u64;
    let mut busy_secs = 0.0;
    let mut phase = 0;
    loop {
        m.set_host_time_us(t0.elapsed().as_micros() as u64);
        let (i0, s0) = (m.cpu.instret, Instant::now());
        let r = m.run(1_000_000);
        if phase == 1 {
            busy_insns += m.cpu.instret - i0;
            busy_secs += s0.elapsed().as_secs_f64();
        }
        out.extend(m.take_output());
        let text = String::from_utf8_lossy(&out).to_string();
        if phase == 0 && text.trim_end().ends_with('#') {
            println!("boot to shell prompt: {:.2}s wall, {}M instructions", t0.elapsed().as_secs_f64(), m.cpu.instret / 1_000_000);
            out.clear();
            m.send_input(b"sh /root/primes.sh 3000; poweroff\n");
            phase = 1;
        }
        if let Exit::Halted(_) = r {
            break;
        }
        if let Exit::Idle = r {
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
    }
    println!("{}", String::from_utf8_lossy(&out).lines().find(|l| l.contains("primes")).unwrap_or(""));
    println!("busy interpreter speed: {:.0} MIPS", busy_insns as f64 / busy_secs / 1e6);
}
