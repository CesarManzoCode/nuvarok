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
Toma la imagen que dejó el firmware y la maneja: búferes, planos, cursor, gama, cambio de imagen,
otros tiempos que quepan en el enlace ya entrenado, EDID, brillo, sonido, energía y suspender. Carga
el DMC, el GuC y el HuC de `/usr/lib/firmware/i915` y `xe`. Copias, dibujo y cómputo van por el GuC:
sin su archivo no hay motores, y la pantalla sigue; sin el HuC solo se avisa.

El GuC y el HuC suman 1 787 127 bytes a `CONTROLADORES.PAQ`, donde van en `.zst` tal como vienen
(4 890 688 descomprimidos), entre las cinco parejas:
DG2, Meteor y Arrow Lake (la misma), Lunar Lake, Battlemage y Panther Lake.

## Lo que falta
Lo de [intel-graficas](intel-graficas.md), y además:
- PLL y PHY C10, C20 y SNPS: no se cambia el reloj de ningún puerto (`NoSoportado`), así que no se
  enciende un monitor que el firmware no dejó encendido.
- Activar la memoria y la pantalla de una tarjeta que el firmware no encendió.

## Se toca libremente
Los nombres de las familias.

## No tocar sin revisar
Nada señalado.

## Dónde tener más cuidado
Las versiones de pantalla y motores de cada familia deciden qué registros se tocan.

## Pruebas
No tiene pruebas automáticas.
