---
id: ctl-video-intel-xe
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/intel-xe
depende_de: [intel-graficas, controlador]
decisiones: [D-011, D-061]
errores: []
zonas_protegidas: []
---

# ctl-video-intel-xe

Módulo de Arc Alchemist (DG2), Meteor Lake, Arrow Lake, Lunar Lake, Battlemage y Panther Lake (69
identificadores PCI). Lo común está en [intel-graficas](intel-graficas.md). Fuentes en
[I-090](../investigacion/externa/I-090.md) e [I-125](../investigacion/externa/I-125.md). No se ha probado en ninguna gráfica.

## Qué hace y qué promete

| Familia | PLL, PHY y niveles |
|---|---|
| Arc Alchemist (DG2) | PHY Synopsys con MPLLB, cualquier reloj TMDS (`dg2.rs`, `pll_hdmi.rs`) |
| Meteor Lake, Arrow Lake, Lunar Lake, Battlemage, Panther Lake | PHY C10 y C20 por su bus de mensajes, puertos USB-C según lo enchufado (`cx0.rs`) |

Modos, hasta 4 pantallas y todo lo demás de [intel-graficas](intel-graficas.md), con 128b/132b en
los PHY que lo dan. Carga el DMC, el GuC y el HuC de `/usr/lib/firmware/i915` y `xe`. Copias, dibujo,
cómputo y video van por el GuC: sin su archivo no hay motores, y la pantalla sigue; sin el HuC solo
se avisa.

El GuC y el HuC suman 1 787 127 bytes a `CONTROLADORES.PAQ`, donde van en `.zst` tal como vienen
(4 890 688 descomprimidos), entre las cinco parejas:
DG2, Meteor y Arrow Lake (la misma), Lunar Lake, Battlemage y Panther Lake.

## Lo que falta
Lo de [intel-graficas](intel-graficas.md), y además:
- Activar la memoria y la pantalla de una tarjeta que el firmware no encendió.
- Sin cotejar en hardware: la base del PHY del puerto USB-C de DG2 y el divisor HDMI calculado de
  C20 (se trunca a 8 bits).
- Activar la memoria y la pantalla de una tarjeta que el firmware no encendió.
- Sin cotejar en hardware: la base del PHY del puerto USB-C de DG2 y el divisor HDMI calculado de
  C20 (se trunca a 8 bits).

## Se toca libremente
Los nombres de las familias.

## No tocar sin revisar
Nada señalado.

## Dónde tener más cuidado
`tablas_dg2.rs` y `tablas_cx0.rs` son valores de PLL y de ecualización cotejados contra la fuente.
Las versiones de pantalla y motores de cada familia deciden qué registros se tocan.

## Pruebas
No tiene pruebas automáticas.
