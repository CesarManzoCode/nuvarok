---
id: ctl-wifi-broadcom-smac
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/broadcom-smac
depende_de: [broadcom-bus, controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-wifi-broadcom-smac

## Qué hace y qué promete
Reconoce las Wi-Fi de Broadcom con la radio gobernada por el equipo (BCM4313,
43224, 43225 y las antiguas de fase G, N y LP): chip, revisión del núcleo
802.11, capa física, radio, dirección grabada y qué firmware le falta. **No las
hace funcionar**: termina con «no está soportado» y todo lo anterior en el
texto.

## Se toca libremente
La lista de identificadores, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
La sonda enciende el núcleo 802.11 y lo vuelve a apagar: no debe quedar
encendido sin nadie que lo maneje.

## Pruebas
Sin pruebas en hardware.

## Lo que falta
- La puesta en marcha de la capa física y de la radio (G, N, LP, LCN), con sus
  tablas.
- El MAC: microcódigo, DMA, interrupciones, envío y recepción, claves, tasas,
  punto de acceso, monitor, suspender y reanudar.
- Encender el cristal de las tarjetas PCI antiguas.
- La dirección de las tarjetas SB y de SPROM anterior a la revisión 8.
