#!/usr/bin/env python3
"""Regenera los binarios de este directorio y `tabla.rs` a partir de los `.vert` y `.frag`.

Uso: generar.py TRABAJO
TRABAJO es una carpeta vacía para lo intermedio. Hacen falta clang, libdrm, EGL y el
controlador `crocus` de Mesa; no hace falta una gráfica Intel: `herramienta/falso.c` contesta
por ella. De cada generación quedan los binarios de todos sus programas y los números que el
compilador eligió para cada uno (registros, largos de lectura del URB), que el estado 3D de
`src/dibujo/` tiene que repetir.
"""
import glob, os, re, shutil, subprocess, sys

AQUI = os.path.dirname(os.path.abspath(__file__))
TRABAJO = os.path.abspath(sys.argv[1])
PROGRAMAS = ["color", "textura", "opaca", "bt601", "bt709"]
# nombre: (identificador, versión). Ivy Bridge, Bay Trail y Haswell comparten binarios, y
# Broadwell con Cherryview.
GENERACIONES = {
    "gen4": ("0x29A2", 400),
    "gen45": ("0x2A42", 450),
    "gen5": ("0x0046", 500),
    "gen6": ("0x0126", 600),
    "gen7": ("0x0166", 700),
    "gen8": ("0x1616", 800),
}
RELLENO = 512  # lo que el motor puede leer más allá del final


def correr(gen, programa):
    ide, ver = GENERACIONES[gen]
    d = f"{TRABAJO}/{gen}-{programa}"
    shutil.rmtree(d, ignore_errors=True)
    for s in ("cache", "bos", "sueltos"):
        os.makedirs(f"{d}/{s}")
    e = dict(os.environ, FALSO_BOS=f"{d}/bos", FALSO_ID=ide, FALSO_VER=str(ver), FALSO_REV="9", HOME=f"{d}/cache",
             MESA_SHADER_CACHE_DISABLE="true", INTEL_DEBUG="bat", INTEL_SIMD_DEBUG="fs8", LD_PRELOAD=f"{TRABAJO}/falso.so",
             INTEL_SHADER_BIN_DUMP_PATH=f"{d}/sueltos")
    if ver == 800:
        e["CROCUS_GEN8"] = "1"
    r = subprocess.run([f"{TRABAJO}/corre", f"{AQUI}/vertices.vert", f"{AQUI}/{programa}.frag"], env=e, capture_output=True, check=True)
    return d, (r.stdout + r.stderr).decode(errors="replace")


def bloques(lote):
    """Los campos de cada orden y de cada estado que decodificó Mesa."""
    sal, actual = {}, None
    for l in lote.split("\n"):
        m = re.match(r"^0x[0-9a-f]+:  0x[0-9a-f]+:  (\S+)", l)
        t = re.match(r"^(VS|Clip|SF|WM) State Table:", l)
        if m or t:
            actual = sal.setdefault(m[1] if m else t[1], {})
            continue
        if l.startswith("Referenced"):
            actual = None
            continue
        c = re.match(r"^\s+([A-Za-z0-9 /]+?): (0x[0-9a-f]+|\d+)", l)
        if c and actual is not None:
            actual.setdefault(c[1], int(c[2], 0))
    return sal


def codigo_de(d):
    """La memoria de programas de Mesa: la que tiene dentro los binarios que volcó su compilador."""
    sueltos = [open(r, "rb").read() for r in glob.glob(f"{d}/sueltos/*.bin")]
    assert len(sueltos) == 2, d
    for ruta in sorted(glob.glob(f"{d}/bos/*.bo"), key=lambda r: -int(os.path.basename(r).split("-")[0])):
        b = open(ruta, "rb").read()
        if all(s in b for s in sueltos):
            b = b.rstrip(b"\0")
            return b + bytes(-len(b) % 64)
    raise AssertionError(f"{d}: ninguna memoria tiene los dos programas")


