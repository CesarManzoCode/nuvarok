#!/usr/bin/env python3
"""Extrae las tablas de radio del AR9170 a `src/tablas.rs`.

Uso: python3 -I extraer-tablas.py <phy.c de carl9170> <src/tablas.rs>

Son datos de registros publicados por Atheros con licencia ISC (ver I-096):
solo se toman números, no se copia código.
"""
import re, sys

CABECERA = """//! Tablas de radio del AR9170. Generado por `extraer-tablas.py`: no editar.
//!
//! Los valores vienen de las tablas que Atheros publicó:
//! Copyright (c) 2007-2008 Atheros Communications, Inc.
//! Permission to use, copy, modify, and/or distribute this software for any
//! purpose with or without fee is hereby granted, provided that the above
//! copyright notice and this permission notice appear in all copies.
//! THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES.
"""


def cuerpo(texto, nombre):
    """Lo que hay entre las llaves de la tabla `nombre`."""
    i = texto.index(nombre + "[] = {")
    j = texto.index("\n};", i)
    return texto[texto.index("{", i) + 1 : j]


def filas(texto, columnas):
    salida = []
    for m in re.finditer(r"\{([^{}]*)\}", texto):
        v = [int(x.strip(), 0) for x in m.group(1).split(",") if x.strip()]
        assert len(v) == columnas, v
        salida.append(v)
    return salida


def main(fuente, destino):
    texto = open(fuente, encoding="ascii", errors="replace").read()
    texto = re.sub(r"/\*.*?\*/", " ", texto, flags=re.S)
    phy = filas(cuerpo(texto, "ar5416_phy_init"), 5)
    rf = filas(cuerpo(texto, "carl9170_rf_initval"), 3)
    frecuencias = []
    # Cada entrada: la frecuencia y tres grupos de cuatro números.
    for m in re.finditer(r"\{\s*(\d+)\s*,\s*\{((?:\s*\{[^{}]*\}\s*,?)+)\s*\}\s*\}", cuerpo(texto, "carl9170_phy_freq_params")):
        grupos = filas(m.group(2), 4)
        assert len(grupos) == 3, grupos
        frecuencias.append((int(m.group(1)), grupos))
    assert len(phy) == cuerpo(texto, "ar5416_phy_init").count("{") and len(rf) == cuerpo(texto, "carl9170_rf_initval").count("{") and len(frecuencias) == 49, (len(phy), len(rf), len(frecuencias))

    s = [CABECERA, ""]
    s.append("/// Registro y sus valores en 5 GHz (20 y 40 MHz) y 2,4 GHz (40 y 20 MHz).")
    s.append("pub const BANDA_BASE: &[[u32; 5]] = &[")
    s += ["    [" + ", ".join(f"0x{v:08x}" for v in f) + "]," for f in phy]
    s.append("];\n")
    s.append("/// Los bancos 0 a 7 de la radio: registro, valor en 5 GHz y en 2,4 GHz.")
    s.append("pub const RADIO: &[[u32; 3]] = &[")
    s += ["    [" + ", ".join(f"0x{v:08x}" for v in f) + "]," for f in rf]
    s.append("];\n")
    s.append("/// Coeficientes de pendiente por frecuencia: a 20 MHz, a 40 con la extensión")
    s.append("/// abajo y arriba; cada uno, exponente y mantisa sin y con intervalo corto.")
    s.append("pub const PENDIENTES: &[(u16, [[u16; 4]; 3])] = &[")
    for mhz, g in frecuencias:
        s.append(f"    ({mhz}, [" + ", ".join("[" + ", ".join(map(str, x)) + "]" for x in g) + "]),")
    s.append("];")
    open(destino, "w").write("\n".join(s) + "\n")


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
