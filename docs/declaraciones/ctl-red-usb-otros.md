---
id: ctl-red-usb-otros
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/usb-otros
depende_de: [red-usb, controlador]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-red-usb-otros

## Qué hace y qué promete
Un archivo por familia: LAN95xx (`smsc95`), LAN75xx (`smsc75`), LAN78xx
(`lan78`), DM96xx (`davicom`), SR9700, SR9800, MCS7830 (`moschip`) y AQC111.
`smsc.rs` es lo común de los tres primeros.

## Se toca libremente
Cada familia por separado, contra su fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- AQC111 solo sabe del enlace por su punto de interrupción.
- En LAN78xx el MAC se para para cambiar velocidad o largo máximo.

## Pruebas
Ninguna automática; nada probado en hardware. Fuentes en
[I-105](../investigacion/externa/I-105.md).

### Lo que falta
- LAN95xx: sin TSO, VLAN, jumbo, suma de recepción ni despertar por enlace.
- LAN75xx: sin VLAN, suma de recepción, contadores ni despertar por enlace.
- LAN78xx: sin suma de recepción ni EEE; el 7801 no ajusta retardos RGMII ni su
  PHY externo más allá de MII; no habilita el aviso de enlace por interrupción
  (se consulta).
- DM96xx, SR9800, MCS7830: sin sumas; DM96xx y MCS7830 sin despertar.
- SR9700: con algún grupo pide todos.
- AQC111: velocidades solo anunciadas, no fijas; sin despertar por enlace.
