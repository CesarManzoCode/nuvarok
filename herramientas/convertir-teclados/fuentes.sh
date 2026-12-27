#!/bin/sh
# Descarga en DIRECTORIO las fuentes que lee el conversor (I-122).
# Uso: fuentes.sh DIRECTORIO
# Del anfitrión hacen falta además `xkeyboard-config`, `libxkbcommon` (xkbcli),
# `xorgproto` (keysymdef.h) y `libx11` (Compose).
set -eu
d=${1:?uso: fuentes.sh DIRECTORIO}
mkdir -p "$d/ime"
cd "$d"

# Baja $1 como $2 si no está; reanuda lo que quedó a medias.
bajar() {
    [ -f "$2" ] && return 0
    curl -fL --retry 8 --retry-all-errors -C - -o "$2.parte" "$1"
    mv "$2.parte" "$2"
}

[ -d cldr ] || { git clone --depth 1 --branch release-41 --filter=blob:none --sparse https://github.com/unicode-org/cldr cldr && git -C cldr sparse-checkout set keyboards; }
[ -d mcb ] || git clone --depth 1 https://github.com/openvanilla/McBopomofo mcb

mozc=https://raw.githubusercontent.com/google/mozc/master
for i in 00 01 02 03 04 05 06 07 08 09; do
    bajar "$mozc/src/data/dictionary_oss/dictionary$i.txt" "mozc$i.txt"
done
bajar "$mozc/src/data/dictionary_oss/README.txt" mozc-README.txt
bajar "$mozc/LICENSE" mozc-LICENSE
bajar "$mozc/src/data/preedit/romanji-hiragana.tsv" ime/romaji.tsv
bajar https://raw.githubusercontent.com/mozillazg/pinyin-data/master/pinyin.txt pinyin.txt
bajar https://raw.githubusercontent.com/mozillazg/pinyin-data/master/LICENSE pinyin-LICENSE
bajar https://raw.githubusercontent.com/mozillazg/phrase-pinyin-data/master/large_pinyin.txt phrase-pinyin.txt
bajar https://raw.githubusercontent.com/mozillazg/phrase-pinyin-data/master/LICENSE phrase-LICENSE
bajar https://raw.githubusercontent.com/fxsjy/jieba/master/jieba/dict.txt jieba-dict.txt
bajar https://raw.githubusercontent.com/fxsjy/jieba/master/LICENSE jieba-LICENSE

# Después, desde la raíz del repositorio:
#   cargo run --release --manifest-path herramientas/convertir-teclados/Cargo.toml -- "$d"
