#!/usr/bin/env python3
"""Arma los datos de `usuario/teclado` a partir de fuentes públicas.

Uso: convertir.py DIRECTORIO_DE_FUENTES  (ver fuentes.sh, que las descarga)

Del anfitrión usa `xkbcli` (xkeyboard-config ya resuelto), `keysymdef.h` y el
archivo Compose de libX11. Escribe en `usuario/teclado/datos/`. Con las mismas
fuentes da los mismos bytes.
"""
import collections, math, os, re, struct, subprocess, sys, unicodedata
import xml.etree.ElementTree as ET

AQUI = os.path.dirname(os.path.abspath(__file__))
SALIDA = os.path.join(AQUI, "..", "..", "usuario", "teclado", "datos")
FUENTES = sys.argv[1]

MUERTA, FUNCION, CADENA = 0x200000, 0x400000, 0x800000
NIVEL3, NIVEL5, COMPONER = FUNCION | 0x100, FUNCION | 0x101, FUNCION | 0x102
CAPS_12, CAPS_34 = 1, 2
CON_ALTGR, COMA_DECIMAL = 1, 2

# Nombre de tecla de xkb -> uso HID de la página de teclado (HUT 1.5, cap. 10).
HID = {"TLDE": 0x35, "SPCE": 0x2c, "BKSL": 0x31, "LSGT": 0x64, "AB11": 0x87, "AE13": 0x89, "KPPT": 0x85,
       "HKTG": 0x88, "HENK": 0x8a, "MUHE": 0x8b, "HNGL": 0x90, "HJCV": 0x91, "AC12": 0x31,
       "CAPS": 0x39, "MENU": 0x65, "COMP": 0x65, "LCTL": 0xe0, "LFSH": 0xe1, "LALT": 0xe2, "LWIN": 0xe3,
       "RCTL": 0xe4, "RTSH": 0xe5, "RALT": 0xe6, "RWIN": 0xe7}
for fila, usos in (("AE", [0x1e, 0x1f, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2d, 0x2e]),
                   ("AD", [0x14, 0x1a, 0x08, 0x15, 0x17, 0x1c, 0x18, 0x0c, 0x12, 0x13, 0x2f, 0x30]),
                   ("AC", [0x04, 0x16, 0x07, 0x09, 0x0a, 0x0b, 0x0d, 0x0e, 0x0f, 0x33, 0x34]),
                   ("AB", [0x1d, 0x1b, 0x06, 0x19, 0x05, 0x11, 0x10, 0x36, 0x37, 0x38])):
    for i, u in enumerate(usos):
        HID["%s%02d" % (fila, i + 1)] = u

# Teclas muertas de X11 -> el signo que escriben solas (identifica a la muerta).
MUERTAS = {
    "grave": "`", "acute": "´", "circumflex": "^", "tilde": "~", "perispomeni": "\u0342", "macron": "¯", "breve": "˘",
    "abovedot": "˙", "diaeresis": "¨", "abovering": "˚", "doubleacute": "˝", "caron": "ˇ", "cedilla": "¸", "ogonek": "˛",
    "iota": "ͺ", "voiced_sound": "゛", "semivoiced_sound": "゜", "belowdot": "\u0323", "hook": "\u0309", "horn": "\u031b",
    "stroke": "\u0338", "abovecomma": "\u0313", "psili": "\u0313", "abovereversedcomma": "\u0314", "dasia": "\u0314",
    "doublegrave": "\u030f", "belowring": "\u0325", "belowmacron": "\u0331", "belowcircumflex": "\u032d",
    "belowtilde": "\u0330", "belowbreve": "\u032e", "belowdiaeresis": "\u0324", "invertedbreve": "\u0311",
    "belowcomma": "\u0326", "currency": "¤", "a": "\u0363", "A": "\u1dd3", "e": "\u0364", "E": "\u1dd4", "i": "\u0365",
    "I": "\u1dd5", "o": "\u0366", "O": "\u1dd6", "u": "\u0367", "U": "\u1dd7", "small_schwa": "\u1dea",
    "capital_schwa": "\u1deb", "greek": "µ", "lowline": "\u0332", "aboveverticalline": "\u030d",
    "belowverticalline": "\u0329", "longsolidusoverlay": "\u0337",
}

