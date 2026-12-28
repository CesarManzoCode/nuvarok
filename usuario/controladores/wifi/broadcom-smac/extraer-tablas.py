#!/usr/bin/env python3
"""Saca las tablas de números de las capas físicas a partir de brcmsmac (ISC).

Uso: python3 -I extraer-tablas.py DIRECTORIO

DIRECTORIO contiene `phytbl_lcn.c`, `phy_lcn.c`, `phytbl_n.c` y `phy_n.c` de
brcm80211/brcmsmac/phy/ tal como se publican. Escribe junto a este programa los
`tablas.rs` de cada capa: solo los números, sin código de origen.
"""

import os
import re
import sys


def sin_comentarios(texto):
    texto = re.sub(r"/\*.*?\*/", " ", texto, flags=re.S)
    return re.sub(r"//[^\n]*", " ", texto)


def bloque(texto, nombre):
    """El cuerpo entre llaves del arreglo `nombre`."""
    m = re.search(r"\b%s\s*(\[[^\]]*\]\s*)+=\s*\{" % re.escape(nombre), texto)
    if not m:
        raise SystemExit("no está el arreglo " + nombre)
    hondo, i = 1, m.end()
    while hondo:
        hondo += {"{": 1, "}": -1}.get(texto[i], 0)
        i += 1
    return texto[m.end() : i - 1]


def filas(cuerpo):
    return [f for f in re.findall(r"\{([^{}]*)\}", cuerpo)]


def numeros(cuerpo, nombres=None):
    salida = []
    for pieza in cuerpo.split(","):
        pieza = pieza.strip()
        if not pieza:
            continue
        salida.append(valor(pieza, nombres or {}))
    return salida


def valor(expresion, nombres):
    """Calcula una constante de C hecha de enteros, desplazamientos y uniones."""
    e = re.sub(r"\b(0[xX][0-9a-fA-F]+|\d+)[uUlL]+\b", r"\1", expresion)
    for nombre in re.findall(r"\b[A-Za-z_]\w*\b", e):
        if nombre in nombres:
            e = re.sub(r"\b%s\b" % nombre, str(nombres[nombre]), e)
    if not re.fullmatch(r"[0-9a-fA-FxX\s()|<>&+\-*]+", e):
        raise SystemExit("constante que no se entiende: " + expresion)
    return eval(e, {"__builtins__": {}})


def definiciones(texto):
    """Las `#define NOMBRE número`."""
    d = {}
    for nombre, v in re.findall(r"#define\s+(\w+)\s+\(?(0[xX][0-9a-fA-F]+|\d+)\)?\s*$", texto, re.M):
        d[nombre] = int(v, 0)
    return d


def arreglo(nombre, tipo, valores, ancho=None):
    ancho = ancho or {"u8": 2, "u16": 4, "u32": 8, "i8": 0, "i16": 0}[tipo]
    por_linea = {"u8": 16, "u16": 12, "u32": 8, "i8": 16, "i16": 12}[tipo]
    if tipo.startswith("u"):
        textos = ["0x%0*X" % (ancho, v & ((1 << int(tipo[1:])) - 1)) for v in valores]
    else:
        textos = [str(v) for v in valores]
    lineas = [
        "    " + ", ".join(textos[i : i + por_linea]) + ","
        for i in range(0, len(textos), por_linea)
    ]
    return "pub static %s: [%s; %d] = [\n%s\n];\n" % (nombre, tipo, len(textos), "\n".join(lineas))


def leer(directorio, nombre):
    with open(os.path.join(directorio, nombre), encoding="utf-8", errors="replace") as f:
        return sin_comentarios(f.read())


def escribir(ruta, partes, cabecera):
    with open(ruta, "w", encoding="utf-8") as f:
        f.write(cabecera + "\n".join(partes))


# --- LCN ---

CABECERA_LCN = """//! Tablas de la capa física LCN y de la radio 2064. Generadas por
//! `extraer-tablas.py` desde brcmsmac (`phytbl_lcn.c` y `phy_lcn.c`, licencia
//! ISC, Copyright (c) 2010 Broadcom Corporation). No se editan a mano.

use crate::fisica::Datos;

"""


