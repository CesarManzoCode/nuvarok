---
id: ctl-video-intel-gen9
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/intel-gen9
depende_de: [intel-graficas, controlador]
decisiones: [D-011, D-061]
errores: []
zonas_protegidas: []
---

# ctl-video-intel-gen9

Módulo de las gráficas Intel de Skylake a Raptor Lake y DG1 (190 identificadores PCI). Lo común
está en [intel-graficas](intel-graficas.md). Fuentes en [I-090](../investigacion/externa/I-090.md)
e [I-125](../investigacion/externa/I-125.md).
No se ha probado en ninguna gráfica.

## Qué hace y qué promete

| Familia | Cambiar el reloj de un puerto (otro modo o encender otro monitor) |
|---|---|
| Skylake, Kaby, Coffee, Comet Lake | DPLL0-3 y niveles por tabla, puertos A a E |
| Ice Lake a Raptor Lake, DG1 | PLL y PHY combo, puertos combo; los TC no |
| Broxton, Apollo y Gemini Lake | no: su PHY y su PLL son otros; queda el reloj del firmware |

Donde no se cambia el reloj, se puede usar el enlace que dejó el firmware (otros tiempos que
quepan en él, o el panel a su modo nativo). DMC de `/usr/lib/firmware/i915`; sin él funciona igual
y lo avisa. Copias, dibujo, cómputo y órdenes: todas, sin
firmware.

## Lo que falta
Lo de [intel-graficas](intel-graficas.md), y además: PHY de Broxton y Gemini Lake; DSI; los ajustes
eléctricos propios de cada máquina que trae el VBT (nivel de HDMI, iboost fuera de Skylake).

## Se toca libremente
Los nombres de las familias.

## No tocar sin revisar
Nada señalado.

## Dónde tener más cuidado
- `tablas.rs` son valores eléctricos cotejados contra la fuente: un número mal puesto deja el
  monitor sin señal.
- En Skylake el DPLL0 da también el reloj de la pantalla: el panel solo puede ir a las tasas que
  no lo cambian.

## Pruebas
No tiene pruebas automáticas.
