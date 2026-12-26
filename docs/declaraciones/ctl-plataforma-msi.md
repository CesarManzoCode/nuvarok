---
id: ctl-plataforma-msi
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/msi
depende_de: [controlador, plataforma, marcas, ctl-plataforma-wmi]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-msi

## Qué hace y qué promete
MSI por WMI: giro de ventiladores y teclas. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
El bloque de plataforma debe decir versión 2; giro = 480000 / periodo.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- Perfiles, límite de carga y luces: viven en la memoria del controlador embebido y necesitan reconocer el modelo por DMI.
- Retroiluminación por el bloque viejo de la BIOS: no se maneja.
