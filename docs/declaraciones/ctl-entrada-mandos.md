---
id: ctl-entrada-mandos
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/mandos
depende_de: [biblioteca, controlador, hid]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-mandos

Módulo de la familia `entrada` ([entrada](entrada.md)) sobre [hid](hid.md). Investigación:
[I-121](../investigacion/externa/I-121.md).

## Qué hace y qué promete
Mandos HID genéricos que están en su tabla (200, por USB y Bluetooth): los lee `ControladorHid` y
aquí sus botones y ejes quedan en la disposición estándar, con la cruz hecha de botones convertida
en ejes. Los que no están los toma `ctl-entrada-hid-usb` tal cual.

## Se toca libremente
`tabla.rs`, que se genera de la fuente de la hoja I-121.

## No tocar sin revisar
El orden en que se cuentan botones y ejes: es el de la tabla.

## Dónde tener más cuidado
La tabla cuenta los ejes como los ordena Linux; un mando con ejes de simulación puede quedar
cambiado.

## Lo que falta
Probar la asignación con mandos reales.

## Pruebas
Sin pruebas automáticas ni con el aparato real.
