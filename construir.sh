#!/usr/bin/env bash
# Construye la imagen de arranque de Nuvarok: imagen/nuvarok.img
#
#   ./construir.sh           arranca directo a Nuvarok, sin pruebas (D-038)
#   ./construir.sh pruebas   deja encendidas las pruebas de `inicio`
#   ./construir.sh medir     arranca midiendo y deja `medicion.activa = si` en la
#                            configuración, una sola vez por imagen (D-059, D-065)
#
# Se pueden pedir las dos. En una imagen ya hecha se encienden escribiendo
# `pruebas` o `medir`, separadas por un espacio, en la primera línea de
# \NUVAROK\OPCIONES.TXT, y se apagan quitándolas. La medición se
# enciende y se apaga en la configuración de Nuvarok; lo medido se lee con
# target/herramientas/release/leer-mediciones, que necesita los símbolos que
# cada construcción deja en imagen/simbolos (los de las 6 anteriores quedan en
# imagen/simbolos-anteriores).
#
# La imagen es un disco GPT con dos particiones. La segunda, NUVAROK-PRUEBAS
# (256 MiB, tipo 4E555641-524F-4B00-8000-505255454241), es donde escriben las
# pruebas de `inicio` que necesitan un disco de verdad; no tiene contenido
# conocido y cada prueba prepara su zona (usuario/inicio/src/zona_usb.rs).
# La primera es la partición de sistema EFI (FAT32), del tamaño que pida lo que
# lleva:
#   \EFI\BOOT\BOOTX64.EFI     cargador UEFI (arranque)
#   \NUVAROK\NUCLEO.ELF       núcleo
#   \NUVAROK\PROGRAMAS\*      programas del paquete de arranque (inicio primero;
#                             después los servicios que inicio carga, como
#                             POLITICA-ENERGIA.ELF, ADMINISTRADOR.ELF,
#                             DISCO.ELF, HIBERNAR.ELF, SONIDO.ELF, BLUETOOTH.ELF, RED.ELF, WIFI.ELF, IMPRESION.ELF, ARCHIVOS.ELF, USUARIOS.ELF, USB.ELF,
#                             ANFITRION.ELF, CATALOGO.ELF, DEPURACION-RED.ELF, CAPAS.ELF,
#                             RESPALDO.ELF, HORA.ELF y VIDEO.ELF, lo propio
#                             del sistema: CONFIGURACION.ELF, ANCLA.ELF,
#                             SISTEMA.ELF, INTERPRETE.ELF, INSTALADOR.ELF,
#                             ESCRITORIO.ELF y APLICACIONES.ELF, la
#                             personalidad de Linux (LINUX.ELF) y quien
#                             trae las distribuciones (DISTRIBUCIONES.ELF),
#                             y el cargador dinámico)
#   \NUVAROK\PROGRAMAS\ARRANQUE.PAQ los controladores con que se llega al medio
#                             de arranque y el índice de todos
#   \NUVAROK\CONTROLADORES.PAQ todos los controladores y su firmware (y
#                             CONTROLADORES.P01… si no cabe en un archivo): los
#                             lee CATALOGO.ELF cuando hacen falta
#   \NUVAROK\PRUEBAS\*        lo que solo usan las pruebas; el cargador lo lee
#                             si están encendidas: PRUEBA-HUESPED.ELF, la prueba
#                             del cargador dinámico y los programas de Linux
#                             PRUEBA-LINUX*.ELF
#   \NUVAROK\PRUEBAS\FAT*.IMG imágenes FAT12, FAT16 y FAT32 de prueba, que
#                             inicio monta sobre un disco en memoria
#   \NUVAROK\PRUEBAS\NTFS.IMG imagen NTFS de prueba (hecha por usuario/ntfs
#                             con herramientas/crear-imagen-ntfs), que inicio
#                             monta sobre un disco en memoria
#   \NUVAROK\PRUEBAS\EXT*.IMG y DIARIO.IMG imágenes ext2/ext3/ext4 de prueba,
#                             que inicio monta sobre un disco en memoria
#   \NUVAROK\PRUEBAS\BTRFS.IMG volúmenes Btrfs de prueba (uno de 128 MiB
#                             con metadatos DUP, tres mixtos de 16 MiB con
#                             zstd, zlib y lzo, uno RAID5 de dos aparatos, uno
#                             RAID6 de tres, uno sin árbol de espacio libre y
#                             uno con cuotas), guardados sin sus bloques en
#                             cero; inicio los arma en discos en memoria
#
#   \NUVAROK\PROGRAMAS\GPU-*.BIN microcódigo de AMD para la gráfica Radeon
#                             (Cezanne), descomprimido de linux-firmware de la
#                             máquina que construye; no vive en el proyecto
#   \NUVAROK\LETRAS.PAQ      las letras que trae Nuvarok y sus licencias, de
#                             /usr/share/fonts de la máquina que construye; la
#                             que falte se avisa. SISTEMA.ELF las deja en
#                             /sistema/letras
#
# Cada carpeta usuario/controladores/<familia>/<nombre> es un módulo de
# controlador, el paquete ctl-<familia>-<nombre>: se construyen todas, sin
# listarlas aquí. El firmware que piden sale de linux-firmware de la máquina que
# construye; el que falte se avisa y no detiene nada.
#
# Solo usa herramientas del sistema anfitrión: cargo, llvm, sfdisk, mtools, zstd, e2fsprogs
# y, para las imágenes Btrfs, mkfs.btrfs (btrfs-progs), setfattr y python3.
set -euo pipefail

