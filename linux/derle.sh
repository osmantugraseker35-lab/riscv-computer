#!/usr/bin/env bash
# Makinenin içinde çalışacak her şeyi kaynaktan derler: OpenSBI, Linux ve disk görüntüsü.
#
#   linux/derle.sh <çalışma klasörü> <çıktı klasörü>
#
# Ubuntu 24.04'te gerekenler: gcc-riscv64-linux-gnu qemu-user-static flex bison bc libelf-dev libssl-dev
set -euo pipefail

burasi=$(cd "$(dirname "$0")" && pwd)
source "$burasi/surumler.sh"
mkdir -p "$1/arsiv" "$2"
is=$(cd "$1" && pwd)
cikti=$(cd "$2" && pwd)
arsiv=$is/arsiv
kok=$is/kok
musl=$is/musl
yap=(make -s -j"$(nproc)")
export CROSS_COMPILE=riscv64-linux-gnu-
export SOURCE_DATE_EPOCH=1767225600 KBUILD_BUILD_TIMESTAMP=@1767225600 KBUILD_BUILD_USER=kirmik KBUILD_BUILD_HOST=kirmik
mimari="-march=rv64gc -mabi=lp64d"

indir() {
    [ -f "$arsiv/$1" ] || curl -fsSL --retry 5 -o "$arsiv/$1" "$2"
    [ -z "${3:-}" ] || echo "$3  $arsiv/$1" | sha256sum -c --quiet
    mkdir -p "$is/${4:?}"
    tar xf "$arsiv/$1" -C "$is/$4" --strip-components=1
}

indir "opensbi-$OPENSBI.tar.gz" "https://github.com/riscv-software-src/opensbi/archive/refs/tags/v$OPENSBI.tar.gz" "" opensbi
indir "linux-$LINUX.tar.xz" "https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-$LINUX.tar.xz" "$LINUX_OZET" linux
indir "busybox-$BUSYBOX.tar.bz2" "https://busybox.net/downloads/busybox-$BUSYBOX.tar.bz2" "$BUSYBOX_OZET" busybox
indir "musl-$MUSL.tar.gz" "https://musl.libc.org/releases/musl-$MUSL.tar.gz" "" muslc
indir "tinycc-$TCC.tar.gz" "https://github.com/TinyCC/tinycc/archive/$TCC.tar.gz" "" tcc

echo "== OpenSBI"
"${yap[@]}" -C "$is/opensbi" PLATFORM=generic PLATFORM_RISCV_ISA=rv64imafdc_zicsr_zifencei
cp "$is/opensbi/build/platform/generic/firmware/fw_dynamic.bin" "$cikti/"

echo "== Linux"
cd "$is/linux"
export ARCH=riscv
"${yap[@]}" tinyconfig
scripts/kconfig/merge_config.sh -m .config "$burasi/cekirdek.config" > /dev/null
"${yap[@]}" olddefconfig
# Bağımlılığı eksik kalan seçenek sessizce düşer.
eksik=$(grep '^CONFIG' "$burasi/cekirdek.config" | grep -vxFf .config || true)
[ -z "$eksik" ] || { echo "çekirdek ayarı tutmadı: $eksik"; exit 1; }
"${yap[@]}" Image
"${yap[@]}" headers_install INSTALL_HDR_PATH="$musl"
cp arch/riscv/boot/Image "$cikti/"
cp .config "$cikti/cekirdek.config"
grep -i " t " System.map > "$cikti/adlar.txt"
unset ARCH

echo "== musl"
cd "$is/muslc"
CC=${CROSS_COMPILE}gcc CFLAGS="$mimari -O2" ./configure --target=riscv64 --prefix="$musl" --syslibdir=/lib > /dev/null
"${yap[@]}"
"${yap[@]}" DESTDIR= install-headers install-libs install-tools syslibdir="$is/lib"
cc="$musl/bin/musl-gcc $mimari"

echo "== busybox"
cd "$is/busybox"
"${yap[@]}" defconfig > /dev/null
while IFS='=' read -r ad deger; do
    [ -n "$ad" ] || continue
    sed -i "/^$ad=/d;/^# $ad is not set/d" .config
    if [ "$deger" = n ]; then echo "# $ad is not set"; else echo "$ad=$deger"; fi >> .config
done < "$burasi/busybox.config"
(yes "" || true) | "${yap[@]}" oldconfig > /dev/null
"${yap[@]}" CC="$cc" busybox
rm -rf "$kok"
"${yap[@]}" CC="$cc" CONFIG_PREFIX="$kok" install > /dev/null

echo "== kök dosya sistemi"
mkdir -p "$kok"/{dev,proc,sys,tmp,lib,usr/lib,usr/include,mnt}
cp -r "$burasi/kok/." "$kok/"
chmod +x "$kok/etc/init.d/rcS"
cp "$musl"/lib/{libc.so,libc.a,crt1.o,crti.o,crtn.o,Scrt1.o} "$musl"/lib/lib{m,dl,rt,pthread,util}.a "$kok/usr/lib/"
ln -sf /usr/lib/libc.so "$kok/lib/ld-musl-riscv64.so.1"
cp -r "$musl/include/." "$kok/usr/include/"
rm -rf "$kok"/usr/include/{drm,misc,mtd,rdma,scsi,sound,video,xen}

echo "== tcc"
cd "$is/tcc"
# Derlenen tcc kendi kitaplığını da derler, bunu qemu-user çalıştırır.
export QEMU_LD_PREFIX=$is/oykunme
mkdir -p "$QEMU_LD_PREFIX/lib"
cp "$musl/lib/libc.so" "$QEMU_LD_PREFIX/lib/ld-musl-riscv64.so.1"
./configure --prefix=/usr --cc="$cc" --cpu=riscv64 --config-musl --extra-cflags=-O2 > /dev/null
"${yap[@]}" tcc libtcc1.a
make -s DESTDIR="$kok" install > /dev/null
rm -rf "$kok"/usr/share "$kok"/usr/lib/libtcc.a "$kok"/usr/include/libtcc.h
find "$kok/usr/bin/tcc" "$kok/usr/lib/libc.so" -exec "${CROSS_COMPILE}strip" --strip-unneeded {} +
"${CROSS_COMPILE}strip" --strip-debug "$kok"/usr/lib/*.a

echo "== disk"
sudo chown -R 0:0 "$kok"
sudo rm -f "$cikti/disk.img"
truncate -s 64M "$cikti/disk.img"
sudo mke2fs -q -t ext4 -O ^has_journal,^metadata_csum -m 0 -L kirmik -U 6b69726d-696b-4000-8000-000000000001 \
    -E hash_seed=6b69726d-696b-4000-8000-000000000001,lazy_itable_init=0,nodiscard -d "$kok" "$cikti/disk.img"
sudo chown "$(id -u)" "$cikti/disk.img"
du -sh "$kok" "$cikti"/*
