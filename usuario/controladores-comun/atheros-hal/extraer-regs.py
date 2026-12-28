#!/usr/bin/env python3
"""Escribe src/ath9/regs.rs con los registros que nombra el HAL.

Uso: python3 -I extraer-regs.py <carpeta ath9k> <carpeta src del HAL>

Lee los `#define` y los `enum` de las cabeceras como texto y calcula cada
nombre que el código Rust usa como `r::X`, `p2::X` (banda base de AR9002) o
`p3::X` (banda base de AR9003). Un nombre que no se encuentre o que dependa del
chip sin valor fijado aquí detiene el programa.
"""
import ast
import os
import re
import sys

# Registros cuya dirección cambia en AR9003: el código Rust usa el nombre con
# sufijo para la segunda. Los demás que dependen del chip quedan con el de
# AR9002 y anteriores.
POR_CHIP = {
    "AR_RC": 0x4000, "AR_WA": 0x4004, "AR_PCIE_PM_CTRL": 0x4014,
    "AR_HOST_TIMEOUT": 0x4018, "AR_EEPROM": 0x401C, "AR_SREV": 0x4020,
    "AR_INTR_SYNC_CAUSE": 0x4028, "AR_INTR_SYNC_ENABLE": 0x402C,
    "AR_INTR_ASYNC_MASK": 0x4030, "AR_INTR_SYNC_MASK": 0x4034,
    "AR_INTR_ASYNC_CAUSE": 0x4038, "AR_INTR_ASYNC_CAUSE_CLR": 0x4038,
    "AR_INTR_ASYNC_ENABLE": 0x403C, "AR_PCIE_SERDES": 0x4040,
    "AR_PCIE_SERDES2": 0x4044, "AR_GPIO_IN_OUT": 0x4048, "AR_GPIO_IN": 0x404C,
    "AR_GPIO_OE_OUT": 0x404C, "AR_GPIO_OE_OUT_9300": 0x4050,
    "AR_GPIO_INPUT_EN_VAL": 0x4054, "AR_GPIO_INPUT_EN_VAL_9300": 0x405C,
    "AR_GPIO_INPUT_MUX1": 0x4060, "AR_GPIO_INPUT_MUX1_9300": 0x4068,
    "AR_OBS": 0x4080, "AR_OBS_9300": 0x4088,
    "AR_EEPROM_STATUS_DATA": 0x407C, "AR_EEPROM_STATUS_DATA_9300": 0x4084,
    "AR_GPIO_PDPU": 0x4088, "AR_GPIO_PDPU_9300": 0x4090,
    "AR_PCIE_MSI": 0x4094, "AR_PCIE_MSI_9300": 0x40A4,
    "AR_GPIO_OUTPUT_MUX1": 0x4060, "AR_GPIO_OUTPUT_MUX1_9300": 0x4068,
    "AR_INTR_PRIO_SYNC_ENABLE": 0x40C4, "AR_INTR_PRIO_ASYNC_MASK": 0x40C8,
    "AR_INTR_PRIO_SYNC_MASK": 0x40CC, "AR_INTR_PRIO_ASYNC_ENABLE": 0x40D4,
    "AR_ENT_OTP": 0x40D8, "AR_RTC_RC": 0x7000, "AR_RTC_PLL_CONTROL": 0x7014,
    "AR_RTC_PLL_CONTROL2": 0x703C, "AR_RTC_DERIVED_CLK": 0x7038,
    "AR_RTC_RESET": 0x7040, "AR_RTC_STATUS": 0x7044, "AR_RTC_STATUS_M": 0xF,
    "AR_RTC_STATUS_SHUTDOWN": 1, "AR_RTC_STATUS_ON": 2,
    "AR_RTC_SLEEP_CLK": 0x7048, "AR_RTC_FORCE_WAKE": 0x704C,
    "AR_RTC_INTR_CAUSE": 0x7050, "AR_RTC_INTR_ENABLE": 0x7054,
    "AR_RTC_INTR_MASK": 0x7058, "AR_CR_RXE": 0x4, "AR_CR_RXE_9300": 0xC,
}

