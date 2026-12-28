---
id: evdev
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/evdev
depende_de: [controlador]
decisiones: [D-011, D-017, D-029]
errores: []
zonas_protegidas: []
---

# evdev

Los códigos de evdev que hablan algunos aparatos virtuales ([virtio-input](ctl-entrada-virtio-input.md),
[el teclado de Xen](ctl-entrada-xen-vkbd.md)) y su traducción a teclas por su uso de HID y a
botones. Investigación: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- `uso_de`: de un código de tecla a (página, uso) de HID; `de_boton`: de un código de botón a
  `boton::*`.

## Dónde tener más cuidado
- Solo datos de la interfaz; no se copia código.

### Lo que falta
- Las teclas sin uso de HID equivalente se ignoran.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
