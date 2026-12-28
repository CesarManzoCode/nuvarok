#!/usr/bin/env python3
"""Extrae las tablas iniciales de los chips Atheros a la forma compacta del HAL.

Uso: python3 -I extraer-tablas.py <carpeta ath9k de la fuente> <src/tablas>

La fuente son los encabezados `*_initvals.h` y `ar5008_phy.c` (datos de registros
publicados por Atheros con licencia ISC; ver I-096). Solo se toman pares y filas
de números: no se copia código.

Forma de cada fila: u16 registro/4; si hay más de una columna de valores, un byte
con un bit por columna que repite a la anterior (bit 0 = la segunda); después un
u32 por cada columna que no repite. Todo en little endian.
"""
import re, struct, sys

ISC = """//! Tablas iniciales de registros. Generado por `extraer-tablas.py`: no editar.
//!
//! Los valores vienen de las tablas que Atheros publicó:
//! Copyright (c) 2008-2014 Atheros Communications Inc. / Qualcomm Atheros Inc.
//! Permission to use, copy, modify, and/or distribute this software for any
//! purpose with or without fee is hereby granted, provided that the above
//! copyright notice and this permission notice appear in all copies.
//! THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES.
"""

GRUPOS = {
    "ar9002": ["ar5008_initvals.h", "ar9001_initvals.h", "ar9002_initvals.h", "ar5008_phy.c"],
    "ar9003": ["ar9003_2p2_initvals.h", "ar9485_initvals.h", "ar9462_2p0_initvals.h", "ar9462_2p1_initvals.h",
               "ar9580_1p0_initvals.h", "ar9565_1p0_initvals.h", "ar9565_1p1_initvals.h"],
}
# De las familias que no se manejan (SoC) solo lo que otra tabla usa por alias.
ALIAS_DE = ["ar9330_1p1_initvals.h"]
# Nombres que no se usan: de otros chips.
FUERA = re.compile(r"ar5416(Modes|Common|Addac)_9100$")


def leer(ruta):
    texto = open(ruta, encoding="ascii", errors="replace").read()
    return re.sub(r"/\*.*?\*/", " ", texto, flags=re.S)


def tablas_de(texto):
    for m in re.finditer(r"static\s+const\s+u32\s+(\w+)\s*\[\]\s*\[(\d+)\]\s*=\s*\{(.*?)\};", texto, re.S):
        nombre, columnas, cuerpo = m.group(1), int(m.group(2)), m.group(3)
        filas = []
        for f in re.finditer(r"\{([^{}]*)\}", cuerpo):
            v = [int(x.strip(), 0) for x in f.group(1).split(",") if x.strip()]
            assert len(v) == columnas, (nombre, v)
            filas.append(v)
        yield nombre, columnas, filas


def codificar(columnas, filas):
    b = bytearray()
    for f in filas:
        reg = f[0]
        assert reg % 4 == 0 and reg // 4 < 0x10000, hex(reg)
        b += struct.pack("<H", reg // 4)
        valores = f[1:]
        if columnas > 2:
            mascara = 0
            for i in range(1, len(valores)):
                if valores[i] == valores[i - 1]:
                    mascara |= 1 << (i - 1)
            b.append(mascara)
            for i, v in enumerate(valores):
                if i == 0 or not mascara & (1 << (i - 1)):
                    b += struct.pack("<I", v)
        else:
            b += struct.pack("<I", valores[0])
    return bytes(b)


def main(fuente, destino):
    todas, alias = {}, {}
    for archivo in sorted(set(sum(GRUPOS.values(), ALIAS_DE))):
        texto = leer(f"{fuente}/{archivo}")
        for nombre, columnas, filas in tablas_de(texto):
            todas[nombre] = (columnas, filas)
        for m in re.finditer(r"#define\s+(ar\w+)\s+(ar\w+)\s*$", texto, re.M):
            alias[m.group(1)] = m.group(2)
    modulos = []
    for grupo, archivos in GRUPOS.items():
        datos, indice, hechas = bytearray(), [], {}
        nombres = []
        for archivo in archivos:
            texto = leer(f"{fuente}/{archivo}")
            nombres += [n for n, _, _ in tablas_de(texto)]
            nombres += [m.group(1) for m in re.finditer(r"#define\s+(ar\w+)\s+ar\w+\s*$", texto, re.M)]
        for nombre in nombres:
            if FUERA.search(nombre) or nombre in hechas:
                continue
            real = nombre
            while real in alias:
                real = alias[real]
            if real not in todas:
                continue
            columnas, filas = todas[real]
            if real not in hechas:
                hechas[real] = (len(datos), len(filas), columnas)
                datos += codificar(columnas, filas)
            hechas[nombre] = hechas[real]
            indice.append((nombre.upper(), hechas[real]))
        open(f"{destino}/{grupo}.bin", "wb").write(datos)
        with open(f"{destino}/{grupo}.rs", "w") as s:
            s.write(ISC + "\n#![allow(dead_code)]\n\nuse super::Tabla;\n\n")
            s.write(f'const DATOS: &[u8] = include_bytes!("{grupo}.bin");\n\n')
            for nombre, (desde, filas, columnas) in indice:
                s.write(f"pub const {nombre}: Tabla = Tabla::nueva(DATOS, {desde}, {filas}, {columnas});\n")
        modulos.append((grupo, len(indice), len(datos)))
    print(modulos)


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
