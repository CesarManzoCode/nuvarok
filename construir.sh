#!/usr/bin/env bash
# Construye la imagen de arranque de Nuvarok: imagen/nuvarok.img
#
# La imagen es un disco GPT con una sola partición de sistema EFI (FAT32):
#   \EFI\BOOT\BOOTX64.EFI     cargador UEFI (arranque)
#   \NUVAROK\NUCLEO.ELF       núcleo
#   \NUVAROK\PROGRAMAS\*.ELF  programas del paquete de arranque (inicio primero;
#                             después los servicios que inicio carga, como
#                             POLITICA-ENERGIA.ELF)
#
# Solo usa herramientas del sistema anfitrión: cargo, sfdisk y mtools.
set -euo pipefail

raiz="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$raiz"

perfil=release
banderas_comunes="-C force-frame-pointers=yes"

echo "== cargador UEFI"
RUSTFLAGS="$banderas_comunes" \
    cargo build --profile "$perfil" -p arranque --target x86_64-unknown-uefi \
    --target-dir target/arranque

echo "== núcleo"
RUSTFLAGS="$banderas_comunes -C code-model=kernel" \
    cargo build --profile "$perfil" -p nucleo --target x86_64-unknown-none \
    --target-dir target/nucleo

echo "== programas"
RUSTFLAGS="$banderas_comunes" \
    cargo build --profile "$perfil" -p inicio -p politica-energia --target x86_64-unknown-none \
    --target-dir target/usuario

efi="target/arranque/x86_64-unknown-uefi/$perfil/arranque.efi"
nucleo="target/nucleo/x86_64-unknown-none/$perfil/nucleo"
inicio="target/usuario/x86_64-unknown-none/$perfil/inicio"
politica_energia="target/usuario/x86_64-unknown-none/$perfil/politica-energia"

echo "== imagen"
mkdir -p imagen
img="imagen/nuvarok.img"
rm -f "$img"
# 1 MiB de cabecera GPT + 128 MiB de partición + 1 MiB para la GPT de respaldo.
truncate -s 130M "$img"
sectores_particion=$((128 * 1024 * 1024 / 512))
sfdisk --quiet "$img" <<GPT
label: gpt
start=2048, size=$sectores_particion, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name="NUVAROK"
GPT

part="$img@@1M"
export MTOOLS_SKIP_CHECK=1
mformat -i "$part" -F -T "$sectores_particion" -h 64 -s 32 -v NUVAROK ::
mmd -i "$part" ::/EFI ::/EFI/BOOT ::/NUVAROK ::/NUVAROK/PROGRAMAS
mcopy -i "$part" "$efi" ::/EFI/BOOT/BOOTX64.EFI
mcopy -i "$part" "$nucleo" ::/NUVAROK/NUCLEO.ELF
mcopy -i "$part" "$inicio" ::/NUVAROK/PROGRAMAS/INICIO.ELF
mcopy -i "$part" "$politica_energia" ::/NUVAROK/PROGRAMAS/POLITICA-ENERGIA.ELF

echo "== listo: $raiz/$img"
