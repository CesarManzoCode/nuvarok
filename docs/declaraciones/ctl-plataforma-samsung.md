---
id: ctl-plataforma-samsung
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/samsung
depende_de: [controlador, plataforma, marcas]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-samsung

## Qué hace y qué promete
Galaxy Book por `SAM04xx`: perfiles, límite de carga, luz del teclado, teclas, encender al abrir la tapa, carga por USB y bloqueo de cámara y micrófonos. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
Las respuestas se comprueban antes de leerlas.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- Teclas que llegan como códigos del teclado PS/2.
- Portátiles anteriores (interfaz SABI, por firma en memoria): no se hacen. Su única fuente la desactiva al arrancar por UEFI porque daña equipos, y Nuvarok solo arranca así.
