---
id: mediatek-wifi
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/mediatek-wifi
depende_de: [controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: []
zonas_protegidas: []
---

# mediatek-wifi

## Qué hace y qué promete
Lo común de los módulos de Wi-Fi de MediaTek: acceso a registros, anillos DMA,
PCIe, USB del fabricante, mensajes del MCU y carga de firmware, descriptores de
envío y recepción, tablas de canales, tasas, tramas 802.11 y la búsqueda hecha
por el controlador; el buzón SDIO, el tope de potencia del país, cuándo un canal
pide vigilar radares y el temporizador de los plazos cortos. Toda espera tiene
plazo y lo que llega del aparato se comprueba.

## Se toca libremente
Tablas y ayudas que no cambian lo que se le escribe al chip.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- `anillos.rs`: los índices los mueve el chip.
- `mcu.rs`: secuencias, semáforo del parche y formato de las imágenes; lo usan
  varias generaciones.
- `connac.rs` y `connac3.rs`: los descriptores de las generaciones 2 y 3, que
  comparten varios módulos; el MT7996 ajusta el de la 3 en el suyo.

## Pruebas
Sin pruebas. Ni compilado ni probado en hardware.

## Lo que falta
- El formato de órdenes y descriptores de la generación 1: lo lleva su único
  usuario, `ctl-wifi-mt7915`.
