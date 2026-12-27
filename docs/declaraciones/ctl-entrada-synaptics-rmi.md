---
id: ctl-entrada-synaptics-rmi
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/synaptics-rmi
depende_de: [biblioteca, controlador, tactil, hid, ps2]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-synaptics-rmi

Módulo de la familia `entrada` ([entrada](entrada.md)): Synaptics RMI4 por I²C, SMBus y HID sobre USB. Investigación: [I-120](../investigacion/externa/I-120.md).

## Qué hace y qué promete
- Tabla de funciones (PDT): F01, F11, F12, F30, F3A y la palanca por F03.

## Lo que falta
- Por SMBus no llega ningún aparato (ver `ctl-entrada-elan-i2c`).
- No actualiza firmware (F34) ni usa F54.

## Pruebas
Sin pruebas automáticas; no se ha probado con el aparato.
