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

| Familia | PLL, PHY y niveles |
|---|---|
| Skylake, Kaby, Coffee, Comet Lake | DPLL0-3 y niveles por tabla, puertos A a E (`skl.rs`) |
| Broxton, Apollo y Gemini Lake | un PLL por puerto y PHY DDI (`bxt.rs`) |
| Ice Lake a Raptor Lake, DG1 | PLL y PHY combo en los puertos fijos (`icl.rs`) |
| Ice Lake, Tiger Lake, Alder Lake P | USB-C: PLL MG o Dekel y el de Thunderbolt, modo alterno o túnel según lo enchufado (`tc.rs`) |

Donde no se cambia el reloj, se usa el enlace que dejó el firmware (otros tiempos que quepan en él,
o el panel a su modo nativo). DMC de `/usr/lib/firmware/i915`; sin él funciona igual y lo avisa.
Copias, dibujo, cómputo, órdenes y video: sin firmware. En video decodifica, codifica H.264 y pasa a
RGB, como dice [intel-graficas](intel-graficas.md).

## Lo que falta
Lo de [intel-graficas](intel-graficas.md), y además: la tabla de bajo voltaje del eDP de Broxton; DSI;
los ajustes eléctricos propios de cada máquina que trae el VBT (nivel de HDMI, iboost fuera de
Skylake).

## Se toca libremente
Los nombres de las familias.

## No tocar sin revisar
Nada señalado.

## Dónde tener más cuidado
- `tc.rs` toma el PHY antes de tocarlo y lo suelta al apagar: sin eso el puerto USB-C queda tomado.
- `tablas.rs` son valores eléctricos cotejados contra la fuente: un número mal puesto deja el
  monitor sin señal.
- En Skylake el DPLL0 da también el reloj de la pantalla: el panel solo puede ir a las tasas que
  no lo cambian.

## Pruebas
No tiene pruebas automáticas.
