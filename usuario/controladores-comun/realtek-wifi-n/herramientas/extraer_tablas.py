#!/usr/bin/env python3
"""Saca de las fuentes públicas de referencia las tablas de registros de los chips
Realtek 802.11n y las deja en `../tablas/*.bin`: pares (dirección, valor) de 32
bits en little endian, sin los finales de cada fuente. Los marcadores de retardo
y de condición van tal cual: los entiende `tablas.rs`.

Uso: python3 -I extraer_tablas.py <linux> <rtl8189es> <rtl8189fs> <rtl8723bs>
  <linux>: árbol con drivers/net/wireless/realtek/{rtl8xxxu,rtlwifi}
  <rtl8189es>, <rtl8189fs>: árboles de github.com/jwrdegoede/rtl8189ES_linux
  <rtl8723bs>: carpeta con HalHWImg8723B_{BB,MAC,RF}.c (staging de Linux 6.12)
"""
import glob
import os
import re
import struct
import sys

linux, es, fs, bs = sys.argv[1:5]
salida = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "tablas")


def texto(rutas):
    todo = ""
    for r in rutas:
        with open(r, errors="replace") as f:
            s = f.read()
        s = re.sub(r"/\*.*?\*/", "", s, flags=re.S)
        todo += re.sub(r"//[^\n]*", "", s) + "\n"
    return todo


def arreglo(fuente, nombre):
    m = re.search(r"\b%s\s*(?:\[[^\]]*\])?\s*=\s*\{(.*?)\}\s*;" % nombre, fuente, flags=re.S)
    if not m:
        sys.exit("no está el arreglo %s" % nombre)
    return m.group(1)


def pares(fuente, nombre):
    cuerpo = arreglo(fuente, nombre)
    n = [int(x, 16) for x in re.findall(r"0x[0-9A-Fa-f]+", cuerpo)]
    if len(n) % 2:
        sys.exit("%s: %d números, no son pares" % (nombre, len(n)))
    p = list(zip(n[::2], n[1::2]))
    # Los finales de rtl8xxxu.
    while p and p[-1] in ((0xFFFF, 0xFFFFFFFF), (0xFF, 0xFFFFFFFF), (0xFFFF, 0xFF)):
        p.pop()
    return p


def guardar(archivo, fuente, nombre):
    with open(os.path.join(salida, archivo + ".bin"), "wb") as f:
        for a, v in pares(fuente, nombre):
            f.write(struct.pack("<II", a, v))


def uno(patron):
    r = glob.glob(patron, recursive=True)
    if len(r) != 1:
        sys.exit("%s: %d archivos" % (patron, len(r)))
    return r[0]


usb = texto(sorted(glob.glob(linux + "/drivers/net/wireless/realtek/rtl8xxxu/*.c")))
for archivo, nombre in [
    ("u_8192c_mac", "rtl8192cu_mac_init_table"),
    ("u_8192c_bb2t", "rtl8192cu_phy_2t_init_table"),
    ("u_8192c_bb1t", "rtl8723a_phy_1t_init_table"),
    ("u_8188ru_bb", "rtl8188ru_phy_1t_highpa_table"),
    ("u_gen1_agc", "rtl8xxx_agc_standard_table"),
    ("u_gen1_agcpa", "rtl8xxx_agc_highpa_table"),
    ("u_8192c_a2t", "rtl8192cu_radioa_2t_init_table"),
    ("u_8192c_b2t", "rtl8192cu_radiob_2t_init_table"),
    ("u_8192c_a1t", "rtl8192cu_radioa_1t_init_table"),
    ("u_8188ru_a", "rtl8188ru_radioa_1t_highpa_table"),
    ("u_8723a_mac", "rtl8723au_mac_init_table"),
    ("u_8723a_a", "rtl8723au_radioa_1t_init_table"),
    ("u_8188e_mac", "rtl8188e_mac_init_table"),
    ("u_8188e_bb", "rtl8188eu_phy_init_table"),
    ("u_8188e_agc", "rtl8188e_agc_table"),
    ("u_8188e_a", "rtl8188eu_radioa_init_table"),
    ("u_8188f_mac", "rtl8188f_mac_init_table"),
    ("u_8188f_bb", "rtl8188fu_phy_init_table"),
    ("u_8188f_agc", "rtl8188f_agc_table"),
    ("u_8188f_a", "rtl8188fu_radioa_init_table"),
    ("u_8188f_ab", "rtl8188fu_cut_b_radioa_init_table"),
    ("u_8192e_mac", "rtl8192e_mac_init_table"),
    ("u_8192e_bb", "rtl8192eu_phy_init_table"),
    ("u_8192e_agc", "rtl8xxx_agc_8192eu_std_table"),
    ("u_8192e_agcpa", "rtl8xxx_agc_8192eu_highpa_table"),
    ("u_8192e_a", "rtl8192eu_radioa_init_table"),
    ("u_8192e_b", "rtl8192eu_radiob_init_table"),
    ("u_8192f_mac", "rtl8192f_mac_init_table"),
    ("u_8192f_bb", "rtl8192fu_phy_init_table"),
    ("u_8192f_agc", "rtl8192f_agc_table"),
    ("u_8192f_a", "rtl8192fu_radioa_init_table"),
    ("u_8192f_b", "rtl8192fu_radiob_init_table"),
    ("u_8710b_mac", "rtl8710b_mac_init_table"),
    ("u_8710b_bbu", "rtl8710bu_qfn48m_u_phy_init_table"),
    ("u_8710b_bbs", "rtl8710bu_qfn48m_s_phy_init_table"),
    ("u_8710b_agc", "rtl8710b_agc_table"),
    ("u_8710b_au", "rtl8710bu_qfn48m_u_radioa_init_table"),
    ("u_8710b_as", "rtl8710bu_qfn48m_s_radioa_init_table"),
    ("u_8723b_mac", "rtl8723b_mac_init_table"),
    ("u_8723b_bb", "rtl8723b_phy_1t_init_table"),
    ("u_8723b_agc", "rtl8xxx_agc_8723bu_table"),
    ("u_8723b_a", "rtl8723bu_radioa_1t_init_table"),
]:
    guardar(archivo, usb, nombre)

