//! Every compressed instruction must expand to exactly what the GNU assembler
//! emits for the same instruction without the C extension.
#[test]
fn rvc_matches_gnu_assembler() {
    let cases = include_str!("rvc_cases.txt");
    let mut n = 0;
    for line in cases.lines() {
        let mut it = line.splitn(3, ' ');
        let c = u16::from_str_radix(it.next().unwrap(), 16).unwrap();
        let w = u32::from_str_radix(it.next().unwrap(), 16).unwrap();
        let asm = it.next().unwrap();
        assert_eq!(riscbox::rvc::expand(c), w, "{asm}: {c:04x} expanded to {:08x}, expected {w:08x}", riscbox::rvc::expand(c));
        n += 1;
    }
    assert!(n > 1000);
}