def datos(gen, texto):
    lotes = re.split(r"^.*flush with.*$", texto, flags=re.M)
    viejo = GENERACIONES[gen][1] < 600
    b = bloques(lotes[2 if viejo else 1])
    p = dict.fromkeys(CAMPOS, 0)
    if viejo:
        vs, clip, sf, wm = b["VS"], b["Clip"], b["SF"], b["WM"]
        base = vs["Kernel Start Pointer"]
        for quien, e in (("vs", vs), ("clip", clip), ("sf", sf)):
            p[quien] = e["Kernel Start Pointer"] - base
            p[quien + "_grf"] = e.get("GRF Register Count", 0)
            p[quien + "_datos"] = e["Dispatch GRF Start Register For URB Data"]
            p[quien + "_lee"] = e["Vertex URB Entry Read Length"]
            p[quien + "_entrada"] = e.get("URB Entry Allocation Size", 0)
        p["vs_constantes"] = vs["Constant URB Entry Read Length"]
        p["ps"] = wm["Kernel Start Pointer 0"] - base
        p["ps_grf"] = wm["GRF Register Count 0"]
        p["ps_datos"] = wm["Dispatch GRF Start Register For Constant/Setup Data 0"]
        p["ps_lee"] = wm["Setup URB Entry Read Length"]
    else:
        vs = b["3DSTATE_VS"]
        ps = b["3DSTATE_PS"] if "3DSTATE_PS" in b else b["3DSTATE_WM"]
        sbe = b["3DSTATE_SBE"] if "3DSTATE_SBE" in b else b["3DSTATE_SF"]
        base = vs["Kernel Start Pointer"]
        p["vs"] = 0
        p["vs_datos"] = vs["Dispatch GRF Start Register For URB Data"]
        p["vs_lee"] = vs["Vertex URB Entry Read Length"]
        p["ps"] = (ps["Kernel Start Pointer 0"] - base) & 0xFFFFFFFF
        p["ps_datos"] = ps["Dispatch GRF Start Register For Constant/Setup Data 0"]
        p["ps_lee"] = sbe["Vertex URB Entry Read Length"]
    return p


CAMPOS = ["vs", "vs_grf", "vs_datos", "vs_lee", "vs_entrada", "vs_constantes", "clip", "clip_grf", "clip_datos", "clip_lee",
          "clip_entrada", "sf", "sf_grf", "sf_datos", "sf_lee", "sf_entrada", "ps", "ps_grf", "ps_datos", "ps_lee"]


def main():
    os.makedirs(TRABAJO, exist_ok=True)
    h = AQUI + "/herramienta/"
    subprocess.run(["clang", "-w", "-O1", "-o", f"{TRABAJO}/corre", h + "corre.c", "-lEGL", "-lGLESv2"], check=True)
    subprocess.run(["clang", "-w", "-O1", "-shared", "-fPIC", "-I/usr/include/libdrm", "-o", f"{TRABAJO}/falso.so", h + "falso.c", "-ldl"], check=True)
    tabla = ["// Lo escribe `generar.py`: no se edita a mano.", "use super::{Paquete, Programa};", ""]
    for gen in GENERACIONES:
        junto, filas = b"", []
        for programa in PROGRAMAS:
            d, texto = correr(gen, programa)
            open(f"{d}/salida.txt", "w").write(texto)
            p = datos(gen, texto)
            codigo = codigo_de(d)
            for quien in ("vs", "clip", "sf", "ps"):
                if quien in ("vs", "ps") or GENERACIONES[gen][1] < 600:
                    assert p[quien] < len(codigo) and any(codigo[p[quien]:p[quien] + 16]), (gen, programa, quien, p)
            desde = len(junto)
            for quien in ("vs", "clip", "sf", "ps"):
                if quien in ("vs", "ps") or GENERACIONES[gen][1] < 600:
                    p[quien] += desde
            junto += codigo
            valores = ", ".join(f"{c}: {p[c]:#x}" if c in ("vs", "clip", "sf", "ps") else f"{c}: {p[c]}" for c in CAMPOS)
            filas.append(f"        // {programa}\n        Programa {{ {valores} }},")
        junto += bytes(RELLENO)
        open(f"{AQUI}/{gen}.bin", "wb").write(junto)
        tabla += [f"pub static {gen.upper()}: Paquete = Paquete {{", f'    codigo: include_bytes!("{gen}.bin"),', "    programas: ["] + filas + ["    ],", "};"]
        print(gen, len(junto))
    open(AQUI + "/tabla.rs", "w").write("\n".join(tabla) + "\n")


main()
