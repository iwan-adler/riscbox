# riscbox

**A 64-bit RISC-V computer, emulated from scratch in Rust, that boots real Linux, both in your terminal and in a browser tab.**

**[Live demo: boot Linux in your browser](https://iwan-adler.github.io/riscbox/)**

```
$ cargo run --release -- linux/Image
[    0.000000] Linux version 6.8.12 (riscbox@riscbox) ... riscv64
...
[    1.042422] Run /init as init process
root@riscbox:~# uname -a
Linux riscbox 6.8.12 #2 riscv64 GNU/Linux
root@riscbox:~# cat /proc/cpuinfo
isa             : rv64imafdc_zicsr_zifencei
mmu             : sv39
```

The kernel is a stock, unpatched Linux 6.8 kernel, and the userland is a
normal BusyBox compiled with GCC. Neither knows it's running on an emulator.
The web version compiles the same core to a 67 KB WebAssembly module: open
`web/index.html` (served over HTTP) and you're typing into a Linux shell.
Nothing runs on a server.

`Cargo.toml` has no dependencies.

## What's emulated

| part | details |
|---|---|
| **CPU** | RV64IMAFDC ("RV64GC"): integer, multiply/divide, atomics (LR/SC and AMOs), single and double precision floating point with IEEE exception flags and NaN-boxing, and compressed 16-bit instructions. |
| **Privilege** | Supervisor and user modes, trap delegation, vectored interrupts, `sret`, `wfi`, and the supervisor CSRs. |
| **Virtual memory** | Sv39 three-level page tables, superpages, hardware A/D bits, SUM/MXR, and a 512-entry TLB per access type. |
| **Firmware** | There's no OpenSBI binary. The emulator itself answers Linux's SBI calls (base, timer, IPI, remote fence, hart state, system reset, debug console), the way machine-mode firmware would. |
| **Devices** | 16550 UART, PLIC interrupt controller, and the RISC-V timer. They sit at the same addresses as QEMU's `virt` board, so stock drivers bind to them. |
| **Boot** | A device tree generated at power-on (a hand-written FDT encoder in [`fdt.rs`](src/fdt.rs)), the Linux boot protocol, and an optional external initrd. |

## Correctness

* **The official [riscv-tests](https://github.com/riscv-software-src/riscv-tests) ISA suites pass: 111 of 111** (rv64ui, um, ua, uf, ud, uc).
  [`tests/isa-env/`](tests/isa-env) is a small test environment that runs
  them in S-mode and reports pass/fail through an SBI call. `cargo test` runs
  them all.
* **Every compressed instruction is checked against the GNU assembler.**
  [`tools/gen_rvc_cases.py`](tools/gen_rvc_cases.py) assembles 1,240 random
  instructions twice, with and without the C extension, and the test requires
  `expand(c16) == i32` bit for bit.
* **Floating-point flags follow IEEE.** Inexact results are detected exactly
  with error-free transformations (TwoSum, plus FMA residuals for
  multiplication, division and square root). The official `fadd`, `fdiv`,
  `fmadd` and `fcmp` tests check those flags.
* **Linux boots to a shell and powers off cleanly**, natively and under
  WebAssembly. [`tools/node-run.mjs`](tools/node-run.mjs) drives the wasm build
  headlessly as a smoke test.

## Speed

On one core of a 4-vCPU cloud VM:

| | native | WebAssembly (Node 22) |
|---|---:|---:|
| power-on to shell prompt | 0.84–0.96 s | 2.0–2.9 s |
| instructions to reach the prompt | 59 M | 85 M |
| interpreter speed, CPU-bound guest shell script | 60–67 MIPS | |

The wasm build executes more instructions before the prompt because the guest
spends the extra wall-clock time spinning in timer waits.

Run `cargo run --release --example bootbench` to measure on your machine.

Speed comes from a few choices:

* Instruction fetch does one TLB lookup per instruction, with a fast path for
  aligned words inside a page.
* TLB entries keep the PTE's permission bits and re-check them on every hit,
  so a privilege switch (every syscall) doesn't require a flush.
* Interrupts are checked every 256 instructions instead of every instruction.
* When the guest executes `wfi`, the emulator returns to the host instead of
  spinning. The native front end sleeps until the next timer deadline, and
  the browser yields to the page. An idle Linux shell uses almost no host CPU.

## Running it

**Terminal**

```
cargo run --release -- linux/Image              # Ctrl-A then X quits
cargo run --release -- linux/Image --mem 256 --append "console=ttyS0 loglevel=3"
```

**Browser**

```
cargo rustc --release --lib --target wasm32-unknown-unknown --crate-type cdylib
cp target/wasm32-unknown-unknown/release/riscbox.wasm web/
python3 -m http.server -d web 8080      # then open http://localhost:8080
```

The page connects the guest's serial port to xterm.js, runs the emulator in
15 ms slices so the tab stays responsive, and shows live MIPS.

**Rebuilding the guest**

`linux/Image` is a prebuilt kernel with the root filesystem embedded. To build
it yourself from source (you'll need `gcc-riscv64-linux-gnu`):

```
linux/build.sh /path/to/linux-6.8 /path/to/busybox-1.36
```

The script starts from `tinyconfig` and switches on only what this machine
needs: an 8250 UART, the PLIC, the SBI timer and console, initramfs, ELF,
proc/sys/devtmpfs and FPU support.

## Code tour

| file | lines | what |
|---|---:|---|
| [`src/cpu.rs`](src/cpu.rs) | 1321 | hart state, decoder/executor, FPU, MMU, traps, CSRs, SBI |
| [`src/rvc.rs`](src/rvc.rs) | 163 | compressed → 32-bit instruction expansion |
| [`src/devices.rs`](src/devices.rs) | 163 | UART 16550, PLIC |
| [`src/fdt.rs`](src/fdt.rs) | 169 | device tree blob builder |
| [`src/lib.rs`](src/lib.rs) | 149 | machine: boot protocol, run loop, clocks |
| [`src/wasm.rs`](src/wasm.rs) | 85 | C-ABI exports for the browser |
| [`web/`](web) | | front end (xterm.js) |

## Debugging stories

* **Test programs started in the middle of nowhere.** The linker put a
  `.note.gnu.build-id` section in front of `_start`, so the first
  instructions executed were the note's bytes. `-Wl,--build-id=none` fixed it.
* **Tests "failed" after passing.** The pass report (an SBI reset call) set a
  halt flag, but the run loop checked it only every 4,096 instructions. By
  then the CPU had run past the pass handler into the fail handler.
* **`poweroff` hung.** Linux only registers SBI power-off when the firmware
  reports SBI spec 0.3 or newer. The emulator reported 0.2.

## License

MIT
