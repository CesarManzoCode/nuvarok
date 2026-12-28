#!/usr/bin/env python3
"""Saca de la fuente de ath9k el mapa de las EEPROM y las plantillas del AR9300.

Uso: python3 -I extraer-eeprom.py <carpeta ath9k> <carpeta de salida>

Escribe `mapa.rs` (desplazamientos de cada campo de cada estructura
empaquetada) y `plantillas9300.bin` (las cinco calibraciones base sobre las que
el chip guarda solo las diferencias). El preprocesador de C resuelve las macros;
la disposición de las estructuras la calcula este programa.
"""
import os
import re
import subprocess
import sys
import tempfile

TIPOS = {"u8": 1, "int8_t": 1, "u16": 2, "__le16": 2, "u32": 4, "__le32": 4, "char": 1}
PLANTILLAS = ["default", "x113", "h112", "x112", "h116"]


def fuente(carpeta):
    def leer(nombre):
        with open(os.path.join(carpeta, nombre), encoding="ascii", errors="replace") as f:
            return f.read()

    cabeceras = leer("eeprom.h") + "\n" + leer("ar9003_eeprom.h")
    cabeceras = re.sub(r"^\s*#\s*include.*$", "", cabeceras, flags=re.M)
    c = leer("ar9003_eeprom.c")
    desde = c.index("#define COMP_CKSUM_LEN")
    hasta = c.index("static const struct ar9300_eeprom *ar9300_eep_templates")
    previo = "#define __packed\n#define cpu_to_le16(x) (x)\n#define cpu_to_le32(x) (x)\n#define BIT(n) (1<<(n))\n"
    return previo + cabeceras + "\n" + c[desde:hasta]


def preprocesar(texto):
    with tempfile.TemporaryDirectory() as d:
        ruta = os.path.join(d, "junto.c")
        with open(ruta, "w") as f:
            f.write(texto)
        return subprocess.run(["gcc", "-E", "-P", "-nostdinc", ruta], check=True,
                              capture_output=True, text=True, cwd=d).stdout


def cuerpo(texto, desde):
    """Devuelve lo que hay entre la llave que abre en `desde` y su pareja."""
    nivel = 0
    for i in range(desde, len(texto)):
        if texto[i] == "{":
            nivel += 1
        elif texto[i] == "}":
            nivel -= 1
            if nivel == 0:
                return texto[desde + 1:i], i
    raise ValueError("llave sin cerrar")


def numero(expr):
    expr = expr.strip()
    expr = re.sub(r"\((u8|u16|u32|int8_t)\)", "", expr)
    # Solo queda el ternario de FREQ2FBIN: (c) ? (a) : (b)
    m = re.match(r"^\(\((\d+)\) \? (.*) : (.*)\)$", expr)
    if m:
        return numero(m.group(2)) if int(m.group(1)) else numero(m.group(3))
    if not re.fullmatch(r"[0-9a-fA-FxX()+\-*/<>|& ~]+", expr):
        raise ValueError("expresión desconocida: " + expr)
    return int(eval(expr.replace("/", "//"), {"__builtins__": {}}))


def estructuras(texto):
    hechas = {}
    for m in re.finditer(r"\b(struct|union)\s+(\w+)\s*\{", texto):
        clase, nombre = m.group(1), m.group(2)
        dentro, _ = cuerpo(texto, m.end() - 1)
        campos, pos, ok = [], 0, True
        bits = 0
        for decl in [d.strip() for d in dentro.split(";") if d.strip()]:
            partes = re.match(r"^(struct\s+\w+|union\s+\w+|\w+)\s+(.*)$", decl, re.S)
            if not partes:
                ok = False
                break
            tipo, resto = partes.group(1), partes.group(2)
            if tipo.startswith(("struct", "union")):
                clave = tipo.split()[1]
                if clave not in hechas:
                    ok = False
                    break
                tam, sub = hechas[clave]["tam"], clave
            elif tipo in TIPOS:
                tam, sub = TIPOS[tipo], None
            else:
                ok = False
                break
            for d in resto.split(","):
                d = d.strip()
                b = re.match(r"^(\w+)\s*:\s*(\d+)$", d)
                if b:
                    campos.append((b.group(1), pos, [], 1, None, (bits, int(b.group(2)))))
                    bits += int(b.group(2))
                    if bits == 8:
                        bits, pos = 0, pos + 1
                    continue
                a = re.match(r"^(\w+)\s*((?:\[[^\]]*\])*)$", d)
                if not a:
                    ok = False
                    break
                dims = [numero(x) for x in re.findall(r"\[([^\]]*)\]", a.group(2))]
                total = tam
                for n in dims:
                    total *= n
                campos.append((a.group(1), pos, dims, tam, sub, None))
                if clase == "struct":
                    pos += total
                else:
                    pos = 0
        if not ok:
            continue
        if clase == "union":
            largo = 0
            for _, _, dims, tam, _, _ in campos:
                t = tam
                for n in dims:
                    t *= n
                largo = max(largo, t)
            pos = largo
        hechas[nombre] = {"tam": pos, "campos": campos, "clase": clase}
    return hechas


def partir(dentro):
    """Separa los elementos de un inicializador por las comas de primer nivel."""
    salida, nivel, actual = [], 0, ""
    for c in dentro:
        if c in "{(":
            nivel += 1
        elif c in "})":
            nivel -= 1
        if c == "," and nivel == 0:
            salida.append(actual)
            actual = ""
        else:
            actual += c
    salida.append(actual)
    return [s.strip() for s in salida if s.strip()]


