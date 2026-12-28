---
id: ctl-plataforma-gigabyte
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/gigabyte
depende_de: [controlador, plataforma, marcas, ctl-plataforma-wmi]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-gigabyte

## Qué hace y qué promete
Temperaturas de Gigabyte por WMI, hasta seis sensores. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
Cada valor es un entero con signo de 8 bits.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- Ventiladores: no hay fuente de una interfaz por WMI.
