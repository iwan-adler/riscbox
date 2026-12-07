// Test environment for the official riscv-tests suite on riscbox.
// Tests run in S-mode at the kernel load address; pass/fail is reported
// through the SBI system-reset call: a0 = 0 on pass, (TESTNUM << 1) | 1 on fail.
#ifndef _ENV_RISCBOX_H
#define _ENV_RISCBOX_H

#define RVTEST_RV64U .macro init; .endm
#define RVTEST_RV32U .macro init; .endm
#define RVTEST_RV64UF .macro init; .endm
#define RVTEST_RV64UV .macro init; .endm
#define TESTNUM gp

#define RVTEST_CODE_BEGIN            \
        .section .text.init;         \
        .option norvc; .option rvc;  \
        .globl _start;               \
_start:                              \
        li t0, 0x6000; csrs sstatus, t0; /* enable the FPU */ \
        la t0, trap; csrw stvec, t0; \
        li TESTNUM, 0;               \
        init;

#define RVTEST_CODE_END              \
trap:   li a0, 0xdead; j report;     \
report: li a7, 0x53525354; ecall;    \
1:      j 1b;

#define RVTEST_PASS li a0, 0; li a7, 0x53525354; ecall;
#define RVTEST_FAIL fence; sll a0, TESTNUM, 1; or a0, a0, 1; li a7, 0x53525354; ecall;

#define EXTRA_DATA
#define RVTEST_DATA_BEGIN EXTRA_DATA .align 4; .global begin_signature; begin_signature:
#define RVTEST_DATA_END .align 4; .global end_signature; end_signature:
#endif
