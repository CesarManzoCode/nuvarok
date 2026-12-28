---
id: ctl-wifi-ath5k
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/ath5k
depende_de: [atheros-hal, controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-wifi-ath5k

## Qué hace y qué promete
Las 802.11a/b/g de Atheros, de AR5210 a AR5414 y AR2413/AR2425, por PCI y PCIe.
Lee la EEPROM, escribe las tablas de cada MAC y radio, calibra (ruido, IQ,
ganancia), lleva ANI, potencia por canal y CTL. Estación, punto de acceso y
monitor; cifrado en el chip salvo AR5210; interruptor de radio; reinicio ante
cuelgue; suspender, reanudar y retiro. No necesita firmware.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- `src/tablas.rs` sale de `extraer-tablas.py` y `src/regs.rs` de
  `extraer-regs.py`; este falla si el código nombra un registro que la fuente no
  tiene.
- AR5210, AR5211 y AR5212 en adelante tienen descriptores y colas distintos.

## Pruebas
Ninguna automática y nada probado en hardware.

### Lo que falta
- Solo canales de 20 MHz: sin turbo, medio ni cuarto de ancho.
- Sin control de potencia por paquete ni detección de radares (`buscar_radar`
  contesta que no está soportado).
- Sin sueño del chip, reloj de 32 kHz, convivencia con Bluetooth ni LED, como el
  manejo de referencia.
- Las variantes dentro de un SoC.
