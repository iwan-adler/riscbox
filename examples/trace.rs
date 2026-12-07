use riscbox::{BootConfig, Clock, Machine};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let bin = std::fs::read(&a[1]).unwrap();
    let n: usize = a.get(2).map_or(20, |s| s.parse().unwrap());
    let mut m = Machine::boot(&BootConfig { kernel: &bin, initrd: None, ram_mb: 16, bootargs: "", clock: Clock::Instructions }).unwrap();
    for _ in 0..n {
        let pc = m.cpu.pc;
        m.cpu.step();
        println!("pc={:#x} -> {:#x} scause={:#x} stval={:#x} halted={:?}", pc, m.cpu.pc, m.cpu.scause, m.cpu.stval, m.cpu.halted);
    }
}
