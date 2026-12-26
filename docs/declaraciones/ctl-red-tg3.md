---
id: ctl-red-tg3
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/tg3
depende_de: [controlador, comun-broadcom]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-red-tg3

## Qué hace y qué promete
Ethernet Broadcom NetXtreme y NetLink (BCM5700 a BCM57766, BCM5717 a 5720,
BCM5762) y sus variantes de SysKonnect, Altima y Apple. Reconoce el chip por su
revisión, saluda al firmware de arranque, comparte el PHY con la gestión (APE),
lee la MAC (NVRAM o memoria del chip), maneja PHY de cobre, SerDes por MII y
fibra TBI, MSI-X, MSI o línea, hasta 4 colas de recepción con reparto (57765 en
adelante), sumas, TSO, VLAN, filtros, tramas grandes donde el chip las admite,
contadores, despertar con paquete mágico (cobre), detección de envío colgado,
suspender, reanudar y desconexión. Firmware: `tigon/tg3.bin` (solo 5701 A0).
Hardware cotejado: I-079.

## Se toca libremente
`main.rs` (unión con la familia `red`).

## No tocar sin revisar
El orden de `chip.rs` (reinicio y puesta a punto): cada paso depende del
anterior y los rodeos por revisión no se ven al probar en un solo chip.

## Dónde tener más cuidado
`regs.rs` e `ident.rs`: datos de hardware. Un solo hilo; nunca se probó con
hardware real.

## Lo que falta
- Una sola cola de envío.
- Fijar 1000 Mbit/s en cobre: `NoSoportado` (se negocia).
- Despertar al aparecer el enlace, y despertar por SerDes o fibra: `NoSoportado`.
- TSO en los chips anteriores a 5755 (piden firmware) y en el 5719 A0: no se
  anuncia la segmentación.
- Energy Efficient Ethernet y su firmware del 57766: no se activa.
- Escribir la NVRAM y ajustar la moderación de interrupciones: no hay.

## Pruebas
No tiene.
