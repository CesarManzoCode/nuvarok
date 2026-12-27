#!/usr/bin/env python3
"""Saca de los fuentes de rtl818x las tablas de radio y PHY y las deja en
`src/tablas.rs`. Uso: extraer_tablas.py <carpeta rtl818x> <salida>"""

import os
import re
import sys


def limpio(ruta):
    with open(ruta, errors="replace") as f:
        s = f.read()
    s = re.sub(r"/\*.*?\*/", "", s, flags=re.S)
    return re.sub(r"//[^\n]*", "", s)


def arreglo(texto, nombre):
    m = re.search(r"\b%s\[\](?:\[\d+\])?\s*=\s*\{(.*?)\};" % nombre, texto, re.S)
    if not m:
        sys.exit("falta el arreglo " + nombre)
    cuerpo = re.sub(r"[{}]", " ", m.group(1))
    return [int(v.strip(), 0) for v in cuerpo.split(",") if v.strip()]


def funcion(texto, nombre):
    m = re.search(r"\n[^\n]*\b%s\s*\([^)]*\)\s*\{(.*?)\n\}" % nombre, texto, re.S)
    if not m:
        sys.exit("falta la función " + nombre)
    return m.group(1)


def numero(s):
    return int(s.strip(), 0)


def radio_inicial(cuerpo):
    """Las primeras dieciséis escrituras constantes a la radio (0x0 a 0xF)."""
    pares = re.findall(r"rtl8225_write\(dev,\s*(0x[0-9a-fA-F]+),\s*([^)]+)\)", cuerpo)[:16]
    salida = []
    for i, (r, v) in enumerate(pares):
        if numero(r) != i:
            sys.exit("la radio no empieza por los registros 0 a 15 en orden")
        v = v.strip()
        # En PCI el registro 7 se escribe con el primer canal.
        salida.append((i, 0x085C if v == "rtl8225_chan[0]" else numero(v)))
    if len(salida) != 16:
        sys.exit("no hay dieciséis escrituras iniciales")
    return salida


def phy(cuerpo):
    """Las escrituras constantes a OFDM y CCK hasta la primera potencia."""
    fin = cuerpo.find("set_tx_power(dev")
    if fin >= 0:
        cuerpo = cuerpo[:fin]
    patron = r"rtl8225_write_phy_(ofdm|cck)\(dev,\s*(0x[0-9a-fA-F]+),\s*(0x[0-9a-fA-F]+|[^;]*?)\)\s*;"
    salida = []
    for clase, r, v in re.findall(patron, cuerpo):
        v = v.strip()
        if not re.fullmatch(r"0x[0-9a-fA-F]+|\d+", v):
            continue
        salida.append((numero(r), numero(v) | (0x10000 if clase == "cck" else 0)))
    if not salida:
        sys.exit("sin escrituras de PHY")
    return salida


def emitir(out, nombre, tipo, valores, ancho, por_linea):
    out.append("pub const %s: [%s; %d] = [" % (nombre, tipo, len(valores)))
    for i in range(0, len(valores), por_linea):
        trozo = valores[i:i + por_linea]
        out.append("    " + " ".join(ancho % v + "," for v in trozo))
    out.append("];")
    out.append("")