pci = linux + "/drivers/net/wireless/realtek/rtlwifi/"
for chip, lista in [
    ("rtl8192ce", [
        ("p_8192c_mac", "RTL8192CEMAC_2T_ARRAY"),
        ("p_8192c_bb2t", "RTL8192CEPHY_REG_2TARRAY"),
        ("p_8192c_bb1t", "RTL8192CEPHY_REG_1TARRAY"),
        ("p_8192c_agc2t", "RTL8192CEAGCTAB_2TARRAY"),
        ("p_8192c_agc1t", "RTL8192CEAGCTAB_1TARRAY"),
        ("p_8192c_a2t", "RTL8192CERADIOA_2TARRAY"),
        ("p_8192c_b2t", "RTL8192CE_RADIOB_2TARRAY"),
        ("p_8192c_a1t", "RTL8192CE_RADIOA_1TARRAY"),
    ]),
    ("rtl8188ee", [
        ("p_8188e_mac", "RTL8188EEMAC_1T_ARRAY"),
        ("p_8188e_bb", "RTL8188EEPHY_REG_1TARRAY"),
        ("p_8188e_agc", "RTL8188EEAGCTAB_1TARRAY"),
        ("p_8188e_a", "RTL8188EE_RADIOA_1TARRAY"),
    ]),
    ("rtl8192ee", [
        ("p_8192e_mac", "RTL8192EE_MAC_ARRAY"),
        ("p_8192e_bb", "RTL8192EE_PHY_REG_ARRAY"),
        ("p_8192e_agc", "RTL8192EE_AGC_TAB_ARRAY"),
        ("p_8192e_a", "RTL8192EE_RADIOA_ARRAY"),
        ("p_8192e_b", "RTL8192EE_RADIOB_ARRAY"),
    ]),
    ("rtl8723ae", [
        ("p_8723a_mac", "RTL8723EMAC_ARRAY"),
        ("p_8723a_bb", "RTL8723EPHY_REG_1TARRAY"),
        ("p_8723a_agc", "RTL8723EAGCTAB_1TARRAY"),
        ("p_8723a_a", "RTL8723E_RADIOA_1TARRAY"),
    ]),
    ("rtl8723be", [
        ("p_8723b_mac", "RTL8723BEMAC_1T_ARRAY"),
        ("p_8723b_bb", "RTL8723BEPHY_REG_1TARRAY"),
        ("p_8723b_agc", "RTL8723BEAGCTAB_1TARRAY"),
        ("p_8723b_a", "RTL8723BE_RADIOA_1TARRAY"),
    ]),
]:
    f = texto([pci + chip + "/table.c"])
    for archivo, nombre in lista:
        guardar(archivo, f, nombre)

f = texto([bs + "/HalHWImg8723B_BB.c", bs + "/HalHWImg8723B_MAC.c", bs + "/HalHWImg8723B_RF.c"])
for archivo, nombre in [
    ("s_8723b_mac", "Array_MP_8723B_MAC_REG"),
    ("s_8723b_bb", "Array_MP_8723B_PHY_REG"),
    ("s_8723b_agc", "Array_MP_8723B_AGC_TAB"),
    ("s_8723b_a", "Array_MP_8723B_RadioA"),
]:
    guardar(archivo, f, nombre)

