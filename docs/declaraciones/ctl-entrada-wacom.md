---
id: ctl-entrada-wacom
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/wacom
depende_de: [biblioteca, controlador, tactil, hid]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-wacom

Módulo de la familia `entrada` ([entrada](entrada.md)): tabletas y pantallas Wacom por USB con informes propios (144 modelos). Investigación: [I-120](../investigacion/externa/I-120.md).

## Qué hace y qué promete
- Penpartner, PL, PTU, DTU, Graphire, Bamboo, Intuos 1 a 5, Intuos Pro, Cintiq y
  digitalizadores de portátil: lápiz con presión, inclinación, giro, goma y
  serie; teclas, aros y tiras; toque de dos o muchos dedos.
- Las modernas (Wacom One de pantalla, Pro de 2017 y posteriores, CTL-4100) y las de I²C son HID y
  las llevan `hid-usb` y `hid-i2c`, con las correcciones de [hid](hid.md).

## Lo que falta
- El ratón y la lente de las tabletas, el aerógrafo (rueda), el receptor
  inalámbrico, el mando ExpressKey Remote y el Bamboo Pad.
- Bluetooth. La I²C no HID (`wacom_i2c`), sin identificador de ACPI.
- En las modernas, el aro y las teclas salen solo si su descriptor las declara
  como botones; el aro no sale.
- No se avisa la batería ni se dan las luces de modo ni las pantallas OLED.

## Pruebas
Sin pruebas automáticas; no se ha probado con el aparato.
