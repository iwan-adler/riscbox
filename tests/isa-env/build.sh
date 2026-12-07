#!/usr/bin/env bash
# Build the official riscv-tests ISA suites for riscbox.
#   tests/isa-env/build.sh /path/to/riscv-tests
set -euo pipefail
src=$1; here=$(cd "$(dirname "$0")" && pwd); out=$here/../isa
mkdir -p "$out"; rm -f "$out"/*.bin
for suite in rv64ui rv64um rv64ua rv64uf rv64ud rv64uc; do
  for t in "$src"/isa/$suite/*.S; do
    name=$suite-$(basename "$t" .S)
    riscv64-linux-gnu-gcc -march=rv64gc -mabi=lp64d -static -mcmodel=medany -fvisibility=hidden -Wl,--build-id=none -nostdlib -nostartfiles \
      -I "$here" -I "$src/isa/macros/scalar" -T "$here/link.ld" "$t" -o /tmp/$name.elf 2>/dev/null || { echo "skip $name"; continue; }
    riscv64-linux-gnu-objcopy -O binary /tmp/$name.elf "$out/$name.bin"
  done
done
ls "$out" | wc -l
