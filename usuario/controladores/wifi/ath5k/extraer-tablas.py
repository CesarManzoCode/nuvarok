#!/usr/bin/env python3
"""Escribe src/tablas.rs con los valores iniciales de los AR5210 a AR5414.

Uso: python3 -I extraer-tablas.py <carpeta ath5k> <src/tablas.rs>

Lee como texto `initvals.c`, `rfbuffer.h` y `rfgain.h` y calcula cada valor con
los `#define` de `reg.h` y `ath5k.h` (máquina little-endian).
"""
import ast
import re
import sys


def sin_comentarios(texto):
    texto = re.sub(r"/\*.*?\*/", " ", texto, flags=re.S)
    texto = re.sub(r"//[^\n]*", " ", texto)
    return texto.replace("\\\n", " ")


class Definiciones:
    def __init__(self, textos):
        self.simples = {}
        self.funciones = {}
        for t in textos:
            for linea in t.split("\n"):
                m = re.match(r"\s*#\s*define\s+(\w+)\(([^)]*)\)\s+(.*)", linea)
                if m:
                    args = [a.strip() for a in m.group(2).split(",")]
                    self.funciones.setdefault(m.group(1), (args, m.group(3).strip()))
                    continue
                m = re.match(r"\s*#\s*define\s+(\w+)\s+(.*)", linea)
                if m and m.group(2).strip():
                    # La primera definición es la de little-endian o la única.
                    self.simples.setdefault(m.group(1), m.group(2).strip())
        # En ath5k.h la primera rama de AR5K_INIT_CFG es la de big-endian.
        self.simples["AR5K_INIT_CFG"] = "0"

        for t in textos:
            for m in re.finditer(r"\benum\s+\w*\s*\{(.*?)\}", t, re.S):
                anterior = None
                for elemento in partir(m.group(1)):
                    nombre, _, expr = elemento.partition("=")
                    if expr.strip():
                        expr = expr.strip()
                    else:
                        expr = "0" if anterior is None else f"({anterior}) + 1"
                    anterior = expr
                    self.simples.setdefault(nombre.strip(), expr)

    def valor(self, expr, pila=()):
        expr = re.sub(r"\((?:u8|u16|u32|s16|int)\)", "", expr)
        expr = re.sub(r"\b(0[xX][0-9a-fA-F]+|\d+)[uUlL]+\b", r"\1", expr)
        return self._nodo(ast.parse(expr.strip(), mode="eval").body, pila)

    def _nodo(self, n, pila):
        if isinstance(n, ast.Constant):
            return n.value
        if isinstance(n, ast.Name):
            if n.id in pila or n.id not in self.simples:
                raise SystemExit(f"no se sabe cuánto vale {n.id}")
            return self.valor(self.simples[n.id], pila + (n.id,))
        if isinstance(n, ast.BinOp):
            a, b = self._nodo(n.left, pila), self._nodo(n.right, pila)
            ops = {
                ast.Add: lambda: a + b,
                ast.Sub: lambda: a - b,
                ast.Mult: lambda: a * b,
                ast.Div: lambda: a // b,
                ast.BitOr: lambda: a | b,
                ast.BitAnd: lambda: a & b,
                ast.LShift: lambda: a << b,
                ast.RShift: lambda: a >> b,
            }
            return ops[type(n.op)]()
        if isinstance(n, ast.UnaryOp):
            v = self._nodo(n.operand, pila)
            return ~v if isinstance(n.op, ast.Invert) else -v
        if isinstance(n, ast.Call):
            args, cuerpo = self.funciones[n.func.id]
            for nombre, a in zip(args, n.args):
                cuerpo = re.sub(rf"\b{nombre}\b", str(self._nodo(a, pila)), cuerpo)
            return self.valor(cuerpo, pila)
        raise SystemExit(f"expresión no prevista: {ast.dump(n)}")


def partir(texto):
    """Los elementos de primer nivel de una lista entre comas."""
    partes, nivel, actual = [], 0, ""
    for c in texto:
        if c in "({":
            nivel += 1
        elif c in ")}":
            nivel -= 1
        if c == "," and nivel == 0:
            partes.append(actual)
            actual = ""
        else:
            actual += c
    partes.append(actual)
    return [p.strip() for p in partes if p.strip()]