raiz="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$raiz"

for o in "$@"; do
    case "$o" in
        pruebas | medir) ;;
        *) echo "uso: $0 [pruebas] [medir]" >&2; exit 2 ;;
    esac
done
opciones="$*"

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
    cargo build --keep-going --profile "$perfil" -p inicio -p politica-energia -p administrador -p disco -p hibernar -p sonido -p bluetooth -p red -p wifi -p impresion -p integracion -p archivos -p usuarios -p usb -p entrada -p anfitrion -p buses -p camara -p catalogo -p depuracion-red -p capas -p respaldo -p hora -p video -p configuracion -p ancla -p sistema -p interprete -p instalador -p escritorio -p aplicaciones -p linux -p distribuciones -p cargador-dinamico --target x86_64-unknown-none \
    --target-dir target/usuario

usuario="target/usuario/x86_64-unknown-none/$perfil"

echo "== módulos de controlador"
modulos=()
for m in usuario/controladores/*/*/Cargo.toml; do
    carpeta="$(dirname "$m")"
    modulos+=("ctl-$(basename "$(dirname "$carpeta")")-$(basename "$carpeta")")
done
RUSTFLAGS="$banderas_comunes" \
    cargo build --keep-going --profile "$perfil" "${modulos[@]/#/--package=}" --target x86_64-unknown-none \
    --target-dir target/usuario

echo "== prueba del cargador dinámico"
# Primero la biblioteca compartida: el programa se enlaza contra ella. Con `pic`
# cada símbolo exportado pasa por la GOT; sin él lo decide la versión de rustc.
RUSTFLAGS="$banderas_comunes -C relocation-model=pic" \
    cargo build --profile "$perfil" -p prueba-dinamica-biblioteca --target x86_64-unknown-none \
    --target-dir target/usuario
NUVAROK_LIBPRUEBA="$raiz/$usuario/libprueba" RUSTFLAGS="$banderas_comunes" \
    cargo build --profile "$perfil" -p prueba-dinamica --target x86_64-unknown-none \
    --target-dir target/usuario

echo "== programas de Linux de prueba"
# Fijo y independiente de su posición; cada uno en su carpeta de salida porque
# cambian las banderas.
RUSTFLAGS="$banderas_comunes -C relocation-model=static" \
    cargo build --profile "$perfil" -p prueba-linux --target x86_64-unknown-none \
    --target-dir target/prueba-linux
NUVAROK_PRUEBA_LINUX_PIE=1 RUSTFLAGS="$banderas_comunes" \
    cargo build --profile "$perfil" -p prueba-linux --target x86_64-unknown-none \
    --target-dir target/prueba-linux-pie

echo "== símbolos"
# A la imagen van los programas sin la información de líneas, que ocupa memoria
# y no se usa en la máquina; completos se guardan con la huella del que va en la
# imagen, para que leer-mediciones diga qué función y qué línea.
cargo build --release --manifest-path herramientas/leer-mediciones/Cargo.toml \
    --target-dir target/herramientas
paquete="target/paquete"
if [ -f imagen/simbolos/nucleo ]; then
    antes=imagen/simbolos-anteriores
    mkdir -p "$antes"
    mv imagen/simbolos "$antes/$(date -r imagen/simbolos/nucleo +%Y-%m-%d-%H%M%S)"
    find "$antes" -mindepth 1 -maxdepth 1 -type d | sort | head -n -6 | xargs -r rm -rf
