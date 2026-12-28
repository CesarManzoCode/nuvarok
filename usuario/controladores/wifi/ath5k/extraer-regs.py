#!/usr/bin/env python3
"""Escribe src/regs.rs con los registros y campos que usa el módulo.

Uso: python3 -I extraer-regs.py <carpeta ath5k> <carpeta src>

Busca cada `r::NOMBRE` en los .rs de `src` y lo calcula con los `#define` de
`reg.h`, `ath5k.h`, `eeprom.h`, `desc.h` y `../reg.h`.
"""
import importlib.util
import pathlib
import re
import sys

# Sin __pycache__ junto al programa.
sys.dont_write_bytecode = True
_ruta = pathlib.Path(__file__).resolve().with_name("extraer-tablas.py")
_spec = importlib.util.spec_from_file_location("tablas", _ruta)
tablas = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(tablas)

# Los nombres cortos de los campos de los descriptores (`desc.h`).
PREFIJOS = [
    ("TX4_", "AR5K_4W_TX_DESC_"),
    ("TX2_", "AR5K_2W_TX_DESC_"),
    ("TX_STAT", "AR5K_DESC_TX_STATUS"),
    ("RX_CTL", "AR5K_DESC_RX_CTL"),
    ("RX5212_STAT", "AR5K_5212_RX_DESC_STATUS"),
    ("RX5210_STAT", "AR5K_5210_RX_DESC_STATUS"),
]
SUFIJOS = {
    "CTL0_ANT_MODE": "CTL0_ANT_MODE_XMIT",
    "CTL0_ANT_MODE_5211": "CTL0_ANT_MODE_XMIT_5211",
    "CTL0_KEY_VALID": "CTL0_ENCRYPT_KEY_VALID",
    "CTL1_KEY_IDX": "CTL1_ENCRYPT_KEY_IDX",
    "CTL1_KEY_IDX_5210": "CTL1_ENC_KEY_IDX_5210",
    "CTL1_KEY_IDX_5211": "CTL1_ENC_KEY_IDX_5211",
    "CTL1_RTS_DURATION_5210": "CTL1_RTS_DURATION_5210",
    "CTL2_TRIES0": "CTL2_XMIT_TRIES0",
    "CTL2_TRIES1": "CTL2_XMIT_TRIES1",
    "CTL2_TRIES2": "CTL2_XMIT_TRIES2",
    "CTL2_TRIES3": "CTL2_XMIT_TRIES3",
    "CTL3_RATE0": "CTL3_XMIT_RATE0",
    "CTL3_RATE1": "CTL3_XMIT_RATE1",
    "CTL3_RATE2": "CTL3_XMIT_RATE2",
    "CTL3_RATE3": "CTL3_XMIT_RATE3",
    "0_OK": "0_FRAME_XMIT_OK",
    "0_SHORT_RETRY": "0_SHORT_RETRY_COUNT",
    "0_LONG_RETRY": "0_LONG_RETRY_COUNT",
    "0_FIFO": "0_FIFO_UNDERRUN",
    "1_FINAL_IX": "1_FINAL_TS_IX_5212",
    "1_ACK_SIGNAL": "1_ACK_SIG_STRENGTH",
    "0_SIGNAL": "0_RECEIVE_SIGNAL",
    "0_RATE": "0_RECEIVE_RATE",
    "0_ANTENNA": "0_RECEIVE_ANTENNA",
    "0_ANT_5210": "0_RECEIVE_ANT_5210",
    "0_ANT_5211": "0_RECEIVE_ANT_5211",
    "1_OK": "1_FRAME_RECEIVE_OK",
    "1_CRC": "1_CRC_ERROR",
    "1_PHY": "1_PHY_ERROR",
    "1_PHY_CODE": "1_PHY_ERROR_CODE",
    "1_DECRYPT": "1_DECRYPT_CRC_ERROR",
    "1_MIC": "1_MIC_ERROR",
    "1_TSTAMP": "1_RECEIVE_TIMESTAMP",
    "1_KEY_VALID": "1_KEY_INDEX_VALID",
    "1_KEY_IDX": "1_KEY_INDEX",
    "1_FIFO": "1_FIFO_OVERRUN_5210",
}


def nombre_original(corto, d):
    if corto.startswith("AR_"):
        return corto if corto in d.simples else None
    for prefijo, largo in PREFIJOS:
        if not corto.startswith(prefijo):
            continue
        resto = corto[len(prefijo):]
        for sufijo, cambio in sorted(SUFIJOS.items(), key=lambda p: -len(p[0])):
            if resto.endswith(sufijo):
                candidato = largo + resto[: -len(sufijo)] + cambio
                if candidato in d.simples:
                    return candidato
        if largo + resto in d.simples:
            return largo + resto
    for candidato in ("AR5K_" + corto, "ATH5K_" + corto, corto):
        if candidato in d.simples:
            return candidato
    return None


def main(carpeta, src):
    def leer(n):
        with open(f"{carpeta}/{n}", encoding="utf-8") as f:
            return tablas.sin_comentarios(f.read())

    d = tablas.Definiciones([leer(n) for n in ("reg.h", "ath5k.h", "eeprom.h", "desc.h", "../reg.h")])
    usados = set()
    for archivo in sorted(pathlib.Path(src).glob("*.rs")):
        if archivo.name == "regs.rs":
            continue
        texto = archivo.read_text(encoding="utf-8")
        usados.update(re.findall(r"\br::([A-Z][A-Z0-9_]*)", texto))
        for grupo in re.findall(r"\buse crate::regs::\{([^}]*)\}", texto):
            usados.update(re.findall(r"[A-Z][A-Z0-9_]+", grupo))

    lineas, faltan = [], []
    for corto in sorted(usados):
        largo = nombre_original(corto, d)
        if largo is None:
            faltan.append(corto)
            continue
        valor = d.valor(d.simples[largo], (largo,)) & 0xFFFFFFFF
        lineas.append(f"pub const {corto}: u32 = 0x{valor:08x};")
    if faltan:
        raise SystemExit("sin definición: " + " ".join(faltan))
    cabecera = (
        "//! Registros y campos de los AR5210 a AR5414 (I-096). Lo escribe\n"
        "//! `extraer-regs.py`; no se edita a mano.\n\n"
    )
    pathlib.Path(src, "regs.rs").write_text(cabecera + "\n".join(lineas) + "\n", encoding="utf-8")
    print(len(lineas), "registros")


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
