#!/usr/bin/env bash
# Construye la imagen de arranque de Nuvarok: imagen/nuvarok.img
#
# La imagen es un disco GPT con una sola partición de sistema EFI (FAT32):
#   \EFI\BOOT\BOOTX64.EFI     cargador UEFI (arranque)
#   \NUVAROK\NUCLEO.ELF       núcleo
#   \NUVAROK\PROGRAMAS\*      programas del paquete de arranque (inicio primero;
#                             además el cargador dinámico y su prueba)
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
    cargo build --profile "$perfil" -p inicio -p cargador-dinamico --target x86_64-unknown-none \
    --target-dir target/usuario

usuario="target/usuario/x86_64-unknown-none/$perfil"

echo "== prueba del cargador dinámico"
# Primero la biblioteca compartida: el programa se enlaza contra ella.
RUSTFLAGS="$banderas_comunes" \
    cargo build --profile "$perfil" -p prueba-dinamica-biblioteca --target x86_64-unknown-none \
    --target-dir target/usuario
NUVAROK_LIBPRUEBA="$raiz/$usuario/libprueba" RUSTFLAGS="$banderas_comunes" \
    cargo build --profile "$perfil" -p prueba-dinamica --target x86_64-unknown-none \
    --target-dir target/usuario

efi="target/arranque/x86_64-unknown-uefi/$perfil/arranque.efi"
nucleo="target/nucleo/x86_64-unknown-none/$perfil/nucleo"
inicio="$usuario/inicio"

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
# Los nombres son los que piden PT_INTERP y DT_NEEDED del programa de prueba.
mcopy -i "$part" "$usuario/cargador-dinamico" ::/NUVAROK/PROGRAMAS/cargador-dinamico.elf
mcopy -i "$part" "$usuario/libprueba" ::/NUVAROK/PROGRAMAS/libprueba.so
mcopy -i "$part" "$usuario/prueba-dinamica" ::/NUVAROK/PROGRAMAS/prueba-dinamica.elf

echo "== listo: $raiz/$img"
