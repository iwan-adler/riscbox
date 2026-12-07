#!/usr/bin/env bash
# Build the guest: a static BusyBox userland packed into an initramfs that is
# embedded in a minimal RISC-V Linux kernel. Output: linux/Image
#
#   linux/build.sh <linux-source-dir> <busybox-dir>
#
# Needs a riscv64-linux-gnu cross compiler (Debian/Ubuntu: gcc-riscv64-linux-gnu).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
ksrc=$1; bb=$2
cross=riscv64-linux-gnu-
export KBUILD_BUILD_USER=riscbox KBUILD_BUILD_HOST=riscbox
out=$here/build; mkdir -p "$out"

# 1. BusyBox, static (busybox init is PID 1, so `poweroff` and `reboot` work)
if [ ! -x "$bb/busybox" ]; then
  make -C "$bb" ARCH=riscv CROSS_COMPILE=$cross defconfig
  sed -i -e 's/# CONFIG_STATIC is not set/CONFIG_STATIC=y/' -e 's/CONFIG_TC=y/# CONFIG_TC is not set/' "$bb/.config"
  make -C "$bb" -j"$(nproc)" ARCH=riscv CROSS_COMPILE=$cross
fi

# 2. initramfs description (gen_init_cpio format: no root needed for device nodes)
list=$out/initramfs.list
{
  echo "dir /dev 755 0 0"; echo "nod /dev/console 600 0 0 c 5 1"; echo "nod /dev/null 666 0 0 c 1 3"
  for d in bin sbin usr usr/bin usr/sbin proc sys tmp root etc; do echo "dir /$d 755 0 0"; done
  echo "file /bin/busybox $bb/busybox 755 0 0"
  echo "slink /init /bin/busybox 777 0 0"
  echo "file /etc/rc $here/rootfs/rc 755 0 0"
  echo "file /etc/inittab $here/rootfs/inittab 644 0 0"
  echo "file /etc/profile $here/rootfs/profile 644 0 0"
  echo "file /etc/passwd $here/rootfs/passwd 644 0 0"
  echo "file /etc/group $here/rootfs/group 644 0 0"
  echo "file /etc/motd $here/rootfs/motd 644 0 0"
  echo "file /root/primes.sh $here/rootfs/primes.sh 755 0 0"
  echo "slink /bin/sh busybox 777 0 0"
  for app in $("$here/../tools/busybox-applets.sh" "$bb"); do
    [ "$app" = /bin/sh ] && continue
    echo "slink $app /bin/busybox 777 0 0"
  done
} > "$list"

# 3. kernel: tinyconfig + exactly what the emulated machine needs
make -C "$ksrc" O="$out/kernel" ARCH=riscv CROSS_COMPILE=$cross tinyconfig >/dev/null
cfg="$ksrc/scripts/config --file $out/kernel/.config"
$cfg -e 64BIT -e MMU -e FPU -e RISCV_ISA_C -d RISCV_ISA_V -d RISCV_ISA_ZICBOM -d RISCV_ISA_ZICBOZ \
     -d RISCV_ISA_SVPBMT -d RISCV_ISA_SVNAPOT -d RISCV_ISA_ZBB -d EFI -d SMP -e NONPORTABLE \
     -e RISCV_SBI -e RISCV_TIMER -e SIFIVE_PLIC -e PRINTK -e PRINTK_TIME -e TTY -e SERIAL_8250 \
     -e SERIAL_8250_CONSOLE -e SERIAL_OF_PLATFORM -e SERIAL_EARLYCON_RISCV_SBI -e BLK_DEV_INITRD \
     --set-str INITRAMFS_SOURCE "$list" -e BINFMT_ELF -e BINFMT_SCRIPT -e PROC_FS -e SYSFS -e DEVTMPFS \
     -e DEVTMPFS_MOUNT -e TMPFS -e FUTEX -e EPOLL -e SIGNALFD -e TIMERFD -e EVENTFD -e POSIX_TIMERS \
     -e MULTIUSER -e UNIX98_PTYS -e PROC_SYSCTL -e CC_OPTIMIZE_FOR_SIZE -d RD_GZIP -d RD_BZIP2 -d RD_LZMA \
     -d RD_XZ -d RD_LZO -d RD_LZ4 -d RD_ZSTD -d VECTOR -d MODULES -d KERNEL_MODE_NEON
make -C "$ksrc" O="$out/kernel" ARCH=riscv CROSS_COMPILE=$cross olddefconfig >/dev/null
make -C "$ksrc" O="$out/kernel" ARCH=riscv CROSS_COMPILE=$cross -j"$(nproc)" Image
cp "$out/kernel/arch/riscv/boot/Image" "$here/Image"
ls -la "$here/Image"
