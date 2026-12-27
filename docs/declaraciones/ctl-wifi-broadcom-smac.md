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
Las Wi-Fi de Broadcom con el MAC gobernado por el equipo cuya capa física es
**G** con la radio 2050 (BCM4306, BCM4311 b/g, BCM4318, BCM4320 y parientes;
bus SB, núcleo 802.11 de revisión 5 a 10 o 13, capa G de revisión 1, 2 o 6 a 9).
Reparto `Equipo`, solo 2,4 GHz, 802.11b/g, un canal y una interfaz (estación o
punto de acceso, y aparte monitor).

Arranca el núcleo con el microcódigo de `b43`, sintoniza, calibra (oscilador,
señal) y regula la potencia; envía y recibe por DMA (puertos si el DMA falla);
tasas con respaldo, RTS, colas EDCA, claves CCMP y WEP en el chip (TKIP lo hace
el servicio), baliza y TIM del punto de acceso, cambio de canal anunciado,
filtro y monitor, tecla de radio, reinicio tras fallos, suspender y reanudar y
desconexión en caliente. Si falta el firmware dice qué archivo.

Las demás capas (B, A, N, LP, LCN, HT) y los chips de bus AI se reconocen y
terminan con «no está soportado» diciendo cuál llevan.

## Se toca libremente
La lista de identificadores, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- Las secuencias y tablas de `fisica/` y de `arranque.rs` son datos del hardware
  ([I-127](../investigacion/externa/I-127.md)): el orden importa y no se
  «ordena».
- Todo acceso a la radio o a la tabla OFDM va con la MAC detenida donde ya lo
  está; `D11::detener` cuenta las veces y cada una se suelta.
- Los motores DMA se detienen antes de soltar su memoria; después de crearlos,
  el arranque no puede fallar.
- Longitudes, estados de envío y SPROM los da el chip: se comprueban.

## Pruebas
Sin pruebas en hardware y sin compilar. El firmware `b43/` no viene en
linux-firmware: hay que extraerlo del controlador de Broadcom (`b43-fwcutter`) y
dejarlo en `/usr/lib/firmware/b43`.

## Lo que falta
Con capa distinta de la G, `iniciar` contesta que no está soportado:
- Capa **N** (BCM4321, 4322, 43222, 43224, 43225), **LP** (BCM4312, 4315),
  **LCN** (BCM4313), **HT** (BCM4331), **A** y **B** (BCM4301, 4303), con sus
  radios, tablas y calibraciones.
- Chips de bus AI (los de `brcmsmac` y los nuevos) y su firmware `brcm/`.
- 802.11n y agregación: la capa G no los tiene; `agregacion` contesta que no.

De la capa G:
- Control de potencia por hardware (se usa el de software).
- Mitigación de interferencias (queda apagada).
- Medida de ruido: las tramas llegan sin ella.
- Elegir la antena de envío (va automática).
- Ahorro de energía del chip: queda despierto; `ahorro` contesta que no.
- Dos canales o dos interfaces a la vez, envío fuera de canal y buscar en el
  aparato (el servicio busca cambiando de canal).
- Fragmentar al enviar: `fijar_umbrales` contesta que no.
- Claves TKIP y de integridad en el chip: las hace el servicio.
- Tarjetas PCMCIA y los núcleos por SDIO.
