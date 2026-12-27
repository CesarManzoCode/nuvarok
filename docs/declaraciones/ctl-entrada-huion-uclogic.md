---
id: ctl-entrada-huion-uclogic
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/huion-uclogic
depende_de: [biblioteca, controlador, tactil]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-huion-uclogic

Módulo de la familia `entrada` ([entrada](entrada.md)): tabletas Huion, Gaomon, XP-Pen, UC-Logic, UGTizer, Trust y Parblo que no se describen bien. Investigación: [I-120](../investigacion/externa/I-120.md).

## Qué hace y qué promete
- Pide las medidas en los descriptores de texto (protocolos 1, 2 y UGEE v2, con
  su saludo) y lee lápiz, inclinación, goma, teclas, aro, tira y diales.
- El lápiz del protocolo 2 no avisa que se va: se da por ido a los 100 ms.

## Lo que falta
- Las UC-Logic antiguas que necesitan otro descriptor (PF1209, WP4030U, WP5540U,
  WP8060U, WP1062, TWHL850) quedan a cargo de `hid-usb`.
- Teclas de las G5 y EX07S; el dial con ratón de las Deco Pro MW y SW; la
  batería de las inalámbricas.

## Pruebas
Sin pruebas automáticas; no se ha probado con el aparato.
