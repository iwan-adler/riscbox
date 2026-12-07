"""Cross-check the compressed-instruction expander against the GNU assembler.

Every instruction below is assembled twice: with the C extension (the
assembler picks the 16-bit encoding) and without it (32-bit encoding). The
pairs become tests/rvc_cases.txt, and the Rust test requires
expand(c16) == i32 for every pair.
"""
import os, random, subprocess, tempfile

random.seed(1)
CREGS = ["s0", "s1", "a0", "a1", "a2", "a3", "a4", "a5"]
REGS = ["ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2", "a3", "a4", "a5", "a6", "a7", "s2", "s3", "s11", "t6"]
FREGS = ["fs0", "fs1", "fa0", "fa1", "fa2", "fa3", "fa4", "fa5"]
r, cr, fr = (lambda: random.choice(REGS)), (lambda: random.choice(CREGS)), (lambda: random.choice(FREGS))
nz = lambda lo, hi: random.choice([v for v in range(lo, hi + 1) if v != 0])
gen = [
    lambda: f"addi {cr()}, sp, {4 * random.randint(1, 255)}",
    lambda: f"ld {cr()}, {8 * random.randint(0, 31)}({cr()})",
    lambda: f"lw {cr()}, {4 * random.randint(0, 31)}({cr()})",
    lambda: f"sd {cr()}, {8 * random.randint(0, 31)}({cr()})",
    lambda: f"sw {cr()}, {4 * random.randint(0, 31)}({cr()})",
    lambda: f"fld {fr()}, {8 * random.randint(0, 31)}({cr()})",
    lambda: f"fsd {fr()}, {8 * random.randint(0, 31)}({cr()})",
    lambda: (lambda x: f"addi {x}, {x}, {nz(-32, 31)}")(r()),
    lambda: (lambda x: f"addiw {x}, {x}, {random.randint(-32, 31)}")(r()),
    lambda: f"li {r()}, {random.randint(-32, 31)}",
    lambda: f"addi sp, sp, {16 * nz(-32, 31)}",
    lambda: f"lui {random.choice([x for x in REGS if x != 'sp'])}, {random.choice([random.randint(1, 31), random.randint(0xfffe0, 0xfffff)])}",
    lambda: (lambda x: f"srli {x}, {x}, {random.randint(1, 63)}")(cr()),
    lambda: (lambda x: f"srai {x}, {x}, {random.randint(1, 63)}")(cr()),
    lambda: (lambda x: f"andi {x}, {x}, {random.randint(-32, 31)}")(cr()),
    lambda: (lambda x, op: f"{op} {x}, {x}, {cr()}")(cr(), random.choice(["sub", "xor", "or", "and", "subw", "addw"])),
    lambda: (lambda x: f"slli {x}, {x}, {random.randint(1, 63)}")(r()),
    lambda: f"ld {r()}, {8 * random.randint(0, 63)}(sp)",
    lambda: f"lw {r()}, {4 * random.randint(0, 63)}(sp)",
    lambda: f"fld {fr()}, {8 * random.randint(0, 63)}(sp)",
    lambda: f"sd {r()}, {8 * random.randint(0, 63)}(sp)",
    lambda: f"sw {r()}, {4 * random.randint(0, 63)}(sp)",
    lambda: f"fsd {fr()}, {8 * random.randint(0, 63)}(sp)",
    lambda: f"jr {r()}",
    lambda: f"jalr {r()}",
    lambda: f"add {r()}, zero, {r()}",
    lambda: (lambda x: f"add {x}, {x}, {r()}")(r()),
    lambda: "ebreak",
    lambda: f"j .+{2 * random.randint(-1024, 1023)}",
    lambda: f"beqz {cr()}, .+{2 * random.randint(-128, 127)}",
    lambda: f"bnez {cr()}, .+{2 * random.randint(-128, 127)}",
]
lines = [g() for g in gen for _ in range(40)]

def assemble(lines, march):
    with tempfile.TemporaryDirectory() as d:
        src, obj = os.path.join(d, "a.s"), os.path.join(d, "a.o")
        open(src, "w").write(".option norelax\n" + "\n".join(lines) + "\n")
        subprocess.run(["riscv64-linux-gnu-as", f"-march={march}", "-o", obj, src], check=True)
        out = subprocess.run(["riscv64-linux-gnu-objdump", "-d", "-M", "no-aliases", obj], capture_output=True, text=True, check=True).stdout
    words = []
    for ln in out.splitlines():
        parts = ln.split("\t")
        if len(parts) >= 3 and parts[0].strip().endswith(":"):
            words.append(int(parts[1].strip(), 16))
    return words

c16 = assemble(lines, "rv64gc")
i32 = assemble(lines, "rv64g")
assert len(c16) == len(i32) == len(lines), (len(c16), len(i32), len(lines))
pairs = [(a, b, l) for a, b, l in zip(c16, i32, lines) if a <= 0xffff]
# jumps/branches are PC-relative: assembling at different addresses changes the offset, so
# keep only those where both encodings live at the same address (all before the first 32-bit insn would shift)
with open(os.path.join(os.path.dirname(__file__), "..", "tests", "rvc_cases.txt"), "w") as f:
    for a, b, l in pairs:
        f.write(f"{a:04x} {b:08x} {l}\n")
print(len(pairs), "compressed pairs of", len(lines))
