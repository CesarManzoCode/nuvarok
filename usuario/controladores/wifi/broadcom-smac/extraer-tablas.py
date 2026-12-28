#!/usr/bin/env python3
"""Saca las tablas de números de las capas físicas a partir de brcmsmac (ISC).

Uso: python3 -I extraer-tablas.py DIRECTORIO

DIRECTORIO contiene `phytbl_lcn.c`, `phy_lcn.c`, `phy_cmn.c`, `phytbl_n.c` y
`phy_n.c` de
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


# --- N (revisiones 3 a 6, radio 2056) ---

CABECERA_N = """//! Tablas de la capa física N (revisiones 3 a 6) y de la radio 2056.
//! Generadas por `extraer-tablas.py` desde brcmsmac (`phytbl_n.c` y `phy_n.c`,
//! licencia ISC, Copyright (c) 2010 Broadcom Corporation). No se editan a mano.

use crate::fisica::Datos;

"""

# Las variantes de la radio 2056: revisión 3, revisión 4 y, desde la 5 de la
# capa, según la revisión de la radio (5, 6, 7 o 9, 8 y 11).
VARIANTES_2056 = ["", "_A1", "_rev5", "_rev6", "_rev7", "_rev8", "_rev11"]
CANALES_2056 = [
    "chan_info_nphyrev3_2056",
    "chan_info_nphyrev4_2056_A1",
    "chan_info_nphyrev5_2056v5",
    "chan_info_nphyrev6_2056v6",
    "chan_info_nphyrev5n6_2056v7",
    "chan_info_nphyrev6_2056v8",
    "chan_info_nphyrev6_2056v11",
]


def n(directorio, destino):
    tablas = leer(directorio, "phytbl_n.c")
    fisica = leer(directorio, "phy_n.c")
    tipos = {
        nombre: int(bits)
        for bits, nombre in re.findall(r"\bu(8|16|32) (\w+)\[\]\s*=", tablas)
    }
    partes = []
    hechas = {}

    def datos(nombre):
        rs = nombre.replace("_tbl", "").upper()
        bits = tipos[nombre]
        if rs not in hechas:
            partes.append(arreglo(rs, "u%d" % bits, numeros(bloque(tablas, nombre))).replace("pub static", "static", 1))
            hechas[rs] = {8: "B", 16: "M", 32: "L"}[bits]
        return "Datos::%s(&%s)" % (hechas[rs], rs)

    estaticas = []
    for m in re.finditer(
        r"\{\s*&(\w+),\s*ARRAY_SIZE\(\w+\),\s*(\d+),\s*(\d+),\s*(\d+)\s*\}",
        bloque(tablas, "mimophytbl_info_rev3"),
    ):
        nombre, ident, desde, _ = m.groups()
        estaticas.append("    (%s, %s, %s)," % (ident, desde, datos(nombre)))
    partes.append(
        "/// (identificador, desplazamiento, contenido).\npub static ESTATICAS: [(u16, u16, Datos); %d] = [\n%s\n];\n"
        % (len(estaticas), "\n".join(estaticas))
    )
    conmutador = [datos("ant_swctrl_tbl_rev3" + v) for v in ["", "_1", "_2", "_3"]]
    partes.append(
        "/// Conmutador de antena, según lo que diga la placa de su frontal.\n"
        "pub static CONMUTADOR: [Datos; 4] = [\n%s\n];\n" % "\n".join("    %s," % c for c in conmutador)
    )

    for nombre, rs in [
        ("nphy_tpc_txgain_rev3", "GANANCIAS_EPA"),
        ("nphy_tpc_txgain_HiPwrEPA", "GANANCIAS_EPA_ALTA"),
        ("nphy_tpc_txgain_ipa", "GANANCIAS_IPA"),
        ("nphy_tpc_txgain_ipa_rev5", "GANANCIAS_IPA_REV5"),
        ("nphy_tpc_txgain_ipa_rev6", "GANANCIAS_IPA_REV6"),
    ]:
        partes.append(arreglo(rs, "u32", numeros(bloque(fisica, nombre))))
    partes.append(
        "/// Corrección de potencia por paso del PGA, con amplificador interno.\n"
        + arreglo("DELTA_IPA_2G", "i16", numeros(bloque(fisica, "nphy_papd_pga_gain_delta_ipa_2g")))
    )
    filtros = [numeros(f) for f in filas(bloque(fisica, "NPHY_IPA_REV4_txdigi_filtcoeffs"))]
    partes.append(
        "/// Filtros digitales de envío.\npub static FILTROS: [[u16; 15]; %d] = [\n%s\n];\n"
        % (len(filtros), "\n".join("    [%s]," % ", ".join(str(v & 0xFFFF) for v in e) for e in filtros))
    )

    # La radio: solo lo que se escribe en 2,4 GHz, como (registro, valor).
    nombres_radio = []
    cp2 = []
    for bloque_radio, rs in [("SYN", "SIN"), ("TX", "ENVIO"), ("RX", "RECEPCION")]:
        for i, v in enumerate(VARIANTES_2056):
            entradas = [numeros(f) for f in filas(bloque(fisica, "regs_%s_2056%s" % (bloque_radio, v)))]
            validas = [e for e in entradas if e[0] != 0xFFFF]
            if bloque_radio == "SYN":
                cp2.append(entradas[0x49 - 2][2])
            escritas = ["(0x%02X, 0x%02X)" % (e[0], e[2]) for e in validas if e[4]]
            lineas = ["    " + ", ".join(escritas[j : j + 6]) + "," for j in range(0, len(escritas), 6)]
            partes.append("static %s_%d: [(u16, u16); %d] = [\n%s\n];\n" % (rs, i, len(escritas), "\n".join(lineas)))
        partes.append(
            "pub static %s: [&[(u16, u16)]; 7] = [%s];\n" % (rs, ", ".join("&%s_%d" % (rs, i) for i in range(7)))
        )
    partes.append(
        "/// El valor de la bomba de carga del PLL en 2,4 GHz, por variante.\n"
        + arreglo("BOMBA_2G", "u16", cp2)
    )

    partes.append(
        "/// Un canal de 2,4 GHz: frecuencia, los 37 registros de la radio y los\n"
        "/// 6 de ancho de banda de la capa.\n"
        "pub struct Canal {\n    pub frecuencia: u16,\n    pub radio: [u8; 37],\n    pub banda: [u16; 6],\n}\n"
    )
    for i, nombre in enumerate(CANALES_2056):
        canales = []
        for f in filas(bloque(fisica, nombre)):
            v = numeros(f)
            if not 2412 <= v[1] <= 2484:
                continue
            if len(v) != 45:
                raise SystemExit("fila de canal inesperada en " + nombre)
            canales.append(v)
        if [c[0] for c in canales] != list(range(1, 15)):
            raise SystemExit("faltan canales en " + nombre)
        lineas = [
            "    Canal { frecuencia: %d, radio: [%s], banda: [%s] },"
            % (c[1], ", ".join("0x%02X" % x for x in c[2:39]), ", ".join("0x%04X" % x for x in c[39:]))
            for c in canales
        ]
        partes.append("static CANALES_%d: [Canal; 14] = [\n%s\n];\n" % (i, "\n".join(lineas)))
    partes.append("pub static CANALES: [&[Canal; 14]; 7] = [%s];\n" % ", ".join("&CANALES_%d" % i for i in range(7)))
    escribir(destino, partes, CABECERA_N)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    aqui = os.path.dirname(os.path.abspath(__file__))
    lcn(sys.argv[1], os.path.join(aqui, "src", "fisica", "lcn", "tablas.rs"))
    n(sys.argv[1], os.path.join(aqui, "src", "fisica", "n", "tablas.rs"))
