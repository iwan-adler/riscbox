//! Flattened Device Tree builder. Linux learns about the machine (RAM size,
//! CPU features, where the UART and interrupt controller live, the kernel
//! command line) from this binary blob, so it is generated at boot rather
//! than compiled by `dtc`.

const FDT_BEGIN_NODE: u32 = 1;
const FDT_END_NODE: u32 = 2;
const FDT_PROP: u32 = 3;
const FDT_END: u32 = 9;

#[derive(Default)]
pub struct Fdt {
    structs: Vec<u8>,
    strings: Vec<u8>,
}

pub enum Val<'a> {
    Empty,
    U32(&'a [u32]),
    U64(&'a [u64]),
    Str(&'a str),
    Strs(&'a [&'a str]),
}

impl Fdt {
    fn u32(&mut self, v: u32) {
        self.structs.extend_from_slice(&v.to_be_bytes());
    }
    fn pad(&mut self) {
        while self.structs.len() % 4 != 0 {
            self.structs.push(0);
        }
    }
    pub fn begin(&mut self, name: &str) {
        self.u32(FDT_BEGIN_NODE);
        self.structs.extend_from_slice(name.as_bytes());
        self.structs.push(0);
        self.pad();
    }
    pub fn end(&mut self) {
        self.u32(FDT_END_NODE);
    }
    fn name_off(&mut self, name: &str) -> u32 {
        // reuse an existing string if present
        let needle: Vec<u8> = name.bytes().chain(std::iter::once(0)).collect();
        if let Some(p) = self.strings.windows(needle.len()).position(|w| w == needle.as_slice()) {
            if p == 0 || self.strings[p - 1] == 0 {
                return p as u32;
            }
        }
        let off = self.strings.len() as u32;
        self.strings.extend_from_slice(&needle);
        off
    }
    pub fn prop(&mut self, name: &str, v: Val) {
        let data: Vec<u8> = match v {
            Val::Empty => vec![],
            Val::U32(xs) => xs.iter().flat_map(|x| x.to_be_bytes()).collect(),
            Val::U64(xs) => xs.iter().flat_map(|x| x.to_be_bytes()).collect(),
            Val::Str(s) => s.bytes().chain(std::iter::once(0)).collect(),
            Val::Strs(ss) => ss.iter().flat_map(|s| s.bytes().chain(std::iter::once(0))).collect(),
        };
        let off = self.name_off(name);
        self.u32(FDT_PROP);
        self.u32(data.len() as u32);
        self.u32(off);
        self.structs.extend_from_slice(&data);
        self.pad();
    }
    pub fn finish(mut self) -> Vec<u8> {
        self.u32(FDT_END);
        let header_len = 40u32;
        let rsv_len = 16u32; // one empty memory reservation entry
        let off_struct = header_len + rsv_len;
        let off_strings = off_struct + self.structs.len() as u32;
        let total = off_strings + self.strings.len() as u32;
        let mut out = Vec::with_capacity(total as usize);
        for v in [0xd00dfeed, total, off_struct, off_strings, header_len, 17, 16, 0, self.strings.len() as u32, self.structs.len() as u32] {
            out.extend_from_slice(&u32::to_be_bytes(v));
        }
        out.extend_from_slice(&[0u8; 16]);
        out.extend_from_slice(&self.structs);
        out.extend_from_slice(&self.strings);
        out
    }
}

pub struct BootInfo<'a> {
    pub ram_base: u64,
    pub ram_size: u64,
    pub bootargs: &'a str,
    pub initrd: Option<(u64, u64)>,
    pub timebase: u32,
}

pub fn build(b: &BootInfo) -> Vec<u8> {
    use Val::*;
    let mut f = Fdt::default();
    f.begin("");
    f.prop("#address-cells", U32(&[2]));
    f.prop("#size-cells", U32(&[2]));
    f.prop("compatible", Str("riscbox,virt"));
    f.prop("model", Str("riscbox"));

    f.begin("chosen");
    f.prop("bootargs", Str(b.bootargs));
    f.prop("stdout-path", Str("/soc/serial@10000000"));
    if let Some((s, e)) = b.initrd {
        f.prop("linux,initrd-start", U64(&[s]));
        f.prop("linux,initrd-end", U64(&[e]));
    }
    f.end();

    f.begin(&format!("memory@{:x}", b.ram_base));
    f.prop("device_type", Str("memory"));
    f.prop("reg", U64(&[b.ram_base, b.ram_size]));
    f.end();

    f.begin("cpus");
    f.prop("#address-cells", U32(&[1]));
    f.prop("#size-cells", U32(&[0]));
    f.prop("timebase-frequency", U32(&[b.timebase]));
    f.begin("cpu@0");
    f.prop("device_type", Str("cpu"));
    f.prop("reg", U32(&[0]));
    f.prop("status", Str("okay"));
    f.prop("compatible", Str("riscv"));
    f.prop("riscv,isa", Str("rv64imafdc_zicsr_zifencei"));
    f.prop("riscv,isa-base", Str("rv64i"));
    f.prop("riscv,isa-extensions", Strs(&["i", "m", "a", "f", "d", "c", "zicsr", "zifencei"]));
    f.prop("mmu-type", Str("riscv,sv39"));
    f.begin("interrupt-controller");
    f.prop("#interrupt-cells", U32(&[1]));
    f.prop("interrupt-controller", Empty);
    f.prop("compatible", Str("riscv,cpu-intc"));
    f.prop("phandle", U32(&[1]));
    f.end();
    f.end();
    f.end();

    f.begin("soc");
    f.prop("#address-cells", U32(&[2]));
    f.prop("#size-cells", U32(&[2]));
    f.prop("compatible", Str("simple-bus"));
    f.prop("ranges", Empty);

    f.begin("plic@c000000");
    f.prop("compatible", Strs(&["sifive,plic-1.0.0", "riscv,plic0"]));
    f.prop("reg", U64(&[0x0c00_0000, 0x40_0000]));
    f.prop("#interrupt-cells", U32(&[1]));
    f.prop("#address-cells", U32(&[0]));
    f.prop("interrupt-controller", Empty);
    f.prop("riscv,ndev", U32(&[31]));
    f.prop("interrupts-extended", U32(&[1, 11, 1, 9])); // M external, S external
    f.prop("phandle", U32(&[2]));
    f.end();

    f.begin("serial@10000000");
    f.prop("compatible", Str("ns16550a"));
    f.prop("reg", U64(&[0x1000_0000, 0x100]));
    f.prop("clock-frequency", U32(&[3_686_400]));
    f.prop("interrupts", U32(&[10]));
    f.prop("interrupt-parent", U32(&[2]));
    f.end();

    f.end(); // soc
    f.end(); // root
    f.finish()
}
