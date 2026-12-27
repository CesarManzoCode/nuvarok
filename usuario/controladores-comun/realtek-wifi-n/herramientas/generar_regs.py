#!/usr/bin/env python3
"""Arma `src/regs.rs` con los registros y bits que usa el código.

Uso: python3 -I generar_regs.py <carpeta src> <cabecera>...

Lee cada `r::NOMBRE` de las fuentes y lo busca en las cabeceras dadas (las de
rtl8xxxu `regs.h` y `rtl8xxxu.h`, más las que definan lo que ahí falta). Si un
nombre está en varias, manda la primera. `REG_NOMBRE` es un registro (u16);
`NOMBRE` es un bit, máscara o valor (u32). Falla si algún nombre no está.
"""
import pathlib
import re
import sys


def leer(rutas):
    macros = {}
    for ruta in rutas:
        contadas = {}
        texto = pathlib.Path(ruta).read_text(errors="replace")
        texto = re.sub(r"/\*.*?\*/", " ", texto, flags=re.S)
        texto = re.sub(r"//[^\n]*", " ", texto)
        texto = texto.replace("\\\n", " ")
        for m in re.finditer(r"^[ \t]*#[ \t]*define[ \t]+(\w+)(?![\w(])[ \t]+(.+?)[ \t]*$", texto, re.M):
            contadas.setdefault(m[1], []).append(m[2])
        for bloque in re.findall(r"\benum\b[^{;]*\{([^}]*)\}", texto):
            anterior = None
            for parte in bloque.split(","):
                parte = parte.strip()
                if not parte or parte.startswith("#"):
                    continue
                nombre, _, valor = parte.partition("=")
                nombre, valor = nombre.strip(), valor.strip()
                if not re.fullmatch(r"\w+", nombre):
                    continue
                if not valor:
                    valor = "0" if anterior is None else f"({anterior}) + 1"
                contadas.setdefault(nombre, []).append(valor)
                anterior = nombre
        for nombre, valores in contadas.items():
            macros.setdefault(nombre, valores)
    return macros


def evaluar(nombre, macros, visto=()):
    if nombre in visto or nombre not in macros:
        raise KeyError(nombre)
    hallados = set()
    for expresion in macros[nombre]:
        e = re.sub(r"\(\s*(?:u8|u16|u32|unsigned int)\s*\)", "", expresion)
        e = re.sub(r"\b(0x[0-9a-fA-F]+|\d+)[uUlL]+\b", r"\1", e)

        def reemplazo(m):
            n = m[0]
            if n in ("BIT", "GENMASK"):
                return n
            return str(evaluar(n, macros, visto + (nombre,)))

        e = re.sub(r"\b[A-Za-z_]\w*\b", reemplazo, e)
        v = eval(e, {"__builtins__": {}}, {
            "BIT": lambda n: 1 << n,
            "GENMASK": lambda h, l: ((1 << (h - l + 1)) - 1) << l,
        })
        hallados.add(v & 0xFFFFFFFF)
    if len(hallados) != 1:
        raise ValueError(f"{nombre} tiene varios valores: {sorted(map(hex, hallados))}")
    return hallados.pop()


def main():
    src, cabeceras = pathlib.Path(sys.argv[1]), sys.argv[2:]
    macros = leer(cabeceras)
    usados = set()
    for f in sorted(src.glob("*.rs")):
        if f.name != "regs.rs":
            texto = f.read_text()
            usados.update(re.findall(r"\br::(\w+)", texto))
            for grupo in re.findall(r"\br::\{([^}]*)\}", texto):
                usados.update(re.findall(r"\w+", grupo))
    salida = [
        "//! Registros y bits que usa el controlador. Lo genera",
        "//! `herramientas/generar_regs.py`: no se edita a mano.",
        "",
    ]
    faltan = []
    for nombre in sorted(usados):
        # Los que empiezan por dígito llevan una R delante.
        buscado = nombre
        if buscado not in macros and f"REG_{buscado}" not in macros and re.fullmatch(r"R\d.*", nombre):
            buscado = nombre[1:]
        try:
            if f"REG_{buscado}" in macros:
                salida.append(f"pub(crate) const {nombre}: u16 = {evaluar('REG_' + buscado, macros):#06x};")
            else:
                salida.append(f"pub(crate) const {nombre}: u32 = {evaluar(buscado, macros):#x};")
        except (KeyError, ValueError, SyntaxError) as error:
            faltan.append(f"{nombre}: {error!r}")
    (src / "regs.rs").write_text("\n".join(salida) + "\n")
    if faltan:
        print("Sin resolver:\n  " + "\n  ".join(faltan))
        sys.exit(1)
    print(f"{len(usados)} nombres")


if __name__ == "__main__":
    main()