# El mismo nombre con otra dirección según la generación de la banda base.
POR_GRUPO = {("p2", "AR_PHY_AGC_CONTROL"): 0x9860, ("p3", "AR_PHY_AGC_CONTROL"): 0xA2C4}

# Campos que las cabeceras escriben con minúsculas.
ALIAS = {
    "AR9271_AN_RF2G3_OB_CCK": "AR9271_AN_RF2G3_OB_cck",
    "AR9271_AN_RF2G3_OB_PSK": "AR9271_AN_RF2G3_OB_psk",
    "AR9271_AN_RF2G3_OB_QAM": "AR9271_AN_RF2G3_OB_qam",
}

GRUPOS = {
    "r": ["../reg.h", "reg.h", "phy.h", "ar9002_phy.h", "mac.h", "hw.h", "reg_mci.h", "reg_aic.h", "reg_wow.h", "eeprom.h"],
    "p2": ["phy.h", "ar9002_phy.h", "reg.h", "../reg.h"],
    "p3": ["phy.h", "ar9003_phy.h", "reg.h", "../reg.h", "ar9003_eeprom.h", "reg_mci.h"],
}


def leer(ruta):
    with open(ruta, encoding="utf-8", errors="replace") as f:
        t = f.read()
    t = t.replace("\\\n", " ")
    t = re.sub(r"/\*.*?\*/", " ", t, flags=re.S)
    return re.sub(r"//[^\n]*", " ", t)


def definiciones(texto, destino):
    for m in re.finditer(r"^[ \t]*#[ \t]*define[ \t]+(\w+)(\(([^)]*)\))?(.*)$", texto, re.M):
        nombre, con_args, args, cuerpo = m.group(1), m.group(2), m.group(3), m.group(4).strip()
        if cuerpo and nombre not in destino:
            destino[nombre] = ([a.strip() for a in args.split(",")] if con_args else None, cuerpo)
    for m in re.finditer(r"\benum\b\s*\w*\s*\{([^}]*)\}", texto):
        valor = "-1"
        for pieza in m.group(1).split(","):
            pieza = re.sub(r"^\s*#.*$", "", pieza, flags=re.M).strip()
            if not pieza:
                continue
            nombre, _, expr = pieza.partition("=")
            nombre = nombre.strip()
            valor = expr.strip() if expr.strip() else f"({valor}) + 1"
            if re.fullmatch(r"\w+", nombre) and nombre not in destino:
                destino[nombre] = (None, valor)


OPERADORES = (ast.Add, ast.Sub, ast.Mult, ast.FloorDiv, ast.LShift, ast.RShift,
              ast.BitOr, ast.BitAnd, ast.BitXor, ast.Invert, ast.USub)


def calcular(expr):
    arbol = ast.parse(expr, mode="eval")

    def v(n):
        if isinstance(n, ast.Expression):
            return v(n.body)
        if isinstance(n, ast.Constant) and isinstance(n.value, int):
            return n.value
        if isinstance(n, ast.UnaryOp) and isinstance(n.op, OPERADORES):
            x = v(n.operand)
            return ~x if isinstance(n.op, ast.Invert) else -x
        if isinstance(n, ast.BinOp) and isinstance(n.op, OPERADORES):
            a, b = v(n.left), v(n.right)
            tabla = {ast.Add: a.__add__, ast.Sub: a.__sub__, ast.Mult: a.__mul__,
                     ast.FloorDiv: a.__floordiv__, ast.LShift: a.__lshift__,
                     ast.RShift: a.__rshift__, ast.BitOr: a.__or__,
                     ast.BitAnd: a.__and__, ast.BitXor: a.__xor__}
            return tabla[type(n.op)](b)
        raise ValueError(expr)

    return v(arbol)


def expandir(nombre, defs, pila):
    if nombre in POR_CHIP:
        return POR_CHIP[nombre]
    if nombre in pila or nombre not in defs:
        raise KeyError(nombre)
    args, cuerpo = defs[nombre]
    # Los registros por cola, cadena o índice se dan con índice 0.
    valores = {a: "0" for a in args or []}
    return evaluar(cuerpo, defs, pila + [nombre], valores)


