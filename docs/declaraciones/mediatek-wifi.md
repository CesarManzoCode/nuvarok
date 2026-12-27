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
por el controlador. Toda espera tiene plazo y lo que llega del aparato se
comprueba.

## Se toca libremente
Tablas y ayudas que no cambian lo que se le escribe al chip.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- `anillos.rs`: los índices los mueve el chip.
- `mcu.rs`: secuencias, semáforo del parche y formato de las imágenes; lo usan
  varias generaciones.
- `connac.rs`: el descriptor de envío lo comparten chips de la generación 2.

## Pruebas
Sin pruebas. Ni compilado ni probado en hardware.

## Lo que falta
- El formato de órdenes y descriptores de la generación 1 y de la 3.