for prefijo, raiz, chip in [("s_8188e", es, "8188e"), ("s_8188f", fs, "8188f")]:
    d = os.path.dirname(uno(raiz + "/**/hal/phydm/rtl%s/halhwimg%s_bb.c" % (chip, chip)))
    f = texto([d + "/halhwimg%s_%s.c" % (chip, x) for x in ("bb", "mac", "rf")])
    for sufijo, nombre in [("mac", "mac_reg"), ("bb", "phy_reg"), ("agc", "agc_tab"), ("a", "radioa")]:
        guardar("%s_%s" % (prefijo, sufijo), f, "array_mp_%s_%s" % (chip, nombre))


# Secuencias de encendido: entradas de 6 bytes (dirección u16, interfaces,
# mandato | base << 4, máscara, valor) con las macros TRANS de cada cabecera.
# Encender: (tarjeta apagada -> emulación) + (emulación -> activa); apagar: al
# revés. Se descartan las entradas que no valen para todos los cortes.


def numero(expr):
    e = re.sub(r"BIT\s*\((\d+)\)", r"(1<<\1)", expr.strip())
    e = re.sub(r"\bBIT(\d+)\b", r"(1<<\1)", e)
    for nombre, v in NOMBRES.items():
        e = re.sub(r"\b%s\b" % nombre, str(v), e)
    if not re.fullmatch(r"[0-9a-fA-FxX<>|&()~ +-]+", e):
        sys.exit("expresión rara en una secuencia: %r" % expr)
    return eval(e, {"__builtins__": {}})


NOMBRES = {
    "PWR_CUT_ALL_MSK": 0xFF, "PWR_FAB_ALL_MSK": 0xF, "PWR_INTF_SDIO_MSK": 1,
    "PWR_INTF_USB_MSK": 2, "PWR_INTF_PCI_MSK": 4, "PWR_INTF_ALL_MSK": 0xF,
    "PWR_BASEADDR_MAC": 0, "PWR_BASEADDR_USB": 1, "PWR_BASEADDR_PCIE": 2,
    "PWR_BASEADDR_SDIO": 3, "PWR_CMD_READ": 0, "PWR_CMD_WRITE": 1,
    "PWR_CMD_POLLING": 2, "PWR_CMD_DELAY": 3, "PWR_CMD_END": 4,
    "PWRSEQ_DELAY_US": 0, "PWRSEQ_DELAY_MS": 1,
    "PWR_CUT_TESTCHIP_MSK": 1, "PWR_CUT_A_MSK": 2, "PWR_CUT_B_MSK": 4,
    "PWR_CUT_C_MSK": 8, "PWR_CUT_D_MSK": 16,
}


def macro(fuente, nombre):
    m = re.search(r"#define\s+%s\b[ \t]*((?:.*\\\n)*.*)\n" % nombre, fuente)
    if not m:
        sys.exit("no está la macro %s" % nombre)
    cuerpo = m.group(1).replace("\\\n", " ")
    return re.findall(r"\{([^{}]+)\}", cuerpo)


def secuencia(archivo, fuente, prefijo, tramos):
    fuera = b""
    for tramo in tramos:
        for entrada in macro(fuente, prefijo + "_TRANS_" + tramo):
            c = [x for x in (y.strip() for y in entrada.split(",")) if x]
            if len(c) != 8:
                sys.exit("%s %s: entrada de %d campos" % (prefijo, tramo, len(c)))
            donde, corte, _, interfaz, base, mandato, mascara, valor = map(numero, c)
            if corte != 0xFF:
                continue
            fuera += struct.pack("<HBBBB", donde, interfaz, mandato | base << 4, mascara & 0xFF, valor & 0xFF)
    with open(os.path.join(salida, archivo + ".bin"), "wb") as f:
        f.write(fuera)


def crudo(rutas):
    todo = ""
    for r in rutas:
        with open(r, errors="replace") as f:
            s = f.read().replace("\r\n", "\n")
        todo += re.sub(r"/\*.*?\*/", "", s, flags=re.S) + "\n"
    return todo


ENCENDER = ["CARDDIS_TO_CARDEMU", "CARDEMU_TO_ACT"]
APAGAR = ["ACT_TO_CARDEMU", "CARDEMU_TO_CARDDIS"]
for archivo, fuente, prefijo in [
    ("p_8188e", pci + "rtl8188ee/pwrseq.h", "RTL8188EE"),
    ("p_8192e", pci + "rtl8192ee/pwrseq.h", "RTL8192E"),
    ("p_8723a", pci + "rtl8723ae/pwrseq.h", "RTL8723A"),
    ("p_8723b", pci + "rtl8723be/pwrseq.h", "RTL8723B"),
    ("s_8188e", uno(es + "/**/include/Hal8188EPwrSeq.h"), "RTL8188E"),
    ("s_8188f", uno(fs + "/**/include/Hal8188FPwrSeq.h"), "RTL8188F"),
    ("s_8723b", bs + "/Hal8723PwrSeq.h", "RTL8723B"),
]:
    f = crudo([fuente])
    secuencia("enc_" + archivo, f, prefijo, ENCENDER)
    secuencia("apa_" + archivo, f, prefijo, APAGAR)