# Keysyms que hacen de otra tecla (uso HID).
TECLAS_FUNCION = {
    "Escape": 0x29, "BackSpace": 0x2a, "Tab": 0x2b, "ISO_Left_Tab": 0x2b, "Return": 0x28, "Delete": 0x4c,
    "Insert": 0x49, "Home": 0x4a, "Prior": 0x4b, "End": 0x4d, "Next": 0x4e, "Right": 0x4f, "Left": 0x50,
    "Down": 0x51, "Up": 0x52, "Caps_Lock": 0x39, "Control_L": 0xe0, "Shift_L": 0xe1, "Alt_L": 0xe2,
    "Super_L": 0xe3, "Control_R": 0xe4, "Shift_R": 0xe5, "Alt_R": 0xe6, "Super_R": 0xe7, "Meta_L": 0xe2,
    "Menu": 0x65,
}


def leer_keysyms():
    t = {}
    with open("/usr/include/X11/keysymdef.h", encoding="utf-8") as f:
        for linea in f:
            m = re.match(r"#define XK_(\w+)\s+0x([0-9a-fA-F]+)(.*)", linea)
            if not m:
                continue
            nombre, valor, resto = m.group(1), int(m.group(2), 16), m.group(3)
            u = re.search(r"U\+([0-9A-Fa-f]{4,6})", resto)
            if u:
                t[nombre] = int(u.group(1), 16)
            elif 0x20 <= valor <= 0xff:
                t[nombre] = valor
    return t


KEYSYMS = leer_keysyms()


def valor_de_keysym(s):
    """El valor u24 de un keysym; 0 si no escribe ni hace nada que se conozca."""
    if s in ("NoSymbol", "VoidSymbol"):
        return 0
    if s.startswith("dead_"):
        c = MUERTAS.get(s[5:])
        return MUERTA | ord(c) if c else 0
    if s in ("ISO_Level3_Shift", "ISO_Level3_Latch", "ISO_Level3_Lock", "Mode_switch"):
        return NIVEL3
    if s.startswith("ISO_Level5_"):
        return NIVEL5
    if s == "Multi_key":
        return COMPONER
    if s in TECLAS_FUNCION:
        return FUNCION | TECLAS_FUNCION[s]
    if s in KEYSYMS:
        return KEYSYMS[s]
    m = re.fullmatch(r"U([0-9A-Fa-f]{4,6})", s)
    if m:
        return int(m.group(1), 16)
    m = re.fullmatch(r"0x100([0-9A-Fa-f]{4,5})", s)
    if m:
        return int(m.group(1), 16)
    return 0


def es_par_de_caja(a, b):
    if not (0 < a < 0x110000 and 0 < b < 0x110000) or a == b:
        return False
    return chr(a).upper() == chr(b) or chr(b).lower() == chr(a)


class Distribucion:
    def __init__(self, nombre, xkb, descripcion):
        self.nombre, self.xkb, self.descripcion = nombre, xkb, descripcion
        self.teclas = {}  # hid -> (banderas, [valores])
        self.banderas = 0
        self.componer = []

    def poner(self, hid, banderas, niveles):
        while niveles and niveles[-1] == 0:
            niveles.pop()
        if niveles:
            self.teclas[hid] = (banderas, niveles[:8])


def nombres_xkb():
    seccion, disposiciones, variantes = None, [], []
    with open("/usr/share/X11/xkb/rules/evdev.lst", encoding="utf-8") as f:
        for linea in f:
            if linea.startswith("!"):
                seccion = linea.split()[1]
                continue
            p = linea.split(None, 2)
            if seccion == "layout" and len(p) >= 2 and p[0] != "custom":
                disposiciones.append((p[0], ""))
            elif seccion == "variant" and len(p) >= 2:
                variantes.append((p[1].rstrip(":"), p[0]))
    return sorted(set(disposiciones + variantes))


