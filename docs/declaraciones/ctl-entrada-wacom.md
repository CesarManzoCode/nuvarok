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
  serie; teclas, aros y tiras; toque de dos o muchos dedos; ratón y lente.
- El receptor inalámbrico (con batería), el mando ExpressKey Remote, el Bamboo
  Pad y el digitalizador EMR por I²C sin HID (`WAC_I2C_EMR`).
- Las modernas (Wacom One de pantalla, Pro de 2017 y posteriores, CTL-4100) y las de I²C son HID y
  las llevan `hid-usb` y `hid-i2c`, con las correcciones de [hid](hid.md), aro
  incluido.

## Lo que falta
- La rueda del aerógrafo. Bluetooth.
- En las modernas, las teclas salen solo si su descriptor las declara como
  botones.
- La batería solo del receptor y del mando; no se dan las luces de modo ni las
  pantallas OLED.

## Pruebas
Sin pruebas automáticas; no se ha probado con el aparato.
