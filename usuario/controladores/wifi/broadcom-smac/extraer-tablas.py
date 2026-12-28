#!/usr/bin/env python3
"""Saca las tablas de números de las capas físicas a partir de brcmsmac (ISC) y,
para las capas LP y HT, que brcmsmac no trae, de b43 (GPL: solo los números del
aparato, ningún código).

Uso: python3 -I extraer-tablas.py DIRECTORIO

DIRECTORIO contiene `phytbl_lcn.c`, `phy_lcn.c`, `phy_cmn.c`, `phytbl_n.c` y
`phy_n.c` de
brcm80211/brcmsmac/phy/, y `tables_lpphy.c`, `phy_lp.c`, `phy_lp.h`, `tables_phy_ht.c` y
`radio_2059.c` de b43/, tal como se publican. Escribe junto a este programa los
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


# --- N (revisiones 1 a 6, radios 2055 y 2056) ---

CABECERA_N = """//! Tablas de la capa física N (revisiones 1 a 6) y de las radios 2055 y 2056.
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

    # Las revisiones 1 y 2, con la radio 2055.
    antiguas = []
    for lista in ["mimophytbl_info_rev0", "mimophytbl_info_rev0_volatile"]:
        for m in re.finditer(
            r"\{\s*&(\w+),\s*ARRAY_SIZE\(\w+\),\s*(\d+),\s*(\d+),\s*(\d+)\s*\}",
            bloque(tablas, lista),
        ):
            nombre, ident, desde, _ = m.groups()
            antiguas.append("    (%s, %s, %s)," % (ident, desde, datos(nombre)))
    partes.append(
        "/// Las tablas de las revisiones 1 y 2.\n"
        "pub static ESTATICAS_REV0: [(u16, u16, Datos); %d] = [\n%s\n];\n" % (len(antiguas), "\n".join(antiguas))
    )
    partes.append(arreglo("GANANCIAS_REV0", "u32", numeros(bloque(fisica, "nphy_tpc_txgain"))))
    valores = []
    for f in filas(bloque(fisica, "regs_2055")):
        registro, _, en_2g, _, escribe_2g = numeros(f)
        if registro != 0xFFFF and escribe_2g:
            valores.append("(0x%02X, 0x%02X)" % (registro, en_2g))
    lineas = ["    " + ", ".join(valores[j : j + 6]) + "," for j in range(0, len(valores), 6)]
    partes.append(
        "/// Valores de partida de la radio 2055 en 2,4 GHz.\n"
        "pub static RADIO_2055: [(u16, u16); %d] = [\n%s\n];\n" % (len(valores), "\n".join(lineas))
    )
    canales = []
    for f in filas(bloque(fisica, "chan_info_nphy_2055")):
        v = numeros(f)
        if 2412 <= v[1] <= 2484:
            if len(v) != 31:
                raise SystemExit("fila de canal inesperada de la radio 2055")
            r = v[3:25]
            # En el orden en que se escriben: MOD0 antes que MOD1.
            r[1], r[2] = r[2], r[1]
            canales.append((v[0], r, v[25:]))
    if [c[0] for c in canales] != list(range(1, 15)):
        raise SystemExit("faltan canales de la radio 2055")
    partes.append(
        "/// Un canal de la radio 2055: sus 22 registros, en el orden de escritura, y\n"
        "/// los 6 de ancho de banda de la capa.\n"
        "pub struct Canal2055 {\n    pub radio: [u8; 22],\n    pub banda: [u16; 6],\n}\n"
    )
    lineas = [
        "    Canal2055 { radio: [%s], banda: [%s] },"
        % (", ".join("0x%02X" % x for x in r), ", ".join("0x%04X" % x for x in b))
        for _, r, b in canales
    ]
    partes.append("pub static CANALES_2055: [Canal2055; 14] = [\n%s\n];\n" % "\n".join(lineas))
    escribir(destino, partes, CABECERA_N)


# --- LP (revisiones 0 y 1, radio 2062) ---

CABECERA_LP = """//! Tablas de la capa física LP (revisiones 0 y 1) y de la radio 2062, en
//! 2,4 GHz. Generadas por `extraer-tablas.py`. brcmsmac no trae esta capa: son
//! los números del aparato que están en b43 (`tables_lpphy.c` y `phy_lp.c`,
//! GPL), sin nada de su código. No se editan a mano.

use crate::fisica::Datos;

"""


def campos(fila, nombres):
    """Los `.nombre = valor` de una fila."""
    d = {}
    for nombre, v in re.findall(r"\.(\w+(?:\[\d+\])?)\s*=\s*([^,}]+)", fila):
        d[nombre] = valor(v, nombres)
    return d