def de_xkb(disposicion, variante):
    orden = ["xkbcli", "compile-keymap", "--rules", "evdev", "--model", "pc105", "--layout", disposicion]
    if variante:
        orden += ["--variant", variante]
    r = subprocess.run(orden, capture_output=True, text=True)
    if r.returncode != 0:
        print("xkbcli falla en %s(%s)" % (disposicion, variante), file=sys.stderr)
        return None
    cuerpo = r.stdout[r.stdout.index("xkb_symbols"):]
    nombre = "%s(%s)" % (disposicion, variante) if variante else disposicion
    descripcion = re.search(r'name\[(?:Group)?1\]\s*=\s*"([^"]*)"', cuerpo)
    d = Distribucion(nombre, nombre, descripcion.group(1) if descripcion else nombre)
    for m in re.finditer(r"key\s+<(\w+)>\s*\{(.*?)\};", cuerpo, re.S):
        tecla, dentro = m.group(1), m.group(2)
        g = re.search(r"symbols\[(?:Group)?1\]\s*=\s*\[(.*?)\]", dentro, re.S) or re.search(r"^\s*\[(.*?)\]", dentro, re.S)
        if not g:
            continue
        simbolos = [s.strip() for s in g.group(1).split(",")]
        if tecla == "KPDL" and ("KP_Separator" in simbolos or "comma" in simbolos):
            d.banderas |= COMA_DECIMAL
        if tecla not in HID:
            continue
        hid = HID[tecla]
        niveles = [valor_de_keysym(s.strip("{} ")) for s in simbolos]
        if tecla == "RALT" and niveles[:1] == [NIVEL3]:
            d.banderas |= CON_ALTGR
        # Lo que la tecla ya hace por sí misma no se anota.
        propio = FUNCION | hid
        if tecla == "MENU" or tecla == "COMP":
            propio = FUNCION | 0x65
        if hid >= 0x39 and hid != 0x64 and hid not in (0x85, 0x87, 0x88, 0x89, 0x8a, 0x8b, 0x90, 0x91):
            if not niveles or niveles[0] in (propio, 0):
                continue
            niveles = niveles[:1]
        tipo = re.search(r'type(?:\[(?:Group)?1\])?\s*=\s*"([^"]*)"', dentro)
        tipo = tipo.group(1) if tipo else ""
        banderas = 0
        a = niveles + [0] * 8
        if "ALPHABETIC" in tipo and "SEMIALPHABETIC" not in tipo:
            banderas = CAPS_12 | (CAPS_34 if es_par_de_caja(a[2], a[3]) else 0)
        elif es_par_de_caja(a[0], a[1]):
            banderas = CAPS_12 | (CAPS_34 if "SEMI" not in tipo and es_par_de_caja(a[2], a[3]) else 0)
        d.poner(hid, banderas, niveles)
    return d


ISO_HID = {"E00": 0x35, "A03": 0x2c, "B00": 0x64, "C12": 0x31, "D13": 0x31, "B11": 0x87, "E13": 0x89}
for fila, prefijo in (("E", "AE"), ("D", "AD"), ("C", "AC"), ("B", "AB")):
    for i in range(1, 13):
        if "%s%02d" % (prefijo, i) in HID:
            ISO_HID.setdefault("%s%02d" % (fila, i), HID["%s%02d" % (prefijo, i)])


def texto_cldr(t):
    return re.sub(r"\\u\{([0-9A-Fa-f]+)\}", lambda m: chr(int(m.group(1), 16)), t)


