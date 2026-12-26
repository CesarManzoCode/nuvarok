---
id: ctl-plataforma-termica-acpi
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/termica-acpi
depende_de: [controlador, plataforma]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-termica-acpi

## Qué hace y qué promete
Zonas térmicas y ventiladores del ACPI. Fuentes en
[I-083](../investigacion/externa/I-083.md).

- Zona (`acpi-ambito/zona-termica`): temperatura, crítica, caliente, pasiva y los niveles
  activos con sus ventiladores.
- Ventilador (`PNP0C0B`, `INT3404`, `INTC10xx`): por `_FIF`, `_FPS`, `_FSL` y `_FST`; sin
  ellos, encendido o apagado (D0 y D3).
- `Mando::Firmware` repone el control que había al tomarlo. El rescate lo pone al máximo.

Cuánto gira lo decide [plataforma](plataforma.md). El enfriamiento pasivo y el apagado
crítico son del núcleo.

## Se toca libremente
Textos.

## No tocar sin revisar
El rescate va al máximo, no al valor inicial.

## Dónde tener más cuidado
Las temperaturas vienen en décimas de kelvin.

## Pruebas
Ninguna: sin probar en hardware.

## Lo que falta
- Las zonas halladas no reciben `Notify`: se leen cuando hacen falta.
- `_SCP`, `_TZD` y los puntos de `_FPS` con ruido y potencia no se usan.
