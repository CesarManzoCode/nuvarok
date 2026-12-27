---
id: ctl-red-usb-asix
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/usb-asix
depende_de: [red-usb, controlador]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-red-usb-asix

## Qué hace y qué promete
AX88172, 178, 772/A/B/C (`ax88.rs`) y 178A, 179, 179A/B (`ax179.rs`), con las
marcas que los montan. Pone la configuración de fabricante (1).

## Se toca libremente
Las secuencias de cada familia, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- La familia 772 se distingue por la revisión: A y B se encienden distinto.

## Pruebas
Ninguna automática; nada probado en hardware. Fuentes en
[I-105](../investigacion/externa/I-105.md).

### Lo que falta
- VLAN en el chip: `NoSoportado`.
- AX88172 sin despertar. AX179 hasta 4088 de MTU.
- AX88179A/B van por la interfaz de fabricante del 179; no se usan sus
  órdenes nuevas.
