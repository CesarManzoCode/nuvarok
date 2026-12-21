#!/usr/bin/env bash
# Construye la imagen de arranque de Nuvarok: imagen/nuvarok.img
#
# La imagen es un disco GPT con una sola partición de sistema EFI (FAT32):
#   \EFI\BOOT\BOOTX64.EFI     cargador UEFI (arranque)
#   \NUVAROK\NUCLEO.ELF       núcleo
#   \NUVAROK\PROGRAMAS\*      programas del paquete de arranque (inicio primero;
#                             después los servicios que inicio carga, como
#                             POLITICA-ENERGIA.ELF, ADMINISTRADOR.ELF,
#                             DISCO.ELF, HIBERNAR.ELF, SONIDO.ELF, RED.ELF, ARCHIVOS.ELF, USB.ELF,
#                             ANFITRION.ELF y DEPURACION-RED.ELF, el
#                             cargador dinámico y su prueba)
#   \NUVAROK\PROGRAMAS\FAT*.IMG imágenes FAT12, FAT16 y FAT32 de prueba, que
#                             inicio monta sobre un disco en memoria
#   \NUVAROK\PROGRAMAS\NTFS.IMG imagen NTFS de prueba (hecha por usuario/ntfs
#                             con herramientas/crear-imagen-ntfs), que inicio
#                             monta sobre un disco en memoria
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
# Protector de pila del compilador (canarios) solo para el núcleo: la opción
# `-Z stack-protector` es inestable en rustc 1.98.1, por eso RUSTC_BOOTSTRAP=1
# (solo en esta orden). `--cfg nuvarok_protector_pila` le dice al núcleo que
# está compilado con él (seguridad::canario).
RUSTC_BOOTSTRAP=1 \
RUSTFLAGS="$banderas_comunes -C code-model=kernel -Z stack-protector=strong --cfg nuvarok_protector_pila" \
    cargo build --profile "$perfil" -p nucleo --target x86_64-unknown-none \
    --target-dir target/nucleo

echo "== programas"
RUSTFLAGS="$banderas_comunes" \
    cargo build --profile "$perfil" -p inicio -p politica-energia -p administrador -p disco -p hibernar -p sonido -p red -p archivos -p usb -p anfitrion -p depuracion-red -p cargador-dinamico --target x86_64-unknown-none \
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
politica_energia="$usuario/politica-energia"
administrador="$usuario/administrador"
disco="$usuario/disco"
hibernar="$usuario/hibernar"
sonido="$usuario/sonido"
red="$usuario/red"
archivos="$usuario/archivos"
usb="$usuario/usb"
anfitrion="$usuario/anfitrion"
depuracion_red="$usuario/depuracion-red"

echo "== imágenes FAT de prueba"
# Volúmenes pequeños con archivos conocidos para la prueba de usuario/fat en
# inicio. Viajan como archivos del paquete de arranque; nunca son un disco.
export MTOOLS_SKIP_CHECK=1
fat_dir="target/fat-prueba"
rm -rf "$fat_dir"
mkdir -p "$fat_dir/contenido"
printf 'Nuvarok: volumen FAT de prueba.\n' > "$fat_dir/contenido/leeme.txt"
printf 'contenido del archivo de nombre largo\n' > "$fat_dir/contenido/largo.txt"
seq -f "linea %05g" 0 1999 > "$fat_dir/contenido/lineas.txt"
: > "$fat_dir/contenido/vacio.dat"
# imagen_fat <archivo> <MiB> <sectores por clúster> <etiqueta> [opciones de mformat]
imagen_fat() {
    local archivo="$fat_dir/$1" mib=$2 cluster=$3 etiqueta=$4
    shift 4
    truncate -s "${mib}M" "$archivo"
    mformat -i "$archivo" "$@" -T $((mib * 2048)) -h 4 -s 32 -c "$cluster" -v "$etiqueta" ::
    mcopy -i "$archivo" "$fat_dir/contenido/leeme.txt" ::/LEEME.TXT
    mmd -i "$archivo" "::/Documentos con nombre largo"
    mcopy -i "$archivo" "$fat_dir/contenido/largo.txt" \
        "::/Documentos con nombre largo/Archivo de prueba con un nombre bastante largo.txt"
    mcopy -i "$archivo" "$fat_dir/contenido/lineas.txt" "::/Documentos con nombre largo/lineas.txt"
    mcopy -i "$archivo" "$fat_dir/contenido/vacio.dat" ::/VACIO.DAT
}
# Cantidades de clústeres: FAT12 < 4085 ≤ FAT16 < 65525 ≤ FAT32.
imagen_fat fat12.img 1 4 PRUEBA12
imagen_fat fat16.img 8 2 PRUEBA16
imagen_fat fat32.img 34 1 PRUEBA32 -F

