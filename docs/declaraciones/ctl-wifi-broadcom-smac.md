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
| **LP**, revisiones 0 y 1 | 2062 | BCM4312 (14e4:4315) |
| **N**, revisiones 1 y 2 | 2055 | BCM4321 |
| **N**, revisiones 3 a 6 | 2056 | BCM43224, 43225; BCM4322 y 43222 de esas revisiones |
| **LCN**, revisión 1 | 2064 | BCM4313 |
| **HT**, revisión 1 | 2059 | BCM4331 (tres cadenas; se envía con dos flujos como mucho) |

Reparto `Equipo`, solo 2,4 GHz y canales de 20 MHz, un canal y una interfaz
(estación o punto de acceso, y aparte monitor).

El microcódigo y los valores de arranque salen de `brcm/bcm43xx-0.fw` y
`bcm43xx_hdr-0.fw` (vienen en linux-firmware; núcleos 802.11 de revisión 17 y 23
con capa N y 24 con LCN) o, en los demás, de los archivos `b43/`. Si falta, dice
cuál.

Arranca el núcleo, sintoniza, envía y recibe por DMA (puertos si el DMA falla);
tasas con respaldo, RTS, colas EDCA, 802.11n con A-MPDU en las capas N, LCN y HT,
claves CCMP y WEP en el chip (TKIP lo hace el servicio), baliza y TIM del punto
de acceso, cambio de canal anunciado, filtro y monitor, tecla de radio, reinicio
tras fallos, suspender y reanudar y desconexión en caliente.

- Capa G: calibra (oscilador, señal), regula la potencia por software y mide
  el ruido de fondo. En las capas G y LP la antena de envío se puede elegir.
- Capa LP: calibra los filtros de la radio y la compensación I/Q en recepción;
  potencia fija.
- Capa LCN: calibra envío y recepción y regula la potencia con el detector o por
  temperatura.
- Capa HT: calibra la resistencia y los filtros de la radio y deja la potencia
  al control del chip con los coeficientes por cadena de la SPROM.
- Capa N: potencia fija (índice 40 de la tabla de ganancias; 91 en las
  revisiones 1 y 2), sin calibraciones.

Las demás capas se reconocen y terminan con «no está soportado» diciendo cuál
llevan.

La BCM4331 necesita además, en `broadcom-bus`, soltar las líneas del
amplificador de fuera mientras se lee la SPROM (comparten patillas) y, en
`placa.rs`, dejarlas puestas para transmitir; y va con una sola cola de envío.

## Se toca libremente
La lista de identificadores, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- Las secuencias y tablas de `fisica/` y de `arranque.rs` son datos del hardware
  ([I-127](../investigacion/externa/I-127.md)): el orden importa y no se
  «ordena».
- Los `tablas.rs` de `fisica/{lcn,n,lp,ht}/` no se editan a mano: los escribe
  `extraer-tablas.py` desde los archivos de brcmsmac (las LCN y N) y de b43 (las
  LP y HT).
- Todo acceso a la radio o a la tabla OFDM va con la MAC detenida donde ya lo
  está; `D11::detener` cuenta las veces y cada una se suelta.
- Los motores DMA se detienen antes de soltar su memoria; después de crearlos,
  el arranque no puede fallar.
- Longitudes, estados de envío y SPROM los da el chip: se comprueban.

## Procedencia de las tablas
- G: datos del hardware tal como los usa `b43` (GPL: solo los números).
- LP y radio 2062 (`fisica/lp/tablas.rs`): los números de `tables_lpphy.c` y
  `phy_lp.c` de b43 (GPL: solo los números); brcmsmac no trae esta capa. El
  orden de los pasos de `fisica/lp/` es el del aparato tal como lo documentan
  b43 y sus especificaciones de ingeniería inversa; el código es propio.
- HT y radio 2059 (`fisica/ht/tablas.rs`): los números de `tables_phy_ht.c` y
  `radio_2059.c` de b43 (GPL: solo los números); los registros y el orden de los
  pasos de `fisica/ht/` son los del aparato tal como los usa b43; el código es
  propio.
- LCN y radio 2064 (`fisica/lcn/tablas.rs`): `phytbl_lcn.c`, `phy_lcn.c` y
  `phy_cmn.c` de brcmsmac (licencia ISC, Copyright (c) 2010 Broadcom
  Corporation).
- N, radios 2055 y 2056 (`fisica/n/tablas.rs`): `phytbl_n.c` y `phy_n.c` de
  brcmsmac (la misma licencia). Las ganancias de recepción y las secuencias de
  `fisica/n/ajustes.rs` y `rev12.rs` son de `phy_n.c`.
- El código es propio; brcmsmac se publica dentro del árbol de Linux con su
  licencia ISC.

## Pruebas
Sin pruebas en hardware y sin compilar. El firmware `b43/` no viene en
linux-firmware: hay que extraerlo del controlador de Broadcom (`b43-fwcutter`) y
dejarlo en `/usr/lib/firmware/b43`.

## Lo que falta
Con estas capas, `iniciar` contesta que no está soportado:
- **N** de revisión 7 en adelante.
- **LP** de revisión 2 en adelante con la radio 2063 (BCM4325 y otros chips
  integrados por SDIO), **HT** de revisión 2 en adelante, **A** y **B**
  (BCM4301, 4303).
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

De la capa LP:
- Control de potencia por hardware y potencia por tasa: se envía con ganancias
  fijas; elegirla contesta que no.
- El repaso de las tablas que pide la revisión 0 cuando el control de potencia
  estaba encendido (no se enciende).
- Calibración de portadora y de I/Q en envío, y 5 GHz.

De la capa HT:
- Las calibraciones de I/Q y de portadora, y el arreglo de espurios (cambiar de
  reloj el chip).
- Potencia por tasa según la SPROM y el país: se limita la total.
- Tres flujos espaciales, 5 GHz y canales de 40 MHz.

De la capa LCN:
- Las calibraciones por programa y 5 GHz.

De la capa G:
- Control de potencia por hardware (se usa el de software). `b43` lo trae
  apagado de fábrica y sin probar.
- Mitigación de interferencias: `b43` tiene sus secuencias pero nunca las
  enciende, y no se conoce con qué criterio hacerlo.

De todas:
- Los chips integrados (BCM4328, 5354) con sus particularidades de energía.
- Ahorro de energía del chip: queda despierto; `ahorro` contesta que no. `b43`
  también lo fuerza despierto: falta una secuencia conocida para dormirlo y
  despertarlo a tiempo.
- Dos canales o dos interfaces a la vez, envío fuera de canal y buscar en el
  aparato (el servicio busca cambiando de canal).
- Fragmentar al enviar: `fijar_umbrales` contesta que no.
- Claves TKIP y de integridad en el chip: las hace el servicio.
- Tarjetas PCMCIA y los núcleos por SDIO.
