---
id: ctl-plataforma-sony-spic
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/sony-spic
depende_de: [controlador, plataforma, marcas, acpi]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-sony-spic

## Qué hace y qué promete
VAIO anteriores por su aparato SPIC (`SNY6001`): teclas, tapa y las radios que se pueden mandar. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, registros, números de función y bits: son del hardware o del firmware y están cotejados en I-116.

## Dónde tener más cuidado
Los tipos 2 y 3 del aparato no se distinguen (no se ve el PCI): se usa la tabla de sucesos de los dos juntos. Las radios solo se escriben.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-27).

## Lo que falta
- Ventilador: el byte 0x93 del controlador embebido se toma de 0 a 255 sin que se haya medido en un equipo; no se deja parar y al terminar se devuelve el valor que había.
- Leer el estado de las radios.
- Giro del ventilador (está en el controlador embebido, que aquí no se concede).