def llenar(destino, desde, dims, tam, sub, valor, tablas):
    valor = valor.strip()
    if dims:
        dentro, _ = cuerpo(valor, 0)
        if dentro.strip().startswith('"'):
            texto = dentro.strip().rstrip(",").strip()[1:-1].encode("ascii")
            if len(texto) > dims[0] * tam:
                raise ValueError("cadena demasiado larga")
            destino[desde:desde + len(texto)] = texto
            return
        paso = tam
        for n in dims[1:]:
            paso *= n
        elementos = partir(dentro)
        if len(elementos) > dims[0]:
            raise ValueError("sobran elementos")
        for i, e in enumerate(elementos):
            llenar(destino, desde + i * paso, dims[1:], tam, sub, e, tablas)
    elif sub:
        dentro, _ = cuerpo(valor, 0)
        campos = tablas[sub]["campos"]
        indice = 0
        for e in partir(dentro):
            m = re.match(r"^\.(\w+)\s*=\s*(.*)$", e, re.S)
            if m:
                indice = next(i for i, c in enumerate(campos) if c[0] == m.group(1))
                e = m.group(2)
            _, pos, d, t, s, b = campos[indice]
            if b:
                raise ValueError("campo de bits en una plantilla")
            llenar(destino, desde + pos, d, t, s, e, tablas)
            indice += 1
    else:
        if valor.startswith("{"):
            valor = cuerpo(valor, 0)[0]
        n = numero(valor) & ((1 << (8 * tam)) - 1)
        destino[desde:desde + tam] = n.to_bytes(tam, "little")


def mayusculas(nombre):
    s = re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", nombre)
    s = re.sub(r"([A-Z]+)([A-Z][a-z])", r"\1_\2", s)
    return re.sub(r"__+", "_", s).upper()


QUERIDAS = [
    ("base_eep_header", "base_def"), ("modal_eep_header", "modal_def"),
    ("ar5416_eeprom_def", "def"), ("base_eep_header_4k", "base_4k"),
    ("modal_eep_4k_header", "modal_4k"), ("ar5416_eeprom_4k", "cuatro_k"),
    ("base_eep_ar9287_header", "base_9287"), ("modal_eep_ar9287_header", "modal_9287"),
    ("ar9287_eeprom", "ar9287"), ("cal_data_per_freq", "pier_def"),
    ("cal_data_per_freq_4k", "pier_4k"), ("cal_data_per_freq_ar9287", "pier_9287"),
    ("cal_data_op_loop_ar9287", "pier_9287_abierto"), ("calDataPerFreqOpLoop", "pier_abierto"),
    ("cal_target_power_leg", "objetivo_legado"), ("cal_target_power_ht", "objetivo_ht"),
    ("cal_ctl_edges", "borde"), ("cal_ctl_data", "ctl_def"), ("cal_ctl_data_4k", "ctl_4k"),
    ("cal_ctl_data_ar9287", "ctl_9287"), ("spur_chan", "espurio"),
    ("ar9300_base_eep_hdr", "base_9300"), ("ar9300_modal_eep_header", "modal_9300"),
    ("ar9300_cal_data_per_freq_op_loop", "pier_9300"), ("ar9300_BaseExtension_1", "extension_1"),
    ("ar9300_BaseExtension_2", "extension_2"), ("ar9300_eeprom", "ar9300"),
]


def main():
    origen, salida = sys.argv[1], sys.argv[2]
    texto = preprocesar(fuente(origen))
    tablas = estructuras(texto)

    lineas = [
        "//! Desplazamientos, en octetos, de cada campo de las EEPROM de Atheros.",
        "//! Generado por `extraer-eeprom.py` desde las estructuras de ath9k (ISC,",
        "//! Qualcomm Atheros). No se edita a mano.",
        "",
    ]
    for c_nombre, mod in QUERIDAS:
        if c_nombre not in tablas:
            raise SystemExit("falta la estructura " + c_nombre)
        t = tablas[c_nombre]
        lineas.append("pub mod %s {" % mod)
        lineas.append("    pub const TAM: usize = %d;" % t["tam"])
        for nombre, pos, dims, _, _, bits in t["campos"]:
            if nombre.startswith(("future", "reserved", "padding")):
                continue
            lineas.append("    pub const %s: usize = %d;" % (mayusculas(nombre), pos))
            if bits:
                lineas.append("    pub const %s_BITS: (u8, u8) = (%d, %d);" % ((mayusculas(nombre),) + bits))
        lineas.append("}")
    with open(os.path.join(salida, "mapa.rs"), "w") as f:
        f.write("\n".join(lineas) + "\n")

    todas = bytearray()
    largo = tablas["ar9300_eeprom"]["tam"]
    for nombre in PLANTILLAS:
        marca = "ar9300_%s = {" % nombre
        desde = texto.index(marca) + len(marca) - 1
        _, fin = cuerpo(texto, desde)
        destino = bytearray(largo)
        llenar(destino, 0, [], largo, "ar9300_eeprom", texto[desde:fin + 1], tablas)
        todas += destino
    with open(os.path.join(salida, "plantillas9300.bin"), "wb") as f:
        f.write(bytes(todas))
    print("estructuras: %d; plantilla de %d octetos, %d plantillas" % (len(QUERIDAS), largo, len(PLANTILLAS)))


if __name__ == "__main__":
    main()
