//! The official riscv-tests ISA suites (rv64ui/um/ua/uf/ud/uc), built by
//! tests/isa-env/build.sh, must all pass.
use riscbox::{BootConfig, Clock, Exit, Machine};

#[test]
fn riscv_tests_pass() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/isa");
    let mut names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
    names.sort();
    let mut failures = Vec::new();
    for p in &names {
        let bin = std::fs::read(p).unwrap();
        let mut m = Machine::boot(&BootConfig { kernel: &bin, initrd: None, ram_mb: 16, bootargs: "", clock: Clock::Instructions }).unwrap();
        let name = p.file_stem().unwrap().to_string_lossy().to_string();
        match m.run(5_000_000) {
            Exit::Halted(0) => {}
            Exit::Halted(c) if c == 0xdead => failures.push(format!("{name}: unexpected trap, scause={:#x} sepc={:#x} stval={:#x}", m.cpu.scause, m.cpu.sepc, m.cpu.stval)),
            Exit::Halted(c) => failures.push(format!("{name}: failed test #{}", c >> 1)),
            _ => failures.push(format!("{name}: did not finish (pc={:#x})", m.cpu.pc)),
        }
    }
    assert!(names.len() > 100, "only {} test binaries found", names.len());
    assert!(failures.is_empty(), "{} of {} failed:\n{}", failures.len(), names.len(), failures.join("\n"));
}
