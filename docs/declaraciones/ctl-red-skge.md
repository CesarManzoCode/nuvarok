---
id: ctl-red-skge
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/skge
depende_de: [controlador, biblioteca, ethernet-comun]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-red-skge

## Qué hace y qué promete
Módulo de los Marvell Yukon de primera generación (88E8001, 88E8003, 88E8010) y
las tarjetas SysKonnect, D-Link, 3Com, Linksys y CNet que los llevan: inicio, PHY,
anillos encadenados, sumas de envío, filtros, tramas grandes, contadores, cuelgue,
suspender, reanudar, despertar y retirada.
Fuentes de cada dato de hardware: I-080.

## Se toca libremente
Los textos del diario y los tamaños de los anillos (respetando el máximo del chip).

## No tocar sin revisar
No hay zonas protegidas.

## Dónde tener más cuidado
Cobre y fibra usan caminos de PHY distintos.

## Pruebas
No hay pruebas automáticas ni se ha probado con la tarjeta: lo escrito se cotejó
solo contra las fuentes de I-080 y no se ha compilado.

## Lo que falta
- Las SysKonnect Genesis (MAC XMAC, 1148:4300) contestan no soportado.
- En las tarjetas de dos puertos solo se maneja el primero.
- Sin suma de recepción (no se verificó la suma cruda del chip), sin VLAN por
  hardware, sin TSO.
- Interrupción de línea; no hay MSI ni ASPM (aparatos PCI).
