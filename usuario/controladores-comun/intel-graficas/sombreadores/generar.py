#!/usr/bin/env python3
"""Regenera los binarios de este directorio y `tabla.rs` a partir de los `.comp`.

Uso: generar.py TRABAJO CABECERAS_VULKAN
TRABAJO es una carpeta para lo intermedio; CABECERAS_VULKAN, la que tiene `vulkan/vk10.h` (la
parte 1.0 de la cabecera de Vulkan). Hacen falta glslangValidator, clang, libdrm y el Vulkan
de Mesa para Intel. No hace falta una gráfica Intel: `herramienta/falso.c` contesta por ella.
"""
import os, re, shutil, subprocess, sys

AQUI = os.path.dirname(os.path.abspath(__file__))
TRABAJO, VULKAN = map(os.path.abspath, sys.argv[1:3])
PROGRAMAS = ["componer", "preparar", "repartir", "pintar"]
# nombre: (identificador, versión, revisión, usa la interfaz nueva, memoria propia)
PLATAFORMAS = {
    "gen9": ("0x3E92", 900, 2, 0, 0),
    "gen9lp": ("0x5A85", 900, 11, 0, 0),
    "gen11": ("0x8A52", 1100, 7, 0, 0),
    "gen12": ("0x9A49", 1200, 3, 0, 0),
    "dg2": ("0x56A0", 1255, 8, 1, 1),
    "mtl": ("0x7D55", 1271, 4, 1, 0),
    "xe2": ("0x64A0", 2004, 4, 1, 0),
    "xe3": ("0xB080", 3000, 4, 1, 0),
}
RELLENO = 512  # lo que el procesador puede adelantar más allá del final


def palabras(texto, orden):
    """Las palabras crudas de la última vez que aparece la orden."""
    sal = None
    for l in texto.split("\n"):
        m = re.match(r"^0x[0-9a-f]+:  0x[0-9a-f]{8}:  (\S+)", l)
        if m:
            if m[1] == orden:
                sal = []
                dentro = True
            else:
                dentro = False
            continue
        m = re.match(r"^0x[0-9a-f]+:  0x([0-9a-f]{8}) : Dword (\d+)", l)
        if m and sal is not None and dentro and int(m[2]) == len(sal):
            sal.append(int(m[1], 16))
    return sal


def main():
    os.makedirs(TRABAJO, exist_ok=True)
    corre, falso = TRABAJO + "/corre", TRABAJO + "/falso.so"
    h = AQUI + "/herramienta/"
    subprocess.run(["clang", "-w", "-O1", "-I" + VULKAN, "-o", corre, h + "corre.c", "-ldl"], check=True)
    subprocess.run(["clang", "-w", "-O1", "-shared", "-fPIC", "-I/usr/include/libdrm", "-o", falso, h + "falso.c", "-ldl"], check=True)
    for p in PROGRAMAS:
        subprocess.run(["glslangValidator", "-V", "--quiet", "--target-env", "vulkan1.3", "-o", f"{TRABAJO}/{p}.spv", f"{AQUI}/{p}.comp"], check=True)
    tabla = ["// Lo escribe `generar.py`: no se edita a mano.", "use super::{Paquete, Programa};", ""]
    for nombre, (ide, ver, rev, nueva, propia) in PLATAFORMAS.items():
        junto, filas = b"", []
        for p in PROGRAMAS:
            vuelco = TRABAJO + "/vuelco"
            if os.path.exists(vuelco):
                os.remove(vuelco)
            sueltos_en = TRABAJO + "/sueltos"
            shutil.rmtree(sueltos_en, ignore_errors=True)
            os.mkdir(sueltos_en)
            e = dict(os.environ, FALSO_ID=ide, FALSO_VER=str(ver), FALSO_REV=str(rev), HOME=TRABAJO,
                     MESA_SHADER_CACHE_DISABLE="true", INTEL_FORCE_PROBE="*", INTEL_DEBUG="bat,cs",
                     FALSO_VUELCO=vuelco, INTEL_SHADER_BIN_DUMP_PATH=sueltos_en, LD_PRELOAD=falso)
            if nueva:
                e["FALSO_XE"] = "1"
            if propia:
                e["FALSO_VRAM"] = "1"
            r = subprocess.run([corre, f"{TRABAJO}/{p}.spv", "16", "0"], env=e, capture_output=True, check=True)
            t = (r.stdout + r.stderr).decode(errors="replace")
            # El compilador dice el largo de dos formas, según la generación.
            largos = {int(m[1]): int(m[2]) for m in re.finditer(r"CS SIMD(\d+) shader: \d+ instrs, (\d+) code size.*?0:0 spills:fills, 0 scratch", t)}
            largos |= {int(m[1]): int(m[2]) for m in re.finditer(r"SIM[DT](\d+) shader: .*?0:0 spills:fills.*?Compacted \d+ to (\d+) bytes", t)}
            if nueva:
                w = palabras(t, "COMPUTE_WALKER")
                simd = 8 << (w[4] >> 30)
                assert simd == 8 << (w[4] >> 17 & 3), "tamaño de los mensajes"
                d = 18 if ver < 2000 else 19
                ksp, emite = w[d], w[4] >> 26 & 7
                hilos = int(re.findall(r"Number of Threads in GPGPU Thread Group: (\d+)", t)[-1])
                comunes = 0
                fijo = w[d:d + 8]
                fijo[0] = 0
            else:
                w = palabras(t, "GPGPU_WALKER")
                simd, hilos, ksp, emite = 8 << (w[4] >> 30), (w[4] & 0x3F) + 1, 0, 0
                comunes = int(re.findall(r"Cross-Thread Constant Data Read Length: (\d+)", t)[-1])
                assert int(re.findall(r"Constant URB Entry Read Length: (\d+)", t)[-1]) == 1
                fijo = [0, 0, 1 << 20 if ver == 1200 else 0, 0, 0, 1 << 16, hilos, comunes]
                assert int(re.findall(r"Per Thread Scratch Space: (\d+)", t)[-1]) == 0
            if nueva:
                crudo = open(vuelco, "rb").read()[ksp:ksp + largos[simd]]
            else:
                sueltos = os.listdir(sueltos_en)
                assert len(sueltos) == 1
                crudo = open(sueltos_en + "/" + sueltos[0], "rb").read()
            assert len(crudo) == largos[simd] and any(crudo[:16])
            mascara = w[5] if nueva else w[13]
            filas.append(f"        Programa {{ desde: {len(junto)}, simd: {simd}, hilos: {hilos}, emite: {emite}, mascara: {mascara:#x}, descriptor: [{', '.join(map(hex, fijo))}] }},")
            junto += crudo + bytes(-len(crudo) % 64 + RELLENO)
        open(f"{AQUI}/{nombre}.bin", "wb").write(junto)
        tabla += [f"pub static {nombre.upper()}: Paquete = Paquete {{", f'    codigo: include_bytes!("{nombre}.bin"),', "    programas: ["] + filas + ["    ],", "};"]
        print(nombre, len(junto), *filas, sep="\n")
    open(AQUI + "/tabla.rs", "w").write("\n".join(tabla) + "\n")


main()