fi
rm -rf "$paquete" imagen/simbolos
mkdir -p "$paquete" imagen/simbolos
for p in "$usuario"/*; do
    # De un módulo que ya no está puede quedar lo construido.
    case "$(basename "$p")" in
        ctl-*) [[ " ${modulos[*]} " == *" $(basename "$p") "* ]] || continue ;;
    esac
    if [ -f "$p" ] && [ -x "$p" ] && [ "${p%.so}" = "$p" ]; then
        llvm-objcopy --strip-debug "$p" "$paquete/$(basename "$p")"
    fi
done
llvm-objcopy --strip-debug "target/nucleo/x86_64-unknown-none/$perfil/nucleo" "$paquete/nucleo"
target/herramientas/release/leer-mediciones simbolos "$paquete" "$usuario" imagen/simbolos
cp "target/nucleo/x86_64-unknown-none/$perfil/nucleo" imagen/simbolos/nucleo

efi="target/arranque/x86_64-unknown-uefi/$perfil/arranque.efi"
nucleo="$paquete/nucleo"
usuario="$paquete"
inicio="$usuario/inicio"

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
# (su formateador y su escritor) con una herramienta del lado de Arch. La
# herramienta solo genera la imagen: no corre pruebas (esas viven en la sección
# ntfs de inicio). Viaja como archivo del paquete de arranque; nunca es un disco.
cargo build --release --manifest-path herramientas/crear-imagen-ntfs/Cargo.toml \
    --target-dir target/herramientas
mkdir -p target/ntfs-prueba
target/herramientas/release/crear-imagen-ntfs target/ntfs-prueba/ntfs.img
echo "== imágenes ext2/ext3/ext4 de prueba"
# Volúmenes pequeños con archivos conocidos para la prueba de usuario/ext4 en
# inicio. Viajan como archivos del paquete de arranque; nunca son un disco.
#   EXT4.IMG   ext4 como lo deja mkfs.ext4 hoy (extents, metadata_csum, 64 bits,
#              flex_bg, orphan_file, diario), con un archivo grande, uno con
#              huecos (árbol de extents de dos niveles), un directorio con 200
#              entradas indexado por hash (htree), enlaces simbólicos corto y
#              largo, un enlace duro y dos atributos extendidos.
#   EXT3.IMG   ext3 con nodos de 128 bytes y mapa de bloques clásico, con un
#              archivo con huecos que llega al triple indirecto.
#   EXT4J.IMG  ext4 con un diario con dos transacciones pendientes (la segunda
#              revoca un bloque de la primera), hechas con debugfs. Solo traen
#              bloques de datos: el tamaño de los archivos no cambia.
#   EXT4L.IMG  ext4 con datos en línea (nodos de 256 bytes): archivos de 5 y de
#              100 bytes dentro del nodo, uno de 500 que ya va a bloques, un
#              directorio en línea de tres entradas y dos en bloques (mke2fs
#              pasa a un bloque el de ocho entradas: no usa la segunda área)
#              y el de 40 entradas.
#   EXT4F.IMG  ext4 con fast_commit y una transacción normal pendiente en el
#              diario; la prueba escribe en el área rápida un commit rápido.
#   EXT4X.IMG  ext4 cuyo diario está en otro aparato (DIARIO.IMG), con una
#              transacción pendiente en él.
ext_dir="target/ext4-prueba"
rm -rf "$ext_dir"
mkdir -p "$ext_dir/c4/docs" "$ext_dir/c4/sub/vacio" "$ext_dir/c3/sub" "$ext_dir/cj"
# isla <archivo> <desplazamiento> <texto>: escribe el texto sin tocar lo demás.
isla() { printf '%s' "$3" | dd of="$1" bs=1 seek="$2" conv=notrunc status=none; }

c4="$ext_dir/c4"
printf 'Nuvarok: volumen ext4 de prueba.\n' > "$c4/leeme.txt"
seq -f "linea %05g" 0 1999 > "$c4/lineas.txt"
seq -f "bloque grande %07g" 0 60000 > "$c4/grande.bin"
: > "$c4/vacio.dat"
for i in $(seq 1 200); do
    printf 'archivo numero %d\n' "$i" > "$c4/docs/archivo-con-nombre-bastante-largo-numero-$i.txt"
done
ln -s leeme.txt "$c4/corto"
largo_destino=""
for i in $(seq 1 30); do largo_destino="${largo_destino}sub/"; done
ln -s "${largo_destino}destino-muy-lejano.txt" "$c4/largo"
ln "$c4/leeme.txt" "$c4/duro.txt"
: > "$c4/disperso.dat"
for i in $(seq 0 399); do isla "$c4/disperso.dat" $((i * 3072)) "$(printf 'isla %04d' "$i")"; done
truncate -s 1300000 "$c4/disperso.dat"
head -c 300 /dev/zero | tr '\0' 'x' > "$ext_dir/valor-grande.bin"
mke2fs -q -t ext4 -b 1024 -g 2048 -L NUVAROK -E root_owner=0:0 -d "$c4" "$ext_dir/ext4.img" 8M
debugfs -w -f - "$ext_dir/ext4.img" > /dev/null <<EA
ea_set /leeme.txt user.nuvarok valor-corto
ea_set -f $ext_dir/valor-grande.bin /lineas.txt user.grande
ssv def_resuid 3000
ssv def_resgid 4000
EA
# Convierte los directorios grandes a índice por hash (htree) y comprueba el volumen.
e2fsck -fyD "$ext_dir/ext4.img" > /dev/null || true
e2fsck -fn "$ext_dir/ext4.img" > /dev/null

c3="$ext_dir/c3"
printf 'Nuvarok: volumen ext3 de prueba.\n' > "$c3/leeme.txt"
printf 'dentro de una carpeta\n' > "$c3/sub/hola.txt"
: > "$c3/disperso.dat"
# Un bloque de 1 KiB: directos hasta 12 KiB, simple hasta 268 KiB, doble hasta
# 64,3 MiB y después el triple indirecto.
for desp in 0 11264 12288 274432 66000000 66560000 70000000; do
    isla "$c3/disperso.dat" "$desp" "$(printf 'isla en %d' "$desp")"
done
mke2fs -q -t ext3 -b 1024 -I 128 -L NUVAROK3 -E root_owner=0:0 -d "$c3" "$ext_dir/ext3.img" 4M
e2fsck -fn "$ext_dir/ext3.img" > /dev/null

cj="$ext_dir/cj"
printf 'Nuvarok: volumen ext4 con diario pendiente.\n' > "$cj/leeme.txt"
printf 'otro archivo\n' > "$cj/otro.txt"
mke2fs -q -t ext4 -b 1024 -J size=1 -L NUVAROKJ -E root_owner=0:0 -d "$cj" "$ext_dir/ext4j.img" 4M
bloque_a=$(debugfs -R "bmap /leeme.txt 0" "$ext_dir/ext4j.img" 2> /dev/null)
bloque_b=$(debugfs -R "bmap /otro.txt 0" "$ext_dir/ext4j.img" 2> /dev/null)
rellenar() { printf '%s' "$1" | dd of="$2" bs=1024 count=1 conv=sync status=none; }
{ rellenar 'Nuvarok: primera versión del diario.
' "$ext_dir/tx1a.bin"; rellenar 'ESTO DEBE QUEDAR REVOCADO
' "$ext_dir/tx1b.bin"; cat "$ext_dir/tx1a.bin" "$ext_dir/tx1b.bin" > "$ext_dir/tx1.bin"; }
rellenar 'Nuvarok: contenido reproducido desde el diario.
' "$ext_dir/tx2.bin"
# Transacción 1: escribe los bloques de leeme.txt y otro.txt. Transacción 2:
# revoca el de otro.txt y reescribe el de leeme.txt.
debugfs -w -f - "$ext_dir/ext4j.img" > /dev/null <<EJ
journal_open -c
journal_write -b $bloque_a,$bloque_b $ext_dir/tx1.bin
journal_write -r $bloque_b -b $bloque_a $ext_dir/tx2.bin
journal_close
EJ
echo "   EXT4J: leeme.txt en el bloque $bloque_a, otro.txt en el $bloque_b"
echo "== imágenes Btrfs de prueba"
# Volúmenes con archivos conocidos para la prueba de usuario/btrfs en inicio:
# uno grande, uno disperso, un directorio con muchos archivos, enlaces duros y
# simbólicos, un atributo extendido y un subvolumen. Se guardan juntos en
# BTRFS.IMG sin los bloques de 4 KiB que son todo ceros (las imágenes son casi
# vacías). Viajan como archivo del paquete de arranque; nunca son un disco.
btrfs_dir="target/btrfs-prueba"
rm -rf "$btrfs_dir"
mkdir -p "$btrfs_dir/contenido/dir" "$btrfs_dir/contenido/sub" "$btrfs_dir/comprimido"
bc="$btrfs_dir/contenido"
printf 'Nuvarok: volumen Btrfs de prueba.\n' > "$bc/leeme.txt"
setfattr -n user.nuvarok -v valor "$bc/leeme.txt"
ln "$bc/leeme.txt" "$bc/duro.txt"
ln -s leeme.txt "$bc/enlace"
seq -f "linea grande %08g" 0 69999 > "$bc/grande.bin"
truncate -s 10M "$bc/disperso.bin"
printf 'marca en 5000000\n' | dd of="$bc/disperso.bin" bs=1 seek=5000000 conv=notrunc status=none
printf 'marca final\n' | dd of="$bc/disperso.bin" bs=1 seek=$((10 * 1024 * 1024 - 12)) conv=notrunc status=none
for i in $(seq 0 299); do
    printf 'archivo %d\n' "$i" > "$bc/dir/$(printf 'a%03d.txt' "$i")"
done
printf 'dentro del subvolumen\n' > "$bc/sub/dentro.txt"
: > "$bc/vacio.dat"
printf 'chico\n' > "$bc/chico.txt"
truncate -s 128M "$btrfs_dir/principal.img"
mkfs.btrfs -q -f -L NUVAROK-BTRFS -m dup -d single --csum crc32c -n 16384 -s 4096 \
    --rootdir "$bc" -u rw:sub "$btrfs_dir/principal.img"
bz="$btrfs_dir/comprimido"
seq -f "linea comprimible %07g" 0 49999 > "$bz/comprimible.txt"
printf 'chico\n' > "$bz/chico.txt"
seq -f "en linea %04g" 0 199 | head -c 2000 > "$bz/inline.txt"
for par in "zstd xxhash" "zlib sha256" "lzo blake2"; do
    set -- $par
    truncate -s 16M "$btrfs_dir/$1.img"
    mkfs.btrfs -q -f -L "NUVAROK-$1" --mixed --csum "$2" --compress "$1" --rootdir "$bz" "$btrfs_dir/$1.img"
done
# Varios aparatos (vacíos: mkfs.btrfs solo llena volúmenes de un aparato),
# uno sin árbol de espacio libre (para la caché v1) y uno con cuotas.
for i in 1 2; do truncate -s 125M "$btrfs_dir/raid5-$i.img"; done
mkfs.btrfs -q -f -L NUVAROK-RAID5 -m raid5 -d raid5 \
    "$btrfs_dir/raid5-1.img" "$btrfs_dir/raid5-2.img" > /dev/null 2>&1
for i in 1 2 3; do truncate -s 125M "$btrfs_dir/raid6-$i.img"; done
mkfs.btrfs -q -f -L NUVAROK-RAID6 -m raid6 -d raid6 \
    "$btrfs_dir/raid6-1.img" "$btrfs_dir/raid6-2.img" "$btrfs_dir/raid6-3.img" > /dev/null 2>&1
truncate -s 64M "$btrfs_dir/libre-v1.img"
mkfs.btrfs -q -f -L NUVAROK-V1 -O ^free-space-tree,^block-group-tree --rootdir "$bz" "$btrfs_dir/libre-v1.img"
truncate -s 64M "$btrfs_dir/cuotas.img"
mkfs.btrfs -q -f -L NUVAROK-CUOTAS -O quota --rootdir "$bc" -u rw:sub "$btrfs_dir/cuotas.img"
# Cuotas simples (squota): vacío, porque --rootdir con squota deja las cuentas
# mal hechas.
truncate -s 128M "$btrfs_dir/squota.img"
mkfs.btrfs -q -f -L NUVAROK-SQUOTA -O squota "$btrfs_dir/squota.img"
# Formato de BTRFS.IMG (todo en little endian): «NVBTRFS1», cantidad (u32), y
# por imagen: largo del nombre (u16), nombre, tamaño (u64), cantidad de
# tramos (u32) y cada tramo con su posición (u64), su largo (u32) y sus bytes.
python3 -I - "$btrfs_dir/btrfs.img" "$btrfs_dir"/principal.img "$btrfs_dir"/zstd.img \
    "$btrfs_dir"/zlib.img "$btrfs_dir"/lzo.img "$btrfs_dir"/raid5-1.img "$btrfs_dir"/raid5-2.img \
    "$btrfs_dir"/raid6-1.img "$btrfs_dir"/raid6-2.img "$btrfs_dir"/raid6-3.img \
    "$btrfs_dir"/libre-v1.img "$btrfs_dir"/cuotas.img "$btrfs_dir"/squota.img <<'PY'
import os, struct, sys
salida, imagenes = sys.argv[1], sys.argv[2:]
with open(salida, "wb") as f:
    f.write(b"NVBTRFS1" + struct.pack("<I", len(imagenes)))
    for ruta in imagenes:
        datos = open(ruta, "rb").read()
        tramos, i, b = [], 0, 4096
        while i < len(datos):
            if datos[i:i + b].count(0) == b:
                i += b
                continue
            j = i
            while j < len(datos) and datos[j:j + b].count(0) != b:
                j += b
            tramos.append((i, datos[i:j]))
            i = j
        nombre = os.path.basename(ruta).encode()
        f.write(struct.pack("<H", len(nombre)) + nombre + struct.pack("<QI", len(datos), len(tramos)))
        for pos, t in tramos:
            f.write(struct.pack("<QI", pos, len(t)) + t)
PY

# EXT4L.IMG: datos en línea.
cl="$ext_dir/cl"
mkdir -p "$cl/sub" "$cl/mediano" "$cl/lleno"
printf 'tiny\n' > "$cl/tiny.txt"
head -c 100 /dev/zero | tr '\0' 'c' > "$cl/cien.txt"
head -c 500 /dev/zero | tr '\0' 'q' > "$cl/quinientos.txt"
for i in 1 2 3; do echo "$i" > "$cl/sub/f$i"; done
for i in 1 2 3 4 5 6 7 8; do echo "$i" > "$cl/mediano/f$i"; done
for i in $(seq 1 40); do echo "$i" > "$cl/lleno/archivo-numero-$i"; done
mke2fs -q -t ext4 -b 1024 -I 256 -O inline_data -L NUVAROKL -E root_owner=0:0 -d "$cl" "$ext_dir/ext4l.img" 4M
e2fsck -fn "$ext_dir/ext4l.img" > /dev/null

# EXT4F.IMG: fast_commit, con una transacción normal pendiente (hecha con
# debugfs) para que el diario no esté vacío; el commit rápido lo arma la prueba.
cf="$ext_dir/cf"
mkdir -p "$cf/dir"
printf 'contenido original\n' > "$cf/a.txt"
head -c 3000 /dev/zero | tr '\0' 'b' > "$cf/b.txt"
printf 'archivo que se va a desenlazar\n' > "$cf/c.txt"
mke2fs -q -t ext4 -b 1024 -O fast_commit,^orphan_file -J size=1 -L NUVAROKF -E root_owner=0:0 -d "$cf" "$ext_dir/ext4f.img" 4M
bloque_f=$(debugfs -R "bmap /a.txt 0" "$ext_dir/ext4f.img" 2> /dev/null)
printf 'contenido del diario\n' | dd of="$ext_dir/txf.bin" bs=1024 count=1 conv=sync status=none
debugfs -w -f - "$ext_dir/ext4f.img" > /dev/null <<EF
journal_open
journal_write -b $bloque_f $ext_dir/txf.bin
journal_close
EF

# EXT4X.IMG y DIARIO.IMG: el diario en otro aparato. mke2fs no acepta un
# archivo como aparato de diario, así que el volumen se arma sin diario y se
# le enlaza el aparato a mano (UUID del diario en el superbloque, UUID del
# volumen entre los usuarios del diario).
cx="$ext_dir/cx"
mkdir -p "$cx"
printf 'contenido original\n' > "$cx/a.txt"
printf 'otro archivo\n' > "$cx/otro.txt"
mke2fs -q -t ext4 -b 1024 -O journal_dev -L DIARIO "$ext_dir/diario.img" 2M
mke2fs -q -t ext4 -b 1024 -O ^has_journal -L NUVAROKX -E root_owner=0:0 -d "$cx" "$ext_dir/ext4x.img" 4M
uuid_diario=$(dumpe2fs -h "$ext_dir/diario.img" 2> /dev/null | awk '/Filesystem UUID/ {print $3}')
uuid_vol=$(dumpe2fs -h "$ext_dir/ext4x.img" 2> /dev/null | awk '/Filesystem UUID/ {print $3}')
debugfs -w -f - "$ext_dir/ext4x.img" > /dev/null <<EX
feature has_journal
ssv journal_uuid $uuid_diario
ssv journal_inum 0
ssv journal_dev 0
EX
# El superbloque del diario está en el bloque 2 (1 KiB): usuarios = 1 y su UUID.
printf '\000\000\000\001' | dd of="$ext_dir/diario.img" bs=1 seek=$((2 * 1024 + 0x40)) conv=notrunc status=none
printf "$(echo "$uuid_vol" | tr -d - | sed 's/../\\x&/g')" | dd of="$ext_dir/diario.img" bs=1 seek=$((2 * 1024 + 0x100)) conv=notrunc status=none
bloque_x=$(debugfs -R "bmap /a.txt 0" "$ext_dir/ext4x.img" 2> /dev/null)
printf 'contenido del diario\n' | dd of="$ext_dir/txx.bin" bs=1024 count=1 conv=sync status=none
debugfs -w -f - "$ext_dir/ext4x.img" > /dev/null <<EX
journal_open -f $ext_dir/diario.img
journal_write -b $bloque_x $ext_dir/txx.bin
journal_close
EX
echo "   EXT4F: a.txt en el bloque $bloque_f; EXT4X: a.txt en el bloque $bloque_x"

echo "== paquetes de controladores"
cargo build --release --manifest-path herramientas/empaquetar-controladores/Cargo.toml \
    --target-dir target/herramientas
controladores="target/controladores"
# En ARRANQUE.PAQ, que se carga entero en memoria, solo lo que hace falta para
# llegar al disco o a la memoria USB de la que se arranca.
target/herramientas/release/empaquetar-controladores --modulos "$paquete" \
    --firmware /usr/lib/firmware --salida "$controladores" --arranque almacenamiento,buses,usb \
    --modulos-arranque ctl-video-amdgpu,ctl-sonido-hda

# Microcódigo de la gráfica: lo carga la propia gráfica (viene firmado por AMD).
gpu_dir="target/microcodigo-gpu"
mkdir -p "$gpu_dir"
for m in asd ce dmcub me mec pfp rlc sdma ta; do
    zstd -q -d -f "/usr/lib/firmware/amdgpu/green_sardine_$m.bin.zst" -o "$gpu_dir/gpu-$m.bin"
done

echo "== letras"
letras_dir="target/letras"
rm -rf "$letras_dir"
mkdir -p "$letras_dir"
python3 -I - "$letras_dir/letras.paq" <<'PY'
import os, struct, sys
entradas, faltan = [], []
for carpeta, licencia, como, nombres in (
    ("TTF", "ttf-jetbrains-mono-nerd/OFL.txt", "JetBrainsMono-OFL.txt",
     [f"JetBrainsMonoNerdFont-{e}.ttf" for e in ("Regular", "Bold", "Italic", "BoldItalic")]),
    ("noto", "noto-fonts/LICENSE", "NotoSans-LICENSE.txt", ["NotoSans-Regular.ttf", "NotoSans-Bold.ttf"]),
    ("noto", "noto-fonts-emoji/LICENSE", "NotoColorEmoji-LICENSE.txt", ["NotoColorEmoji.ttf"]),
):
    rutas = [(n, os.path.join("/usr/share/fonts", carpeta, n)) for n in nombres]
    hay = [(n, r) for n, r in rutas if os.path.isfile(r)]
    faltan += [r for _, r in rutas if not os.path.isfile(r)]
    if hay:
        entradas += hay
        ruta = os.path.join("/usr/share/licenses", licencia)
        if os.path.isfile(ruta):
            entradas.append((como, ruta))
        else:
            faltan.append(ruta)
for ruta in faltan:
    print(f"   falta {ruta}: se sigue sin ello")
if entradas:
    datos = [open(ruta, "rb").read() for _, ruta in entradas]
    with open(sys.argv[1], "wb") as f:
        f.write(b"NVLETRAS" + struct.pack("<I", len(entradas)))
        for (nombre, _), d in zip(entradas, datos):
            n = nombre.encode()
            f.write(struct.pack("<H", len(n)) + n + struct.pack("<Q", len(d)))
        for d in datos:
            f.write(d)
PY

echo "== imagen"
# Lo que va en la partición EFI: primero se junta la lista, porque lo que pese
# decide cuánto mide la partición.
origenes=()
destinos=()
poner() {
    origenes+=("$1")
    destinos+=("$2")
}
poner "$efi" /EFI/BOOT/BOOTX64.EFI
poner "$nucleo" /NUVAROK/NUCLEO.ELF
poner "$inicio" /NUVAROK/PROGRAMAS/INICIO.ELF
for f in fat12 fat16 fat32; do
    poner "$fat_dir/$f.img" "/NUVAROK/PRUEBAS/${f^^}.IMG"
done
poner target/ntfs-prueba/ntfs.img /NUVAROK/PRUEBAS/NTFS.IMG
for f in ext4 ext3 ext4j ext4l ext4f ext4x diario; do
    poner "$ext_dir/$f.img" "/NUVAROK/PRUEBAS/${f^^}.IMG"
done
poner "$btrfs_dir/btrfs.img" /NUVAROK/PRUEBAS/BTRFS.IMG
for p in politica-energia administrador disco hibernar sonido bluetooth red wifi impresion integracion archivos usuarios usb entrada anfitrion \
    buses camara catalogo depuracion-red capas respaldo configuracion ancla sistema interprete instalador \
    escritorio aplicaciones linux distribuciones hora video; do
    poner "$usuario/$p" "/NUVAROK/PROGRAMAS/${p^^}.ELF"
done
for m in asd ce dmcub me mec pfp rlc sdma ta; do
    poner "$gpu_dir/gpu-$m.bin" "/NUVAROK/PROGRAMAS/GPU-${m^^}.BIN"
done
# Microcódigo de los procesadores, un archivo por fabricante (cpu.md): los de AMD
# seguidos; los de Intel, cada actualización alineada a 16 bytes. Si esta máquina
# no los tiene, la construcción sigue y el núcleo usa el del firmware.
ucode_dir="target/microcodigo-cpu"
rm -rf "$ucode_dir"
mkdir -p "$ucode_dir"
python3 -I - "$ucode_dir" <<'PY'
import glob, os, subprocess, sys
def leer(ruta):
    if ruta.endswith((".zst", ".xz")):
        orden = ["zstd", "-dcq", ruta] if ruta.endswith(".zst") else ["xz", "-dc", ruta]
        return subprocess.run(orden, check=True, stdout=subprocess.PIPE).stdout
    return open(ruta, "rb").read()
base = "/usr/lib/firmware"
for salida, patron, alineacion in (
    ("ucode-amd.bin", "amd-ucode/microcode_amd*.bin*", 1),
    ("ucode-intel.bin", "intel-ucode/*", 16),
):
    rutas = [r for r in sorted(glob.glob(os.path.join(base, patron))) if not r.endswith(".asc")]
    if not rutas:
        print(f"   falta el microcódigo {base}/{patron}: se sigue sin él")
        continue
    with open(os.path.join(sys.argv[1], salida), "wb") as f:
        for r in rutas:
            datos = leer(r)
            f.write(datos + bytes(-len(datos) % alineacion))
PY
for f in ucode-amd ucode-intel; do
    if [ -f "$ucode_dir/$f.bin" ]; then
        poner "$ucode_dir/$f.bin" "/NUVAROK/PROGRAMAS/${f^^}.BIN"
    fi
done
# La prueba de huésped de `inicio` lanza esta copia suya en un proceso con huésped.
poner "$inicio" /NUVAROK/PRUEBAS/prueba-huesped.elf
# Los nombres son los que piden PT_INTERP y DT_NEEDED del programa de prueba.
poner "$usuario/cargador-dinamico" /NUVAROK/PROGRAMAS/cargador-dinamico.elf
# Distribuciones de teclado y diccionarios: cada programa mapea la misma copia.
poner usuario/teclado/datos/teclado.dat /NUVAROK/PROGRAMAS/TECLADO.DAT
poner "$usuario/libprueba" /NUVAROK/PRUEBAS/libprueba.so
poner "$usuario/prueba-dinamica" /NUVAROK/PRUEBAS/prueba-dinamica.elf
# Los de la sección «linux» de `inicio`, que los pone en su distribución de prueba.
for p in prueba-linux prueba-linux-pie; do
    poner "target/$p/x86_64-unknown-none/$perfil/prueba-linux" "/NUVAROK/PRUEBAS/$p.elf"
done
poner "$controladores/ARRANQUE.PAQ" /NUVAROK/PROGRAMAS/ARRANQUE.PAQ
# Fuera de PROGRAMAS: el cargador no lo lee.
if [ -f "$letras_dir/letras.paq" ]; then
    poner "$letras_dir/letras.paq" /NUVAROK/LETRAS.PAQ
fi
for p in "$controladores"/CONTROLADORES.P*; do
    poner "$p" "/NUVAROK/$(basename "$p")"
done

mkdir -p imagen
img="imagen/nuvarok.img"
rm -f "$img"
# Un décimo y 64 MiB de más: los clústeres a medias, los directorios y lo que
# escribe `inicio` (el informe y lo medido). Nunca menos de 192 MiB.
bytes=$(stat -L -c %s "${origenes[@]}" | awk '{s += $1} END {printf "%d", s}')
mib=$(((bytes + bytes / 10) / 1048576 + 64))
if [ "$mib" -lt 192 ]; then mib=192; fi
sectores_particion=$((mib * 1024 * 1024 / 512))
sectores_pruebas=$((256 * 1024 * 1024 / 512))
# 1 MiB de cabecera GPT + la partición EFI + 256 MiB de la de pruebas + 1 MiB
# para la GPT de respaldo.
total_mib=$((1 + mib + 256 + 1))
# Tiene que caber en una memoria USB de 8 GB.
if [ $((total_mib * 1048576)) -gt 7300000000 ]; then
    echo "la imagen mediría $total_mib MiB y no cabe en una memoria USB de 8 GB" >&2
    exit 1
fi
truncate -s "${total_mib}M" "$img"
sfdisk --quiet "$img" <<GPT
label: gpt
start=2048, size=$sectores_particion, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name="NUVAROK"
start=$((2048 + sectores_particion)), size=$sectores_pruebas, type=4E555641-524F-4B00-8000-505255454241, name="NUVAROK-PRUEBAS"
GPT

part="$img@@1M"
# El clúster más grande con que sigue siendo FAT32 (65525 clústeres o más): con
# archivos de cientos de MiB, la cadena que hay que recorrer es más corta.
cluster=64
while [ "$cluster" -gt 1 ] && [ $((sectores_particion / cluster)) -lt 70000 ]; do
    cluster=$((cluster / 2))
done
mformat -i "$part" -F -T "$sectores_particion" -h 64 -s 32 -c "$cluster" -v NUVAROK ::
mmd -i "$part" ::/EFI ::/EFI/BOOT ::/NUVAROK ::/NUVAROK/PROGRAMAS ::/NUVAROK/PRUEBAS
printf '%s\n' "$opciones" | mcopy -i "$part" - ::/NUVAROK/OPCIONES.TXT
for i in "${!origenes[@]}"; do
    mcopy -i "$part" "${origenes[$i]}" "::${destinos[$i]}"
done

echo "== herramienta del lado de Arch: puente-depuracion"
# No entra a la imagen: corre en la computadora con Arch y hace de puente
# entre gdb (TCP local) y depuracion-red (UDP). Se compila para el anfitrión,
# con su propio Cargo.toml y su propio directorio de salida.
cargo build --release --manifest-path herramientas/puente-depuracion/Cargo.toml \
    --target-dir target/herramientas

# El cargador admite hasta MAX_PROGRAMAS archivos en el paquete (E-191).
tope=$(sed -n 's/^pub const MAX_PROGRAMAS: usize = \([0-9]*\);/\1/p' comun/src/arranque.rs)
hay=$( (mdir -/ -b -i "$part" ::/NUVAROK/PROGRAMAS; mdir -/ -b -i "$part" ::/NUVAROK/PRUEBAS) | wc -l)
if [ "$hay" -gt "$tope" ]; then
    echo "el paquete de arranque lleva $hay archivos y el cargador admite $tope" >&2
    exit 1
fi

echo "== listo: $raiz/$img ($total_mib MiB)"
echo "   lector de mediciones: $raiz/target/herramientas/release/leer-mediciones"
echo "   puente de depuración: $raiz/target/herramientas/release/puente-depuracion"
