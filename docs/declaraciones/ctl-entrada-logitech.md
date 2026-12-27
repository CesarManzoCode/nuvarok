---
id: ctl-entrada-logitech
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/logitech
depende_de: [biblioteca, controlador, hid]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-logitech

Módulo de la familia `entrada` ([entrada](entrada.md)) sobre [hid](hid.md). Investigación:
[I-121](../investigacion/externa/I-121.md).

## Qué hace y qué promete
Habla HID++ con los receptores Unifying, Bolt y Lightspeed (un aparato de entrada por puesto
enlazado, que aparece y se va) y con los Logitech por Bluetooth (su entrada corriente sigue pasando):
nombre, batería (2.0 y 1.0), resolución (`Ajuste::Resolucion`), rueda de alta resolución y botones
que el ratón no da por su cuenta. Los mueve a HID++ mientras los tiene y los devuelve al soltar.
Lo que teclean y mueven los aparatos de un receptor sigue llegando por [usb](usb.md).

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
Solo un pedido en vuelo: las respuestas se reconocen por puesto, índice y función.

## Dónde tener más cuidado
Un aparato dormido no contesta; su pedido vence y se sigue.

## Lo que falta
- Emparejar y desemparejar: el trait de la familia `entrada` no tiene operación que lo pida.
- Aparatos Logitech con cable directo y receptores Nano.
- SmartShift, informes por segundo y perfiles.

## Pruebas
Sin pruebas automáticas ni con el aparato real.
