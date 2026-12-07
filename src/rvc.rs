//! The "C" extension: expand each 16-bit compressed instruction into the
//! equivalent 32-bit instruction, so the executor only has one decoder.
//! Returns 0 for illegal encodings.

#[inline]
fn r(x: u16) -> u32 {
    // 3-bit register field -> x8..x15
    (x as u32 & 7) + 8
}

fn i_type(imm: u32, rs1: u32, f3: u32, rd: u32, op: u32) -> u32 {
    ((imm & 0xfff) << 20) | (rs1 << 15) | (f3 << 12) | (rd << 7) | op
}
fn s_type(imm: u32, rs2: u32, rs1: u32, f3: u32, op: u32) -> u32 {
    (((imm >> 5) & 0x7f) << 25) | (rs2 << 20) | (rs1 << 15) | (f3 << 12) | ((imm & 0x1f) << 7) | op
}
fn r_type(f7: u32, rs2: u32, rs1: u32, f3: u32, rd: u32, op: u32) -> u32 {
    (f7 << 25) | (rs2 << 20) | (rs1 << 15) | (f3 << 12) | (rd << 7) | op
}
fn b_type(imm: u32, rs2: u32, rs1: u32, f3: u32) -> u32 {
    (((imm >> 12) & 1) << 31) | (((imm >> 5) & 0x3f) << 25) | (rs2 << 20) | (rs1 << 15) | (f3 << 12) | (((imm >> 1) & 0xf) << 8) | (((imm >> 11) & 1) << 7) | 0x63
}
fn j_type(imm: u32, rd: u32) -> u32 {
    (((imm >> 20) & 1) << 31) | (((imm >> 1) & 0x3ff) << 21) | (((imm >> 11) & 1) << 20) | (((imm >> 12) & 0xff) << 12) | (rd << 7) | 0x6f
}
fn sx(v: u32, bits: u32) -> u32 {
    (((v << (32 - bits)) as i32) >> (32 - bits)) as u32
}
fn bit(x: u16, b: u32) -> u32 {
    (x as u32 >> b) & 1
}
fn bits(x: u16, hi: u32, lo: u32) -> u32 {
    (x as u32 >> lo) & ((1 << (hi - lo + 1)) - 1)
}

