#!/usr/bin/env bash
# Pasa los sombreadores a palabras en `../src/compositor/programas.rs`. Pide clang y
# LLVM con el blanco amdgcn; la construcción de la imagen no lo corre.
set -euo pipefail
cd "$(dirname "$0")"
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
PROGRAMAS=(pintar imagen difuso puesta aparte estela reducir pasada rematar)
MCPU=gfx90c

clang -target amdgcn-- -mcpu=$MCPU -O2 -ffast-math -fno-finite-math-only -std=c23 \
    -Wall -Wno-unused-function -S -emit-llvm compositor.c -o "$T/c.ll"
# Con otro modo de números, LLVM no las mete en la de entrada.
MODO='"target-cpu"="gfx90c" denormal_fpenv(float: preservesign) "amdgpu-ieee"="false"'
sed -i "s/\"target-cpu\"=\"gfx90c\"/$MODO/" "$T/c.ll"
sed '/^; PIXELES/,$d; s/) alwaysinline {/) #1 {/' apoyo.ll > "$T/apoyo.ll"
for p in "${PROGRAMAS[@]}"; do
    sed -n '/^; PIXELES/,$p' apoyo.ll | sed "s/ps_NOMBRE@/ps_$p/g; s/@NOMBRE@/@$p/g" > "$T/una"
    # Cada función se declara al estar en otro módulo.
    { sed -n '/^declare/p;/^target/p' "$T/apoyo.ll"; cat "$T/una"
      echo "attributes #0 = { $MODO \"InitialPSInputAddr\"=\"2\" }"
    } > "$T/ps_$p.ll"
done
{ cat "$T/apoyo.ll"
  echo "attributes #0 = { $MODO }"
  echo "attributes #1 = { alwaysinline $MODO }"
  echo '!0 = !{}'
} > "$T/base.ll"

{
    echo '//! Los programas de la gráfica, ya ensamblados para GFX9. Los escribe'
    echo '//! `sombreadores/generar.sh`; su fuente es `sombreadores/compositor.c`.'
    echo
    echo '/// Un programa y los registros que usa.'
    echo '#[derive(Debug)]'
    echo 'pub struct Ensamblado {'
    echo '    pub codigo: &'"'"'static [u32],'
    echo '    pub escalares: u32,'
    echo '    pub vectoriales: u32,'
    echo '}'
} > "$T/salida.rs"

for p in vertices "${PROGRAMAS[@]}"; do
    if [ $p = vertices ]; then f=vertices; piezas=("$T/base.ll"); else f=ps_$p; piezas=("$T/base.ll" "$T/c.ll" "$T/ps_$p.ll"); fi
    llvm-link -S "${piezas[@]}" -o "$T/j.ll" 2> "$T/avisos" || { cat "$T/avisos" >&2; exit 1; }
    opt -S -mcpu=$MCPU --internalize-public-api-list=$f -passes='internalize,default<O3>,globaldce' "$T/j.ll" -o "$T/o.ll"
    llc -O3 -mtriple=amdgcn-- -mcpu=$MCPU "$T/o.ll" -o "$T/$p.s"
    llc -O3 -mtriple=amdgcn-- -mcpu=$MCPU -filetype=obj "$T/o.ll" -o "$T/$p.o"
    llvm-objcopy -O binary --only-section=.text "$T/$p.o" "$T/$p.bin"
    [ -n "${VER:-}" ] && cp "$T/$p.s" "$VER/"
    if grep -qE 'scratch_|SPI_TMPRING_SIZE.*[1-9]|buffer_store|s_swappc|s_setpc' "$T/$p.s"; then
        echo "$p usa memoria privada o llamadas" >&2; exit 1
    fi
    if [ -s <(llvm-objdump -r "$T/$p.o" | grep R_AMDGPU) ]; then echo "$p pide reubicar" >&2; exit 1; fi
    s=$(grep -oE 'TotalNumSgprs: [0-9]+' "$T/$p.s" | head -1 | grep -oE '[0-9]+')
    v=$(grep -oE 'NumVgprs: [0-9]+' "$T/$p.s" | head -1 | grep -oE '[0-9]+')
    echo "$p: $(stat -c %s "$T/$p.bin") bytes, $s escalares, $v vectoriales" >&2
    [ "$s" -le 96 ] || { echo "$p pasa de 96 escalares" >&2; exit 1; }
    n=$(echo $p | tr a-z A-Z)
    {
        echo
        echo '#[rustfmt::skip]'
        echo "pub static $n: Ensamblado = Ensamblado { escalares: $s, vectoriales: $v, codigo: &["
        od -An -v -tx4 -w32 "$T/$p.bin" | sed -E 's/ ([0-9a-f]{8})/ 0x\1,/g; s/^ */    /'
        echo ']};'
    } >> "$T/salida.rs"
    [ -n "${VER:-}" ] && cp "$T/$p.s" "$VER/"
done
mkdir -p ../src/compositor
cp "$T/salida.rs" ../src/compositor/programas.rs
