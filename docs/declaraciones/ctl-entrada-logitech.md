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

- Receptores Unifying, Bolt, Lightspeed y Nano: el receptor es un aparato de clase `RECEPTOR`
  con el que se empareja (en Bolt, el primero que se ofrece; si es un teclado, las notas dicen
  la clave que hay que teclear) y cada puesto se olvida con `Desemparejar`.
- SmartShift (`Ajuste::Embrague`).
- Aparatos HID++ por cable directo (`c07d` a `c094` y `c32b` a `c344`, tercera interfaz).

- Luces por HID++ 2.0 (0x8070, 0x8071) con `hid::luces`: apagado y color fijo por zona, en aparatos
  por cable y en los de un receptor. Se averiguan con cada enlace y se reponen los colores puestos.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
Solo un pedido en vuelo: las respuestas se reconocen por puesto, índice y función.

## Dónde tener más cuidado
Un aparato dormido no contesta; su pedido vence y se sigue.

## Lo que falta
- Los receptores Nano no dejan olvidar un aparato: contesta que no se puede.
- En Bolt no se elige entre varios aparatos ofrecidos.
- Un aparato por cable fuera de esos rangos queda con el HID genérico.
- Informes por segundo y perfiles.

## Pruebas
Sin pruebas automáticas ni con el aparato real.