pub fn expand(c: u16) -> u32 {
    let op = c & 3;
    let f3 = bits(c, 15, 13);
    let rd = bits(c, 11, 7);
    let rs2 = bits(c, 6, 2);
    match (op, f3) {
        (0, 0) => {
            // C.ADDI4SPN
            let imm = (bits(c, 10, 7) << 6) | (bits(c, 12, 11) << 4) | (bit(c, 5) << 3) | (bit(c, 6) << 2);
            if imm == 0 {
                return 0;
            }
            i_type(imm, 2, 0, r(c >> 2), 0x13)
        }
        (0, 1) => i_type((bits(c, 12, 10) << 3) | (bits(c, 6, 5) << 6), r(c >> 7), 3, r(c >> 2), 0x07), // C.FLD
        (0, 2) => i_type((bits(c, 12, 10) << 3) | (bit(c, 6) << 2) | (bit(c, 5) << 6), r(c >> 7), 2, r(c >> 2), 0x03), // C.LW
        (0, 3) => i_type((bits(c, 12, 10) << 3) | (bits(c, 6, 5) << 6), r(c >> 7), 3, r(c >> 2), 0x03), // C.LD
        (0, 5) => s_type((bits(c, 12, 10) << 3) | (bits(c, 6, 5) << 6), r(c >> 2), r(c >> 7), 3, 0x27), // C.FSD
        (0, 6) => s_type((bits(c, 12, 10) << 3) | (bit(c, 6) << 2) | (bit(c, 5) << 6), r(c >> 2), r(c >> 7), 2, 0x23), // C.SW
        (0, 7) => s_type((bits(c, 12, 10) << 3) | (bits(c, 6, 5) << 6), r(c >> 2), r(c >> 7), 3, 0x23), // C.SD
        (1, 0) => i_type(sx((bit(c, 12) << 5) | rs2, 6), rd, 0, rd, 0x13), // C.ADDI / C.NOP
        (1, 1) => {
            // C.ADDIW
            if rd == 0 {
                return 0;
            }
            i_type(sx((bit(c, 12) << 5) | rs2, 6), rd, 0, rd, 0x1b)
        }
        (1, 2) => i_type(sx((bit(c, 12) << 5) | rs2, 6), 0, 0, rd, 0x13), // C.LI
        (1, 3) => {
            if rd == 2 {
                // C.ADDI16SP
                let imm = sx(
                    (bit(c, 12) << 9) | (bit(c, 6) << 4) | (bit(c, 5) << 6) | (bits(c, 4, 3) << 7) | (bit(c, 2) << 5),
                    10,
                );
                if imm == 0 {
                    return 0;
                }
                i_type(imm, 2, 0, 2, 0x13)
            } else {
                // C.LUI
                let imm = sx((bit(c, 12) << 17) | (rs2 << 12), 18);
                if imm == 0 {
                    return 0;
                }
                (imm & 0xffff_f000) | (rd << 7) | 0x37
            }
        }
        (1, 4) => {
            let rd = r(c >> 7);
            let sh = (bit(c, 12) << 5) | rs2;
            match bits(c, 11, 10) {
                0 => i_type(sh, rd, 5, rd, 0x13),                   // C.SRLI
                1 => i_type(sh | 0x400, rd, 5, rd, 0x13),           // C.SRAI
                2 => i_type(sx((bit(c, 12) << 5) | rs2, 6), rd, 7, rd, 0x13), // C.ANDI
                _ => {
                    let rs2 = r(c >> 2);
                    match (bit(c, 12), bits(c, 6, 5)) {
                        (0, 0) => r_type(0x20, rs2, rd, 0, rd, 0x33), // C.SUB
                        (0, 1) => r_type(0, rs2, rd, 4, rd, 0x33),    // C.XOR
                        (0, 2) => r_type(0, rs2, rd, 6, rd, 0x33),    // C.OR
                        (0, 3) => r_type(0, rs2, rd, 7, rd, 0x33),    // C.AND
                        (1, 0) => r_type(0x20, rs2, rd, 0, rd, 0x3b), // C.SUBW
                        (1, 1) => r_type(0, rs2, rd, 0, rd, 0x3b),    // C.ADDW
                        _ => 0,
                    }
                }
            }
        }
        (1, 5) => {
            // C.J
            let imm = sx(
                (bit(c, 12) << 11) | (bit(c, 11) << 4) | (bits(c, 10, 9) << 8) | (bit(c, 8) << 10) | (bit(c, 7) << 6) | (bit(c, 6) << 7) | (bits(c, 5, 3) << 1) | (bit(c, 2) << 5),
                12,
            );
            j_type(imm, 0)
        }
        (1, 6) | (1, 7) => {
            // C.BEQZ / C.BNEZ
            let imm = sx((bit(c, 12) << 8) | (bits(c, 11, 10) << 3) | (bits(c, 6, 5) << 6) | (bits(c, 4, 3) << 1) | (bit(c, 2) << 5), 9);
            b_type(imm, 0, r(c >> 7), if f3 == 6 { 0 } else { 1 })
        }
        (2, 0) => i_type((bit(c, 12) << 5) | rs2, rd, 1, rd, 0x13), // C.SLLI
        (2, 1) => i_type((bit(c, 12) << 5) | (bits(c, 6, 5) << 3) | (bits(c, 4, 2) << 6), 2, 3, rd, 0x07), // C.FLDSP
        (2, 2) => {
            if rd == 0 {
                return 0;
            }
            i_type((bit(c, 12) << 5) | (bits(c, 6, 4) << 2) | (bits(c, 3, 2) << 6), 2, 2, rd, 0x03) // C.LWSP
        }
        (2, 3) => {
            if rd == 0 {
                return 0;
            }
            i_type((bit(c, 12) << 5) | (bits(c, 6, 5) << 3) | (bits(c, 4, 2) << 6), 2, 3, rd, 0x03) // C.LDSP
        }
        (2, 4) => match (bit(c, 12), rd, rs2) {
            (0, 0, _) => 0,
            (0, _, 0) => i_type(0, rd, 0, 0, 0x67),          // C.JR
            (0, _, _) => r_type(0, rs2, 0, 0, rd, 0x33),     // C.MV
            (1, 0, 0) => 0x0010_0073,                        // C.EBREAK
            (1, _, 0) => i_type(0, rd, 0, 1, 0x67),          // C.JALR
            (1, _, _) => r_type(0, rs2, rd, 0, rd, 0x33),    // C.ADD
            _ => 0,
        },
        (2, 5) => s_type((bits(c, 12, 10) << 3) | (bits(c, 9, 7) << 6), rs2, 2, 3, 0x27), // C.FSDSP
        (2, 6) => s_type((bits(c, 12, 9) << 2) | (bits(c, 8, 7) << 6), rs2, 2, 2, 0x23),  // C.SWSP
        (2, 7) => s_type((bits(c, 12, 10) << 3) | (bits(c, 9, 7) << 6), rs2, 2, 3, 0x23), // C.SDSP
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::expand;
    #[test]
    fn known_encodings() {
        // values cross-checked against the GNU assembler
        assert_eq!(expand(0x4501), 0x00000513); // c.li a0,0      -> addi a0,zero,0
        assert_eq!(expand(0x1141), 0xff010113); // c.addi sp,-16  -> addi sp,sp,-16
        assert_eq!(expand(0xe406), 0x00113423); // c.sdsp ra,8(sp)
        assert_eq!(expand(0x60a2), 0x00813083); // c.ldsp ra,8(sp)
        assert_eq!(expand(0x8082), 0x00008067); // c.jr ra (ret)
        assert_eq!(expand(0x852e), 0x00b00533); // c.mv a0,a1
        assert_eq!(expand(0x0000), 0);          // illegal
    }
}
