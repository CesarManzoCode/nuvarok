---
id: ctl-plataforma-fujitsu
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/fujitsu
depende_de: [controlador, plataforma, marcas]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-fujitsu

## Qué hace y qué promete
Fujitsu por `FUJ02E3`: teclas, lámparas del teclado y límite de carga (50 a 100). Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
El brillo de `FUJ02B1` es del brillo del ACPI.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- El interruptor de las radios es físico y solo se lee; la lámpara de radios no se manda. No hay fuente para apagar la cámara.
- Luces del logotipo, de radio y de ahorro: no se ofrecen.
