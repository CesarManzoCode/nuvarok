---
id: ctl-plataforma-huawei
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/huawei
depende_de: [controlador, plataforma, marcas, ctl-plataforma-wmi]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-huawei

## Qué hace y qué promete
MateBook y MagicBook por «HWMI»: límite de carga, luz del teclado (0 a 2), bloqueo de Fn y teclas. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
El primer byte de la respuesta es el resultado.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- El bloqueo de Fn por `\GFRS`/`\SFRS` no se ha probado en un equipo. La concesión da esos dos métodos de la raíz y ningún otro.
- El bloqueo de Fn de los modelos nuevos que lo llevan por métodos del ACPI (`GFRS` y `SFRS`) y no por «HWMI».
- Luz de silencio del micrófono: no se ofrece.
- Las rarezas por modelo (reinicio de la batería).