echo "== imagen NTFS de prueba"
# Un volumen NTFS con archivos conocidos, hecho por la misma pieza usuario/ntfs
# (su formateador y su escritor) con una herramienta del lado de Arch. Antes de
# escribirlo, la herramienta lo revisa, lo desmonta, lo monta y lo vuelve a leer.
# Viaja como archivo del paquete de arranque; nunca es un disco.
cargo build --release --manifest-path herramientas/crear-imagen-ntfs/Cargo.toml \
    --target-dir target/herramientas
mkdir -p target/ntfs-prueba
target/herramientas/release/crear-imagen-ntfs target/ntfs-prueba/ntfs.img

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
mformat -i "$part" -F -T "$sectores_particion" -h 64 -s 32 -v NUVAROK ::
mmd -i "$part" ::/EFI ::/EFI/BOOT ::/NUVAROK ::/NUVAROK/PROGRAMAS
mcopy -i "$part" "$efi" ::/EFI/BOOT/BOOTX64.EFI
mcopy -i "$part" "$nucleo" ::/NUVAROK/NUCLEO.ELF
mcopy -i "$part" "$inicio" ::/NUVAROK/PROGRAMAS/INICIO.ELF
for f in fat12 fat16 fat32; do
    mcopy -i "$part" "$fat_dir/$f.img" "::/NUVAROK/PROGRAMAS/${f^^}.IMG"
done
mcopy -i "$part" target/ntfs-prueba/ntfs.img ::/NUVAROK/PROGRAMAS/NTFS.IMG
mcopy -i "$part" "$politica_energia" ::/NUVAROK/PROGRAMAS/POLITICA-ENERGIA.ELF
mcopy -i "$part" "$administrador" ::/NUVAROK/PROGRAMAS/ADMINISTRADOR.ELF
mcopy -i "$part" "$disco" ::/NUVAROK/PROGRAMAS/DISCO.ELF
mcopy -i "$part" "$hibernar" ::/NUVAROK/PROGRAMAS/HIBERNAR.ELF
mcopy -i "$part" "$sonido" ::/NUVAROK/PROGRAMAS/SONIDO.ELF
mcopy -i "$part" "$red" ::/NUVAROK/PROGRAMAS/RED.ELF
mcopy -i "$part" "$archivos" ::/NUVAROK/PROGRAMAS/ARCHIVOS.ELF
mcopy -i "$part" "$usb" ::/NUVAROK/PROGRAMAS/USB.ELF
mcopy -i "$part" "$anfitrion" ::/NUVAROK/PROGRAMAS/ANFITRION.ELF
mcopy -i "$part" "$depuracion_red" ::/NUVAROK/PROGRAMAS/DEPURACION-RED.ELF
# Los nombres son los que piden PT_INTERP y DT_NEEDED del programa de prueba.
mcopy -i "$part" "$usuario/cargador-dinamico" ::/NUVAROK/PROGRAMAS/cargador-dinamico.elf
mcopy -i "$part" "$usuario/libprueba" ::/NUVAROK/PROGRAMAS/libprueba.so
mcopy -i "$part" "$usuario/prueba-dinamica" ::/NUVAROK/PROGRAMAS/prueba-dinamica.elf

echo "== herramienta del lado de Arch: puente-depuracion"
# No entra a la imagen: corre en la computadora con Arch y hace de puente
# entre gdb (TCP local) y depuracion-red (UDP). Se compila para el anfitrión,
# con su propio Cargo.toml y su propio directorio de salida.
cargo build --release --manifest-path herramientas/puente-depuracion/Cargo.toml \
    --target-dir target/herramientas

echo "== listo: $raiz/$img"
echo "   puente de depuración: $raiz/target/herramientas/release/puente-depuracion"
