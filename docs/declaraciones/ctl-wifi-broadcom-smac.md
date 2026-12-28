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
Las Wi-Fi de Broadcom con el MAC gobernado por el equipo, en los buses SB y AI,
con estas capas físicas:

| Capa | Radio | Chips |
| --- | --- | --- |
| **G**, revisiones 1, 2 y 6 a 9 | 2050 | BCM4306, 4311 b/g, 4318, 4320 y parientes |
| **N**, revisiones 3 a 6 | 2056 | BCM43224, 43225; BCM4322 y 43222 de esas revisiones |
| **LCN**, revisión 1 | 2064 | BCM4313 |

Reparto `Equipo`, solo 2,4 GHz y canales de 20 MHz, un canal y una interfaz
(estación o punto de acceso, y aparte monitor).

El microcódigo y los valores de arranque salen de `brcm/bcm43xx-0.fw` y
`bcm43xx_hdr-0.fw` (vienen en linux-firmware; núcleos 802.11 de revisión 17 y 23
con capa N y 24 con LCN) o, en los demás, de los archivos `b43/`. Si falta, dice
cuál.

Arranca el núcleo, sintoniza, envía y recibe por DMA (puertos si el DMA falla);
tasas con respaldo, RTS, colas EDCA, 802.11n con A-MPDU en las capas N y LCN,
claves CCMP y WEP en el chip (TKIP lo hace el servicio), baliza y TIM del punto
de acceso, cambio de canal anunciado, filtro y monitor, tecla de radio, reinicio
tras fallos, suspender y reanudar y desconexión en caliente.

- Capa G: calibra (oscilador, señal) y regula la potencia por software.
- Capa LCN: calibra envío y recepción y regula la potencia con el detector o por
  temperatura.
- Capa N: potencia fija (índice 40 de la tabla de ganancias), sin
  calibraciones.

Las demás capas se reconocen y terminan con «no está soportado» diciendo cuál
llevan.

## Se toca libremente
La lista de identificadores, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- Las secuencias y tablas de `fisica/` y de `arranque.rs` son datos del hardware
  ([I-127](../investigacion/externa/I-127.md)): el orden importa y no se
  «ordena».
- `fisica/lcn/tablas.rs` y `fisica/n/tablas.rs` no se editan a mano: los escribe
  `extraer-tablas.py` desde los archivos de brcmsmac.
- Todo acceso a la radio o a la tabla OFDM va con la MAC detenida donde ya lo
  está; `D11::detener` cuenta las veces y cada una se suelta.
- Los motores DMA se detienen antes de soltar su memoria; después de crearlos,
  el arranque no puede fallar.
- Longitudes, estados de envío y SPROM los da el chip: se comprueban.

## Procedencia de las tablas
- G: datos del hardware tal como los usa `b43` (GPL: solo los números).
- LCN y radio 2064 (`fisica/lcn/tablas.rs`): `phytbl_lcn.c`, `phy_lcn.c` y
  `phy_cmn.c` de brcmsmac (licencia ISC, Copyright (c) 2010 Broadcom
  Corporation).
- N y radio 2056 (`fisica/n/tablas.rs`): `phytbl_n.c` y `phy_n.c` de brcmsmac
  (la misma licencia). Las ganancias de recepción de `fisica/n/ajustes.rs` son
  de `phy_n.c`.
- El código es propio; brcmsmac se publica dentro del árbol de Linux con su
  licencia ISC.

## Pruebas
Sin pruebas en hardware y sin compilar. El firmware `b43/` no viene en
linux-firmware: hay que extraerlo del controlador de Broadcom (`b43-fwcutter`) y
dejarlo en `/usr/lib/firmware/b43`.

## Lo que falta
Con estas capas, `iniciar` contesta que no está soportado:
- **N** de revisiones 1 y 2 con la radio 2055 (BCM4321) y 7 en adelante.
- **LP** (BCM4312, 4315), **HT** (BCM4331), **A** y **B** (BCM4301, 4303).
- **LCN** de revisiones 0 y 2.

De la capa N:
- Control de potencia por hardware y potencia por tasa según la SPROM y el país:
  se envía con la potencia fija; elegirla contesta que no.
- Calibraciones de I/Q de envío y recepción, de portadora y del medidor de
  señal: peor calidad de modulación y señal recibida menos precisa.
- Cambiar de reloj el chip para esquivar espurios (canales 5 a 8, 13 y 14) y los
  arreglos de ruido en esos canales.
- La secuencia completa para placas con una sola cadena de recepción.
- 5 GHz y canales de 40 MHz.

De la capa LCN:
- Las calibraciones por programa y 5 GHz.

De la capa G:
- Control de potencia por hardware (se usa el de software).
- Mitigación de interferencias (queda apagada).
- Medida de ruido: las tramas llegan sin ella.
- Elegir la antena de envío (va automática).

De todas:
- Ahorro de energía del chip: queda despierto; `ahorro` contesta que no.
- Dos canales o dos interfaces a la vez, envío fuera de canal y buscar en el
  aparato (el servicio busca cambiando de canal).
- Fragmentar al enviar: `fijar_umbrales` contesta que no.
- Claves TKIP y de integridad en el chip: las hace el servicio.
- Tarjetas PCMCIA y los núcleos por SDIO.