def evaluar(cuerpo, defs, pila, valores):
    cuerpo = re.sub(r"\(\s*(?:u8|u16|u32|unsigned int|int)\s*\)", "", cuerpo)
    cuerpo = re.sub(r"\b(0[xX][0-9a-fA-F]+|\d+)[uUlL]+\b", r"\1", cuerpo)
    piezas = re.findall(r"0[xX][0-9a-fA-F]+|\d+|\w+|<<|>>|[()|&^~+\-*/?:,]|\S", cuerpo)
    salida = []
    i = 0
    while i < len(piezas):
        p = piezas[i]
        if re.fullmatch(r"[A-Za-z_]\w*", p):
            llamada = i + 1 < len(piezas) and piezas[i + 1] == "("
            if p in valores:
                salida.append(valores[p])
            elif p == "BIT" and llamada:
                salida.append("1<<")
            elif p in POR_CHIP:
                salida.append(str(POR_CHIP[p]))
                if llamada:
                    i = cerrar(piezas, i + 1)
            elif p in defs:
                args, c = defs[p]
                if args is not None and llamada:
                    fin = cerrar(piezas, i + 1)
                    actuales = separar(piezas[i + 2:fin])
                    v = {a: str(evaluar(" ".join(x), defs, pila, valores)) if x != ["_ah"] else "0"
                         for a, x in zip(args, actuales)}
                    salida.append(str(evaluar(c, defs, pila + [p], v)))
                    i = fin
                else:
                    salida.append(str(expandir(p, defs, pila)))
            else:
                raise KeyError(p)
        elif p in "?:":
            raise KeyError("depende del chip: " + " > ".join(pila))
        elif p == "/":
            salida.append("//")
        else:
            salida.append(p)
        i += 1
    return calcular(" ".join(salida))


def cerrar(piezas, abre):
    nivel = 0
    for j in range(abre, len(piezas)):
        nivel += {"(": 1, ")": -1}.get(piezas[j], 0)
        if nivel == 0:
            return j
    raise ValueError("paréntesis")


def separar(piezas):
    partes, nivel = [[]], 0
    for p in piezas:
        nivel += {"(": 1, ")": -1}.get(p, 0)
        if p == "," and nivel == 0:
            partes.append([])
        else:
            partes[-1].append(p)
    return partes


def main():
    ath9k, src = sys.argv[1], sys.argv[2]
    usados = {g: set() for g in GRUPOS}
    for raiz, _, ficheros in os.walk(src):
        for f in ficheros:
            if f.endswith(".rs") and f != "regs.rs":
                with open(os.path.join(raiz, f), encoding="utf-8") as fh:
                    t = fh.read()
                for g, n in re.findall(r"\b(r|p2|p3)::([A-Z]\w*)", t):
                    usados[g].add(n)
                for g, lista in re.findall(r"\b(r|p2|p3)::\{([^}]*)\}", t):
                    usados[g].update(re.findall(r"[A-Z]\w*", lista))
    salida = [
        "//! Direcciones y campos de los registros de la familia ath9, sacados de las",
        "//! cabeceras con `extraer-regs.py`. No se edita a mano.",
        "",
        "#![allow(dead_code)]",
    ]
    fallos = []
    for g, cabeceras in GRUPOS.items():
        defs = {}
        for c in cabeceras:
            ruta = os.path.join(ath9k, c)
            if os.path.exists(ruta):
                definiciones(leer(ruta), defs)
        salida.append("")
        salida.append(f"pub mod {g} {{")
        for n in sorted(usados[g]):
            try:
                v = POR_GRUPO.get((g, n))
                if v is None:
                    v = expandir(ALIAS.get(n, n), defs, []) & 0xFFFFFFFF
            except (KeyError, ValueError, SyntaxError) as e:
                fallos.append(f"{g}::{n}: {e}")
                continue
            salida.append(f"    pub const {n}: u32 = 0x{v:08x};")
        salida.append("}")
    if fallos:
        sys.exit("\n".join(fallos))
    with open(os.path.join(src, "ath9", "regs.rs"), "w", encoding="utf-8") as f:
        f.write("\n".join(salida) + "\n")


if __name__ == "__main__":
    main()