def lcn(directorio, destino):
    tablas = leer(directorio, "phytbl_lcn.c")
    fisica = leer(directorio, "phy_lcn.c")
    tipos = {
        nombre: int(bits)
        for bits, nombre in re.findall(r"static const u(8|16|32) (\w+)\[\]\s*=", tablas)
    }
    partes = []

    def datos(nombre, rs):
        bits = tipos[nombre]
        partes.append(arreglo(rs, "u%d" % bits, numeros(bloque(tablas, nombre))))
        return {8: "B", 16: "M", 32: "L"}[bits]

    # Las tablas fijas: (arreglo, identificador, desplazamiento).
    fijas = []
    info = bloque(tablas, "dot11lcnphytbl_info_rev0")
    for i, m in enumerate(
        re.finditer(r"\{\s*&(\w+),\s*ARRAY_SIZE\(\w+\),\s*(\d+),\s*(\d+),\s*(\d+)\s*\}", info)
    ):
        nombre, ident, desde, _ = m.groups()
        rs = nombre.replace("dot11lcn_", "").replace("_rev0", "").upper()
        letra = datos(nombre, rs)
        fijas.append("    (%s, %s, Datos::%s(&%s))," % (ident, desde, letra, rs))
    partes.append(
        "/// (identificador, desplazamiento, contenido).\npub static FIJAS: [(u16, u16, Datos); %d] = [\n%s\n];\n"
        % (len(fijas), "\n".join(fijas))
    )
    for nombre, rs in [
        ("dot11lcn_sw_ctrl_tbl_4313_rev0", "CONMUTADOR"),
        ("dot11lcn_sw_ctrl_tbl_4313_ipa_rev0_combo", "CONMUTADOR_BT"),
        ("dot11lcn_sw_ctrl_tbl_4313_epa_rev0", "CONMUTADOR_EPA"),
        ("dot11lcn_sw_ctrl_tbl_4313_epa_rev0_combo", "CONMUTADOR_BT_EPA"),
        ("dot11lcn_sw_ctrl_tbl_4313_bt_epa_p250_rev0", "CONMUTADOR_BT_EPA_P250"),
    ]:
        datos(nombre, rs)
    for nombre, rs in [
        ("dot11lcnphy_2GHz_gaintable_rev0", "GANANCIAS_IPA"),
        ("dot11lcnphy_2GHz_extPA_gaintable_rev0", "GANANCIAS_EPA"),
    ]:
        entradas = [numeros(f) for f in filas(bloque(tablas, nombre))]
        partes.append(
            "/// (gm, pga, pad, dac, multiplicador de banda base).\n"
            "pub static %s: [[u8; 5]; %d] = [\n%s\n];\n"
            % (rs, len(entradas), "\n".join("    [%s]," % ", ".join(map(str, e)) for e in entradas))
        )
    nombres = definiciones(fisica)
    radio = []
    for f in filas(bloque(fisica, "lcnphy_radio_regs_2064")):
        direccion, _, g, _, hacer_g = numeros(f, nombres)
        if direccion != 0xFFFF and hacer_g:
            radio.append("    (0x%03X, 0x%02X)," % (direccion, g))
    partes.append(
        "/// Valores de partida de la radio 2064 en 2,4 GHz.\npub static RADIO_2064: [(u16, u16); %d] = [\n%s\n];\n"
        % (len(radio), "\n".join(radio))
    )
    for nombre, rs in [
        ("LCNPHY_txdigfiltcoeffs_cck", "FILTROS_CCK"),
        ("LCNPHY_txdigfiltcoeffs_ofdm", "FILTROS_OFDM"),
    ]:
        entradas = [numeros(f) for f in filas(bloque(fisica, nombre))]
        partes.append(
            "/// La primera palabra es el tipo de filtro.\npub static %s: [[u16; 17]; %d] = [\n%s\n];\n"
            % (rs, len(entradas), "\n".join("    [%s]," % ", ".join(map(str, e)) for e in entradas))
        )
    partes.append(arreglo("ESCALERA_LOFT", "u16", numeros(bloque(fisica, "lcnphy_iqcal_loft_gainladder"), nombres)))
    partes.append(arreglo("ESCALERA_IQ", "u16", numeros(bloque(fisica, "lcnphy_iqcal_ir_gainladder"), nombres)))
    sfo = [numeros(f) for f in filas(bloque(fisica, "lcnphy_sfo_cfg"))]
    partes.append(
        "/// Centro de la portadora por canal (1 a 14).\npub static CENTRO: [(u16, u16); %d] = [\n%s\n];\n"
        % (len(sfo), "\n".join("    (%d, %d)," % (a, b) for a, b in sfo))
    )
    partes.append(
        arreglo("RSSI_POR_GANANCIA", "i8", numeros(bloque(leer(directorio, "phy_cmn.c"), "lcnphy_gain_index_offset_for_pkt_rssi")))
    )
    escribir(destino, partes, CABECERA_LCN)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    aqui = os.path.dirname(os.path.abspath(__file__))
    lcn(sys.argv[1], os.path.join(aqui, "src", "fisica", "lcn", "tablas.rs"))