def de_cldr(ruta, cadenas):
    raiz = ET.parse(ruta).getroot()
    base = os.path.basename(ruta)[:-4]
    nombre = "win:" + base.replace("-t-k0-windows", "")
    nombres = raiz.find("names/name")
    d = Distribucion(nombre, "", (nombres.get("value") if nombres is not None else base))
    capas, sin_muerta = {}, set()
    for mapa in raiz.findall("keyMap"):
        mods = mapa.get("modifiers", "")
        alternativas = mods.split() or [""]
        if "" in alternativas:
            capa = "base"
        elif "shift" in alternativas:
            capa = "mayus"
        elif "caps" in alternativas:
            capa = "caps"
        elif any(x.startswith("altR+shift") for x in alternativas):
            capa = "altgr_mayus"
        elif any(x == "altR+caps?" or x == "altR" for x in alternativas):
            capa = "altgr"
        else:
            continue
        for m in mapa.findall("map"):
            iso = m.get("iso")
            if iso not in ISO_HID:
                continue
            capas.setdefault(capa, {})[ISO_HID[iso]] = texto_cldr(m.get("to"))
            if m.get("transform") == "no":
                sin_muerta.add((capa, ISO_HID[iso]))
    reglas = []
    for t in raiz.findall("transforms/transform"):
        reglas.append((texto_cldr(t.get("from")), texto_cldr(t.get("to"))))
    muertas = {de[0] for de, _ in reglas if len(de) == 2}

    def valor(capa, hid):
        t = capas.get(capa, {}).get(hid)
        if not t:
            return 0
        if len(t) == 1:
            if t in muertas and (capa, hid) not in sin_muerta:
                return MUERTA | ord(t)
            return ord(t)
        if t not in cadenas:
            cadenas[t] = len(cadenas)
        return CADENA | cadenas[t]

    for hid in sorted({h for c in capas.values() for h in c}):
        niveles = [valor("base", hid), valor("mayus", hid), valor("altgr", hid), valor("altgr_mayus", hid)]
        caps = capas.get("caps", {}).get(hid)
        banderas = CAPS_12 if caps and caps == capas.get("mayus", {}).get(hid) != capas.get("base", {}).get(hid) else 0
        if niveles[2] or niveles[3]:
            d.banderas |= CON_ALTGR
        d.poner(hid, banderas, niveles)
    for de, a in reglas:
        if len(de) == 2 and len(a) == 1:
            d.componer.append((MUERTA | ord(de[0]), ord(de[1]), ord(a)))
    return d


def u24(v):
    return struct.pack("<I", v)[:3]


def corta(t, tope=255):
    b = t.encode("utf-8")[:tope]
    b = b.decode("utf-8", "ignore").encode("utf-8")
    return struct.pack("<B", len(b)) + b


def escribir(nombre, datos):
    with open(os.path.join(SALIDA, nombre), "wb") as f:
        f.write(datos)
    print("%s: %d bytes" % (nombre, len(datos)))


def distribuciones():
    cadenas = {}
    todas = [d for d in (de_xkb(a, b) for a, b in nombres_xkb()) if d and d.teclas]
    carpeta = os.path.join(FUENTES, "cldr", "keyboards", "windows")
    for f in sorted(os.listdir(carpeta)):
        if f.endswith(".xml") and f != "_platform.xml":
            d = de_cldr(os.path.join(carpeta, f), cadenas)
            if d.teclas:
                todas.append(d)
    registros, indices, cuerpo = [], {}, bytearray()
    for d in todas:
        suyas = []
        for hid, (banderas, niveles) in sorted(d.teclas.items()):
            r = struct.pack("<BBB", hid, banderas, len(niveles)) + b"".join(map(u24, niveles))
            if r not in indices:
                indices[r] = len(registros)
                registros.append(r)
            suyas.append(indices[r])
        e = corta(d.nombre) + corta(d.xkb) + corta(d.descripcion) + struct.pack("<BB", d.banderas, len(suyas))
        e += b"".join(struct.pack("<H", i) for i in suyas)
        e += struct.pack("<H", len(d.componer)) + b"".join(u24(a) + u24(b) + u24(c) for a, b, c in d.componer)
        cuerpo += struct.pack("<H", len(e)) + e
    assert len(registros) < 65536
    datos = bytearray(b"NVT1")
    datos += struct.pack("<H", len(registros)) + b"".join(registros)
    datos += struct.pack("<H", len(cadenas)) + b"".join(corta(t) for t, _ in sorted(cadenas.items(), key=lambda x: x[1]))
    datos += struct.pack("<H", len(todas)) + cuerpo
    escribir("distribuciones.nvt", datos)
    print("distribuciones: %d, teclas distintas: %d" % (len(todas), len(registros)))


