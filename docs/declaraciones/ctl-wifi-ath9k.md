---
id: ctl-wifi-ath9k
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/ath9k
depende_de: [atheros-hal, controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-wifi-ath9k

## Qué hace y qué promete
AR5416, AR9160, AR9280, AR9285, AR2427, AR9227, AR9287, AR9380, AR9485, AR9580,
AR9462 y QCA9565 por PCI y PCIe. Estación, punto de acceso y monitor; 802.11n
de 20 y 40 MHz con agregación; claves en el chip; detección de radares; potencia
y región; interruptor de radio; detección de cuelgues y reinicio; suspender,
reanudar y retiro en caliente. No necesita firmware.

## Se toca libremente
Capacidades declaradas, textos y plazos.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- La interrupción es de línea (INTx) y el chip la confirma entera.
- AR9003 y los anteriores reciben de forma distinta: dos colas del chip con el
  estado delante del buffer, o una cadena de descriptores.
- La lista de subsistemas sin diversidad de LNA son placas que reparten la
  antena con Bluetooth o tienen una sola.

## Pruebas
Ninguna automática y nada probado en hardware.

### Lo que falta
- Ahorro de la radio: no la duerme; el servicio lleva el ahorro del protocolo.
  El manejo de referencia también lo trae apagado (`ps_enable=0`).
- Fragmentar al enviar, varios enlaces y seguir solo un cambio de canal:
  contesta que no están soportados.
- Lo del chip que falta, en [atheros-hal](atheros-hal.md).
