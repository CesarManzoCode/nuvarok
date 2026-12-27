---
id: tactil
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/tactil
depende_de: [biblioteca, controlador]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# tactil

Lo común de los módulos de paneles, pantallas y tabletas que no los describe HID. Investigación: [I-120](../investigacion/externa/I-120.md).

## Qué hace y qué promete
- `Tactil`: lo propio de cada chip (anunciar, iniciar, leer, dormir, luces, un
  plazo si cuenta tiempo). `Montado` lo convierte en controlador de la familia:
  interrupción o, sin ella, consulta cada 12 ms; tras 8 lecturas fallidas avisa
  `Perdidos` y reinicia, hasta 4 veces.
- `Ficha` y `aparato`: el `InfoAparato` de una superficie. `Dedos`: contactos con
  los que se levantan. `usb::Tuberia`: la entrada de interrupción por USB.

## Lo que falta
Ajustes de un aparato: `ajustar` contesta `NoSoportado`.

## Pruebas
Sin pruebas automáticas; no se ha probado con el aparato.
