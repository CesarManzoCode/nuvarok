---
id: ctl-entrada-hid-i2c
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/hid-i2c
depende_de: [biblioteca, controlador, hid]
decisiones: [D-011, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-entrada-hid-i2c

Módulo de la familia `entrada`: HID sobre I²C 1.0 (`PNP0C50`, `ACPI0C50`,
`hid-over-i2c`), los paneles, pantallas, teclados y lápices de portátiles. El
aparato lo publica [buses](buses.md); lo usa [entrada](entrada.md).
Investigación: [I-082](../investigacion/externa/I-082.md).

## Qué hace y qué promete
- El transporte está en `hid::i2c` ([hid](hid.md)), que comparte con el concentrador de sensores.
- El registro del descriptor sale del `_DSM` (o `hid-descr-addr`); comprueba el
  descriptor de 30 bytes (versión 1.00), enciende, reinicia y lee el descriptor
  de informes.
- Interrupción por nivel (GpioInt o línea): tras 16 fallos seguidos la calla,
  reinicia y vuelve a armarla.
- Rarezas por fabricante y producto: sin aviso de reinicio, interrupción falsa,
  reinicio al despertar, largo imposible, sin encendido tras reinicio, no
  dormir, lento al despertar, encender otra vez.
- Suspender lo duerme y lo pasa a D3 salvo que deba despertar; reanudar vuelve a
  D0, lo enciende y, si hace falta, lo reinicia.

## Lo que falta
Las correcciones por máquina (tabla DMI) de descriptores mal hechos.

## Pruebas
Sin pruebas automáticas.