def lp(directorio, destino):
    tablas = leer(directorio, "tables_lpphy.c")
    fisica = leer(directorio, "phy_lp.c")
    cabecera = leer(directorio, "phy_lp.h")
    nombres = {"B206X_FLAG_A": 1, "B206X_FLAG_G": 2}
    for nombre, macro, v in re.findall(r"#define\s+(B2062_\w+)\s+B43_LP_(NORTH|SOUTH)\((0x[0-9a-fA-F]+)\)", cabecera):
        nombres[nombre] = int(v, 16) | (0x4000 if macro == "SOUTH" else 0)
    tipos = {
        nombre: int(bits)
        for bits, nombre in re.findall(r"static const u(8|16|32) (\w+)\[\]\s*=", tablas)
    }
    partes = []

    def datos(nombre, rs):
        bits = tipos[nombre]
        partes.append(arreglo(rs, "u%d" % bits, numeros(bloque(tablas, nombre))).replace("pub static", "static", 1))
        return "Datos::%s(&%s)" % ({8: "B", 16: "M", 32: "L"}[bits], rs)

    # (arreglo de b43, nombre, identificador de la tabla en el aparato).
    estaticas = []
    for nombre, rs, ident in [
        ("lpphy_min_sig_sq_table", "SENAL_MINIMA", 2),
        ("lpphy_rev01_noise_scale_table", "ESCALA_DE_RUIDO", 1),
        ("lpphy_crs_gain_nft_table", "GANANCIA_DE_DETECCION", 14),
        ("lpphy_rev01_filter_control_table", "FILTROS", 8),
        ("lpphy_rev01_ps_control_table", "AHORRO", 9),
        ("lpphy_pll_fraction_table", "FRACCION_DEL_PLL", 6),
        ("lpphy_iqlo_cal_table", "CALIBRACION_IQ_LO", 0),
        ("lpphy_gain_delta_table", "DELTA_DE_GANANCIA", 15),
        ("lpphy_tx_power_control_table", "CONTROL_DE_POTENCIA", 10),
    ]:
        estaticas.append("    (%d, %s)," % (ident, datos(nombre, rs)))
    partes.append(
        "/// (identificador, contenido), desde el desplazamiento 0.\n"
        "pub static ESTATICAS: [(u16, Datos); %d] = [\n%s\n];\n" % (len(estaticas), "\n".join(estaticas))
    )
    for rev in (0, 1):
        partes.append(
            "/// La de ganancia de recepción de OFDM y CCK, para las tablas 12 y 13.\n"
            + arreglo("GANANCIA_RX_%d" % rev, "u16", numeros(bloque(tablas, "lpphy_rev%d_ofdm_cck_gain_table" % rev)))
        )
    for rev in (0, 1):
        for clase, rs in [("nopa", "SIN_AMPLIFICADOR"), ("2ghz", "2G")]:
            entradas = []
            for f in filas(bloque(tablas, "lpphy_rev%d_%s_tx_gain_table" % (rev, clase))):
                c = campos(f, {})
                entradas.append([c["gm"], c["pga"], c["pad"], c["dac"], c["bb_mult"]])
            if len(entradas) < 128:
                raise SystemExit("tabla de ganancias de envío incompleta")
            # La tabla del aparato tiene 128 entradas; lo que sobre no se usa.
            entradas = entradas[:128]
            partes.append(
                "/// (gm, pga, pad, dac, multiplicador de banda base).\n"
                "pub static ENVIO_%s_%d: [[u8; 5]; 128] = [\n%s\n];\n"
                % (rs, rev, "\n".join("    [%s]," % ", ".join(map(str, e)) for e in entradas))
            )
    radio = []
    for f in filas(bloque(tablas, "b2062_init_tab")):
        c = campos(f, nombres)
        if c["flags"] & 2:
            radio.append("    (0x%04X, 0x%04X)," % (c["offset"], c["value_g"]))
    partes.append(
        "/// Valores de partida de la radio 2062 en 2,4 GHz.\npub static RADIO_2062: [(u16, u16); %d] = [\n%s\n];\n"
        % (len(radio), "\n".join(radio))
    )
    canales = []
    for f in filas(bloque(fisica, "b2062_chantbl")):
        c = campos(f, {})
        if c["channel"] <= 14 and c["freq"] < 3000:
            canales.append([c["data[%d]" % i] for i in range(9)])
    if len(canales) != 14:
        raise SystemExit("faltan canales de la radio 2062")
    partes.append(
        "/// Los nueve registros de la radio de cada canal (1 a 14).\npub static CANALES: [[u8; 9]; 14] = [\n%s\n];\n"
        % "\n".join("    [%s]," % ", ".join("0x%02X" % x for x in c) for c in canales)
    )
    iq = [campos(f, {}) for f in filas(bloque(fisica, "lpphy_rev0_1_iq_table"))]
    iq = [c for c in iq if c["chan"] <= 14]
    if [c["chan"] for c in iq] != list(range(1, 15)):
        raise SystemExit("faltan canales en la tabla de compensación")
    partes.append(
        "/// (c1, c0) de partida de la compensación I/Q en recepción, por canal.\n"
        "pub static COMPENSACION_IQ: [(i8, i8); 14] = [\n%s\n];\n"
        % "\n".join("    (%d, %d)," % (c["c1"], c["c0"]) for c in iq)
    )
    partes.append(
        "/// La potencia que daría el filtro ideal para cada tono de la calibración RC.\n"
        + arreglo("POTENCIA_IDEAL", "u32", numeros(bloque(fisica, "ideal_pwr_table")))
    )
    escribir(destino, partes, CABECERA_LP)


