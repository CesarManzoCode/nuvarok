---
id: ctl-plataforma-dell
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/dell
depende_de: [controlador, plataforma, marcas, ctl-plataforma-wmi]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-dell

## Qué hace y qué promete
Dell por WMI: teclas, modo tableta, perfiles térmicos y luz del teclado por las llamadas SMBIOS. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
El tamaño del búfer de las llamadas lo dice el bloque descriptor; sin él no se llama.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- Radios: solo Latitude y Precision con interruptor físico, y su estado solo se sabe después de fijarlo; sin probar. No hay fuente para apagar la cámara. Fuera por decisión del encargo: las órdenes SMM.
- Límite de carga: va por fichas de la tabla SMBIOS, que no se puede leer desde un módulo.
- No se registra la aplicación ante el firmware y los radios no se tocan.
- Ventiladores por SMM (i8k): no se hace, no hay una forma segura desde un módulo.