def componer():
    reglas = {}
    with open("/usr/share/X11/locale/en_US.UTF-8/Compose", encoding="utf-8") as f:
        for linea in f:
            m = re.match(r'\s*((?:<\w+>\s*)+):\s*"((?:\\.|[^"\\])*)"', linea)
            if not m:
                continue
            teclas = re.findall(r"<(\w+)>", m.group(1))
            texto = re.sub(r"\\(.)", r"\1", m.group(2))
            if len(texto) != 1 or not (teclas[0].startswith("dead_") or teclas[0] == "Multi_key"):
                continue
            valores = [valor_de_keysym(t) for t in teclas]
            if 0 in valores or len(valores) > 7:
                continue
            reglas[tuple(valores)] = ord(texto)
    cuerpo, desplazamientos = bytearray(), []
    for teclas in sorted(reglas):
        desplazamientos.append(len(cuerpo))
        cuerpo += struct.pack("<B", len(teclas)) + b"".join(map(u24, teclas)) + u24(reglas[teclas])
    datos = bytearray(b"NVC1") + struct.pack("<I", len(desplazamientos))
    datos += b"".join(struct.pack("<I", x) for x in desplazamientos) + cuerpo
    escribir("componer.nvc", datos)


def diccionario(nombre, entradas, tope=30):
    """entradas: {clave: {texto: costo}}"""
    cuerpo, desplazamientos = bytearray(), []
    for clave in sorted(entradas, key=lambda k: k.encode("utf-8")):
        k = clave.encode("utf-8")
        if not 0 < len(k) < 256:
            continue
        cands = sorted(entradas[clave].items(), key=lambda x: (x[1], x[0]))
        cands = [(t, c) for t, c in cands if len(t.encode("utf-8")) < 256][:tope]
        desplazamientos.append(len(cuerpo))
        cuerpo += struct.pack("<B", len(k)) + k + struct.pack("<B", len(cands))
        for t, c in cands:
            cuerpo += struct.pack("<H", min(c, 65535)) + corta(t)
    datos = bytearray(b"NVD1") + struct.pack("<I", len(desplazamientos))
    datos += b"".join(struct.pack("<I", x) for x in desplazamientos) + cuerpo
    escribir(nombre, datos)


def agregar(d, clave, texto, costo):
    c = d[clave]
    if costo < c.get(texto, 1 << 30):
        c[texto] = costo


def japones():
    todas = {}
    for i in range(10):
        with open(os.path.join(FUENTES, "mozc%02d.txt" % i), encoding="utf-8") as f:
            for linea in f:
                p = linea.rstrip("\n").split("\t")
                if len(p) >= 5:
                    lectura, costo, texto = p[0], int(p[3]), p[4]
                    if costo < todas.get((lectura, texto), 1 << 30):
                        todas[(lectura, texto)] = costo
    elegidas = sorted(todas.items(), key=lambda x: (x[1], x[0]))[:70000]
    # Todo kanji suelto, para poder escribir cualquiera por su lectura.
    elegidas += [x for x in todas.items() if len(x[0][1]) == 1 and x[0][1] >= "\u3400"]
    d = collections.defaultdict(dict)
    for (lectura, texto), costo in elegidas:
        agregar(d, lectura, texto, costo)
    diccionario("japones.nvd", d)
    filas = []
    with open(os.path.join(FUENTES, "ime", "romaji.tsv"), encoding="utf-8") as f:
        for linea in f:
            p = linea.rstrip("\n").split("\t")
            if len(p) >= 2 and p[0] and not p[0].startswith("#"):
                filas.append("\t".join(p[:3]))
    escribir("romaji.tsv", ("\n".join(sorted(set(filas))) + "\n").encode("utf-8"))


