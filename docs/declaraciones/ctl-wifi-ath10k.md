---
id: ctl-wifi-ath10k
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/ath10k
depende_de: [controlador, biblioteca, comun-qualcomm-wifi]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314, E-379]
zonas_protegidas: []
---

# ctl-wifi-ath10k

## Qué hace y qué promete
Las Wi-Fi de ath10k. Por PCIe: QCA988x, QCA9887, QCA6174, QCA9377, QCA99x0,
QCA9984 y QCA9888. El QCA9377 además por SDIO (`0271:0701`) y por USB
(`13b1:0042`). Sube el firmware y el dato de la placa de `ath10k/`, busca,
asocia estaciones y ofrece un punto de acceso, pone claves, agrega, ahorra
energía, sigue la región, suspende y, si el firmware se cae, anota su volcado de
registros y lo vuelve a arrancar. Por PCIe también tiene modo monitor.

## Se toca libremente
Capacidades declaradas, plazos y profundidad de colas.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- `bus.rs` reparte entre PCIe (motores de copia y memoria del equipo) y los
  buses de mensajes (USB y SDIO, que no leen esa memoria). Todo lo que presta
  memoria al chip tiene que tener su camino sin ella.
- Por SDIO el firmware puede dar por enviado lo que se le escribe: entonces el
  camino de datos gasta créditos y los devuelve él.
- `htt.rs` (PCIe) y `htt_alta.rs` (USB y SDIO) entregan lo recibido de forma
  distinta: por USB y SDIO las repetidas las mira la pila.
- Los dialectos de WMI (TLV, 10.2 y 10.4) no comparten números ni estructuras.

## Pruebas
Ninguna. Sin compilar y sin probar en hardware. Los datos se cotejaron como
dice [I-097](../investigacion/externa/I-097.md).

## Lo que falta
- Detección de radares: estos chips mandan los pulsos al equipo para que los
  analice y eso no está escrito. Un punto de acceso no usa canales con radar.
- TDLS y despertar al equipo por la red.
- USB: linux-firmware no trae `firmware-usb-*.bin`, así que sin ese archivo el
  módulo dice cuál falta. Linux mismo da por incompleto su USB de ath10k.
- SDIO: sin juntar varios mensajes en una lectura y sin dejar dormir el buzón.
- Por USB y SDIO no hay modo monitor y las tramas de gestión van por el camino
  de datos.
- Los chips integrados en el SoC (WCN3990, QCA4019) no son de este módulo.