# --- HT (radio 2059) ---

CABECERA_HT = """//! Tablas de la capa física HT y de la radio 2059, en 2,4 GHz. Generadas por
//! `extraer-tablas.py`. brcmsmac no trae esta capa: son los números del aparato
//! que están en b43 (`tables_phy_ht.c` y `radio_2059.c`, GPL), sin nada de su
//! código. No se editan a mano.

use crate::fisica::Datos;

"""


def ht(directorio, destino):
    tablas = leer(directorio, "tables_phy_ht.c")
    radio = leer(directorio, "radio_2059.c")
    tipos = {
        nombre: int(bits)
        for bits, nombre in re.findall(r"\bu(8|16|32) (\w+)\[\]\s*=", tablas)
    }
    partes = []

    def datos(nombre):
        bits = tipos[nombre]
        rs = nombre.replace("b43_httab_", "T").upper()
        partes.append(arreglo(rs, "u%d" % bits, numeros(bloque(tablas, nombre))).replace("pub static", "static", 1))
        return "Datos::%s(&%s)" % ({8: "B", 16: "M", 32: "L"}[bits], rs)

    cargas = []
    for ident, desde, nombre in re.findall(
        r"httab_upload\(dev, B43_HTTAB(?:8|16|32)\((\w+), (\w+)\), (\w+)\)", tablas
    ):
        cargas.append("    (%d, 0x%03X, %s)," % (int(ident, 0), int(desde, 0), datos(nombre)))
    if len(cargas) != 24:
        raise SystemExit("no están las 24 tablas de la capa HT")
    partes.append(
        "/// (identificador, desplazamiento, contenido).\n"
        "pub static ESTATICAS: [(u16, u16, Datos); %d] = [\n%s\n];\n" % (len(cargas), "\n".join(cargas))
    )
    partes.append(
        "/// Las ganancias que se ponen al final, sobre la tabla 26 desde 0xC0.\n"
        + arreglo("GANANCIAS_FINALES", "u32", numeros(bloque(tablas, "b43_httab_0x1a_0xc0_late")))
    )
    inicio = filas(bloque(radio, "r2059_phy_rev1_init"))
    partes.append(
        "/// Valores de partida de la radio 2059 (capa de revisión 1).\n"
        "pub static RADIO_2059: [(u16, u16); %d] = [\n%s\n];\n"
        % (len(inicio), "\n".join("    (0x%03X, 0x%02X)," % tuple(numeros(f)) for f in inicio))
    )
    canales = []
    for m in re.finditer(r"\.freq\s*=\s*(\d+),\s*RADIOREGS\(([^)]*)\),\s*PHYREGS\(([^)]*)\)", radio):
        frecuencia = int(m.group(1))
        if frecuencia < 3000:
            r_ = numeros(m.group(2))
            b = numeros(m.group(3))
            if len(r_) != 21 or len(b) != 6:
                raise SystemExit("canal de la radio 2059 mal formado")
            canales.append((frecuencia, r_, b))
    if [c[0] for c in canales] != [2412 + 5 * i for i in range(13)]:
        raise SystemExit("faltan canales de la radio 2059")
    partes.append(
        "/// Un canal: los 13 registros del sintetizador, los 8 de cada cadena y los\n"
        "/// 6 de ancho de banda de la capa.\n"
        "pub struct Canal {\n    pub sintetizador: [u8; 13],\n    pub cadena: [u8; 8],\n    pub banda: [u16; 6],\n}\n"
    )
    lineas = [
        "    Canal { sintetizador: [%s], cadena: [%s], banda: [%s] },"
        % (
            ", ".join("0x%02X" % x for x in r_[:13]),
            ", ".join("0x%02X" % x for x in r_[13:]),
            ", ".join("0x%04X" % x for x in b),
        )
        for _, r_, b in canales
    ]
    partes.append("/// Canales 1 a 13.\npub static CANALES: [Canal; 13] = [\n%s\n];\n" % "\n".join(lineas))
    escribir(destino, partes, CABECERA_HT)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    aqui = os.path.dirname(os.path.abspath(__file__))
    lcn(sys.argv[1], os.path.join(aqui, "src", "fisica", "lcn", "tablas.rs"))
    n(sys.argv[1], os.path.join(aqui, "src", "fisica", "n", "tablas.rs"))
    lp(sys.argv[1], os.path.join(aqui, "src", "fisica", "lp", "tablas.rs"))
    ht(sys.argv[1], os.path.join(aqui, "src", "fisica", "ht", "tablas.rs"))