def sin_tono(s):
    s = s.replace("ü", "v").replace("ǖ", "v").replace("ǘ", "v").replace("ǚ", "v").replace("ǜ", "v")
    return "".join(c for c in unicodedata.normalize("NFD", s) if "a" <= c <= "z")


def chino():
    lecturas = {}
    with open(os.path.join(FUENTES, "pinyin.txt"), encoding="utf-8") as f:
        for linea in f:
            m = re.match(r"U\+([0-9A-F]+):\s*([^#]+)", linea)
            if m:
                lecturas[chr(int(m.group(1), 16))] = [sin_tono(x) for x in m.group(2).strip().split(",")]
    frases = {}
    with open(os.path.join(FUENTES, "phrase-pinyin.txt"), encoding="utf-8") as f:
        for linea in f:
            linea = linea.split("#")[0]
            if ":" in linea:
                palabra, resto = linea.split(":", 1)
                frases.setdefault(palabra.strip(), [sin_tono(x) for x in resto.split()])
    frecuencias = []
    with open(os.path.join(FUENTES, "jieba-dict.txt"), encoding="utf-8") as f:
        for linea in f:
            p = linea.split()
            if len(p) >= 2:
                frecuencias.append((p[0], int(p[1])))
    total = sum(n for _, n in frecuencias)

    def costo(n):
        return int(500 * math.log(total / max(n, 1)))

    d = collections.defaultdict(dict)
    de_caracter = collections.Counter()
    for palabra, n in frecuencias:
        for c in palabra:
            de_caracter[c] += n
    for palabra, n in sorted(frecuencias, key=lambda x: (-x[1], x[0]))[:60000]:
        if len(palabra) < 2:
            continue
        s = frases.get(palabra) or [lecturas.get(c, [""])[0] for c in palabra]
        if all(s):
            agregar(d, "".join(s), palabra, costo(n))
    for c, ls in lecturas.items():
        if not ("\u4e00" <= c <= "\u9fff"):
            continue
        for i, s in enumerate(ls):
            if s:
                agregar(d, s, c, costo(de_caracter[c]) + i * 1500)
    diccionario("pinyin.nvd", d, tope=80)


def zhuyin():
    datos = os.path.join(FUENTES, "mcb", "Source", "Data")
    veces = {}
    with open(os.path.join(datos, "phrase.occ"), encoding="utf-8") as f:
        for linea in f:
            p = linea.split()
            if len(p) == 2 and p[1].lstrip("-").isdigit():
                veces[p[0]] = max(int(p[1]), 0)
    total = sum(veces.values())

    def costo(palabra):
        return int(500 * math.log(total / (veces.get(palabra, 0) + 0.5)))

    d = collections.defaultdict(dict)
    frases = []
    with open(os.path.join(datos, "BPMFMappings.txt"), encoding="utf-8") as f:
        for linea in f:
            p = linea.split()
            if len(p) >= 2:
                frases.append((p[0], "".join(p[1:])))
    for palabra, clave in sorted(frases, key=lambda x: (-veces.get(x[0], 0), x))[:60000]:
        agregar(d, clave, palabra, costo(palabra))
    orden = collections.Counter()
    with open(os.path.join(datos, "BPMFBase.txt"), encoding="utf-8") as f:
        for linea in f:
            p = linea.split()
            if len(p) >= 2:
                orden[p[0]] += 1
                agregar(d, p[1], p[0], costo(p[0]) + (orden[p[0]] - 1) * 800)
    diccionario("zhuyin.nvd", d, tope=80)


os.makedirs(SALIDA, exist_ok=True)
distribuciones()
componer()
japones()
chino()
zhuyin()