def arreglos(texto, tipo):
    for m in re.finditer(rf"static const struct {tipo}\s+(\w+)\[\]\s*=\s*\{{(.*?)\n\}};", texto, re.S):
        yield m.group(1), [partir(e[1:-1]) for e in partir(m.group(2))]


def campo(d, macro):
    """`{ len, pos, col }`, escrito directo o con una macro."""
    macro = macro.strip()
    if not macro.startswith("{"):
        m = re.match(r"(\w+)(?:\((.*)\))?$", macro)
        if m.group(1) in d.funciones:
            args, cuerpo = d.funciones[m.group(1)]
            for nombre, a in zip(args, partir(m.group(2))):
                cuerpo = re.sub(rf"\b{nombre}\b", a, cuerpo)
        else:
            cuerpo = d.simples[m.group(1)]
        macro = cuerpo.strip()
    return [d.valor(x) for x in partir(macro[1:-1])]


def filas(elementos, por_linea):
    lineas = []
    for i in range(0, len(elementos), por_linea):
        lineas.append("    " + " ".join(f"{e}," for e in elementos[i : i + por_linea]))
    return "\n".join(lineas)


def main(carpeta, salida):
    def leer(n):
        with open(f"{carpeta}/{n}", encoding="utf-8") as f:
            return sin_comentarios(f.read())

    initvals, rfbuffer, rfgain = leer("initvals.c"), leer("rfbuffer.h"), leer("rfgain.h")
    d = Definiciones([leer("reg.h"), leer("ath5k.h"), leer("../reg.h"), rfbuffer, rfgain])

    hex4 = lambda v: f"0x{v & 0xffff:04x}"
    hex8 = lambda v: f"0x{v & 0xffffffff:08x}"
    sal = [
        "//! Generado por `extraer-tablas.py` a partir de `initvals.c`, `rfbuffer.h` y",
        "//! `rfgain.h`: no se edita a mano.",
        "",
    ]

    def emitir(nombre, tipo, elementos, por_linea):
        sal.append("#[rustfmt::skip]")
        sal.append(f"pub const {nombre.upper()}: &[{tipo}] = &[")
        sal.append(filas(elementos, por_linea))
        sal.append("];")
        sal.append("")

    for nombre, es in arreglos(initvals, "ath5k_ini"):
        filas_ = []
        for e in es:
            modo = len(e) > 2 and e[2] == "AR5K_INI_READ"
            filas_.append(f"({hex4(d.valor(e[0]))}, {hex8(d.valor(e[1]))}, {str(modo).lower()})")
        emitir(nombre, "(u16, u32, bool)", filas_, 3)
    for nombre, es in arreglos(initvals, "ath5k_ini_mode"):
        filas_ = []
        for e in es:
            v = ", ".join(hex8(d.valor(x)) for x in partir(e[1][1:-1]))
            filas_.append(f"({hex4(d.valor(e[0]))}, [{v}])")
        emitir(nombre, "(u16, [u32; 3])", filas_, 2)
    for nombre, es in arreglos(rfbuffer, "ath5k_ini_rfbuffer"):
        filas_ = []
        for e in es:
            v = ", ".join(hex8(d.valor(x)) for x in partir(e[2][1:-1]))
            filas_.append(f"({d.valor(e[0])}, {hex4(d.valor(e[1]))}, [{v}])")
        emitir(nombre, "(u8, u16, [u32; 3])", filas_, 2)
    for nombre, es in arreglos(rfbuffer, "ath5k_rf_reg"):
        filas_ = []
        for e in es:
            largo, pos, col = campo(d, e[2])
            filas_.append(f"({d.valor(e[0])}, {d.valor(e[1])}, {largo}, {pos}, {col})")
        emitir(nombre, "(u8, u8, u8, u16, u8)", filas_, 4)
    for nombre, es in arreglos(rfgain, "ath5k_ini_rfgain"):
        filas_ = []
        for e in es:
            v = ", ".join(hex8(d.valor(x)) for x in partir(e[1][1:-1]))
            filas_.append(f"({hex4(d.valor(e[0]))}, [{v}])")
        emitir(nombre, "(u16, [u32; 2])", filas_, 3)

    with open(salida, "w", encoding="utf-8") as f:
        f.write("\n".join(sal))


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
