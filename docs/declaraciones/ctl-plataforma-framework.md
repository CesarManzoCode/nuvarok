---
id: ctl-plataforma-framework
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/framework
depende_de: [controlador, plataforma, marcas]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-framework

## Qué hace y qué promete
Framework con AMD o Core Ultra: temperaturas y giro (solo lectura), tapa, luz del teclado y límite de carga. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
Los puertos son fijos (0x200, 0x800, 0xE00) y el firmware no los pone en `_CRS`: se piden a la concesión.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- El servicio de plataforma hoy solo concede la memoria del TPM y niega los puertos: hasta que conceda los tres rangos a `FRMWC004`, el módulo contesta con ese error y no hace nada.
- Framework con Intel anteriores (MEC, anunciadas como `PNP0C09`): no se manejan.
- Mando del ventilador y avisos de la tapa: no se hacen.