def main():
    base, salida = sys.argv[1], sys.argv[2]
    usb = limpio(os.path.join(base, "rtl8187", "rtl8225.c"))
    usbdev = limpio(os.path.join(base, "rtl8187", "dev.c"))
    pci = limpio(os.path.join(base, "rtl8180", "rtl8225.c"))
    sa = limpio(os.path.join(base, "rtl8180", "sa2400.c"))
    mx = limpio(os.path.join(base, "rtl8180", "max2820.c"))

    out = [
        "//! Tablas de radio y PHY de los chips 802.11b/g. Generado por",
        "//! `herramientas/extraer_tablas.py`: no se edita a mano.",
        "",
    ]
    iguales = ["rtl8225bcd_rxgain", "rtl8225_agc", "rtl8225_gain", "rtl8225_threshold",
               "rtl8225_tx_gain_cck_ofdm", "rtl8225_tx_power_cck", "rtl8225_tx_power_cck_ch14",
               "rtl8225_tx_power_ofdm", "rtl8225_chan"]
    for n in iguales:
        if arreglo(usb, n) != arreglo(pci, n):
            sys.exit("la tabla %s difiere entre PCI y USB" % n)

    def u8(nombre, fuente, origen):
        emitir(out, nombre, "u8", arreglo(fuente, origen), "0x%02x", 8)

    def u16(nombre, fuente, origen):
        emitir(out, nombre, "u16", arreglo(fuente, origen), "0x%04x", 8)

    u16("RXGAIN_BCD", usb, "rtl8225bcd_rxgain")
    u16("RXGAIN_Z2_USB", usb, "rtl8225z2_rxgain")
    u16("RXGAIN_Z2_PCI", pci, "rtl8225z2_rxgain")
    u8("AGC", usb, "rtl8225_agc")
    u8("AGC_Z2_B", usb, "rtl8225z2_agc")
    u8("OFDM_Z2_B", usb, "rtl8225z2_ofdm")
    u8("GANANCIA", usb, "rtl8225_gain")
    u8("GANANCIA_Z2", usb, "rtl8225z2_gain_bg")
    u8("UMBRAL", usb, "rtl8225_threshold")
    u8("GANANCIA_TX", usb, "rtl8225_tx_gain_cck_ofdm")
    u8("POTENCIA_CCK", usb, "rtl8225_tx_power_cck")
    u8("POTENCIA_CCK_14", usb, "rtl8225_tx_power_cck_ch14")
    u8("POTENCIA_OFDM", usb, "rtl8225_tx_power_ofdm")
    u8("GANANCIA_TX_Z2", usb, "rtl8225z2_tx_gain_cck_ofdm")
    u8("POTENCIA_CCK_Z2", usb, "rtl8225z2_tx_power_cck")
    u8("POTENCIA_CCK_Z2_14", usb, "rtl8225z2_tx_power_cck_ch14")
    u8("POTENCIA_CCK_Z2_PCI", pci, "rtl8225z2_tx_power_cck")
    u8("POTENCIA_CCK_Z2_PCI_14", pci, "rtl8225z2_tx_power_cck_ch14")
    u8("POTENCIA_CCK_Z2_PCI_A", pci, "rtl8225z2_tx_power_cck_A")
    u8("POTENCIA_CCK_Z2_PCI_B", pci, "rtl8225z2_tx_power_cck_B")
    emitir(out, "CANAL_8225", "u16", arreglo(usb, "rtl8225_chan"), "0x%04x", 8)
    emitir(out, "CANAL_SA2400", "u32", arreglo(sa, "sa2400_chan"), "0x%06x", 7)
    emitir(out, "CANAL_MAX2820", "u32", arreglo(mx, "max2820_chan"), "%d", 7)
    u8("RSSI_SA2400", sa, "sa2400_rf_rssi_map")

    tripletes = arreglo(usbdev, "rtl8187b_reg_table")
    if len(tripletes) % 3:
        sys.exit("la tabla del 8187B no viene de a tres")
    out.append("/// Registro, valor y página.")
    out.append("pub const MAC_8187B: [(u8, u8, u8); %d] = [" % (len(tripletes) // 3))
    for i in range(0, len(tripletes), 12):
        t = tripletes[i:i + 12]
        out.append("    " + " ".join("(0x%02x, 0x%02x, %d)," % tuple(t[k:k + 3]) for k in range(0, len(t), 3)))
    out.append("];")
    out.append("")

    for nombre, fuente, f in [
        ("RADIO_8225_USB", usb, "rtl8225_rf_init"),
        ("RADIO_Z2_USB", usb, "rtl8225z2_rf_init"),
        ("RADIO_Z2_B", usb, "rtl8225z2_b_rf_init"),
        ("RADIO_8225_PCI", pci, "rtl8225_rf_init"),
        ("RADIO_Z2_PCI", pci, "rtl8225z2_rf_init"),
    ]:
        pares = radio_inicial(funcion(fuente, f))
        emitir(out, nombre, "u16", [v for _, v in pares], "0x%03x", 8)

    for nombre, fuente, f in [
        ("PHY_8225_USB", usb, "rtl8225_rf_init"),
        ("PHY_Z2_USB", usb, "rtl8225z2_rf_init"),
        ("PHY_8225_PCI", pci, "rtl8225_rf_init"),
        ("PHY_Z2_PCI", pci, "rtl8225z2_rf_init"),
    ]:
        lista = phy(funcion(fuente, f))
        out.append("/// Dirección y dato tal como van al PHY (el bit 16 elige CCK).")
        out.append("pub const %s: [(u8, u32); %d] = [" % (nombre, len(lista)))
        for i in range(0, len(lista), 5):
            out.append("    " + " ".join("(0x%02x, 0x%05x)," % p for p in lista[i:i + 5]))
        out.append("];")
        out.append("")

    with open(salida, "w") as f:
        f.write("\n".join(out))


if __name__ == "__main__":
    main()
