---
id: comun-qualcomm-wifi
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/qualcomm-wifi
depende_de: [controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314, E-379]
zonas_protegidas: []
---

# comun-qualcomm-wifi

## Qué hace y qué promete
Lo que comparten los módulos de Wi-Fi de Qualcomm Atheros con firmware
([ath6kl](ctl-wifi-ath6kl.md), [ath10k](ctl-wifi-ath10k.md),
[ath11k](ctl-wifi-ath11k.md) y [ath12k](ctl-wifi-ath12k.md)):

- Cómo se sube el firmware: los contenedores `fw-N.bin`, `firmware-N.bin` y
  `board-2.bin`, el BMI de la ROM, MHI por PCIe y QMI sobre QRTR.
- Cómo se le habla: copy engines, HTC con sus créditos, HTT, WMI con sus TLV y
  los anillos SRNG.
- `mac.rs`: la familia `wifi` sobre un chip que se maneja por WMI (interfaces,
  canales, estaciones, claves, varios enlaces, escucha de radares); cada módulo
  pone solo su `Radio`.
- `monitor.rs`: qué tramas se piden para el monitor y cómo se recorre lo que el
  MAC devuelve en descriptores de enlace.
- `radio_srng.rs`: la radio completa de ath11k y ath12k; el módulo pone los
  datos del chip y su camino de datos.

Todo lo que llega del chip se comprueba antes de usarlo y toda espera tiene
plazo.

## Se toca libremente
Plazos, profundidad de colas y lo que se anota en el diario.

## No tocar sin revisar
No tiene zonas protegidas. Un cambio en `mac.rs`, `wmi.rs`, `htc.rs` o
`radio_srng.rs` mueve a varios módulos a la vez.

## Dónde tener más cuidado
- Las órdenes WMI van por posición: un campo de más o de menos en `wmi.rs` lo
  lee el firmware como otra cosa. Los 802.11be llevan campos que los 802.11ax
  no (`Generacion`).
- Cuando el chip entrega una trama sin cabecera de cifrado, hay que dar lo que
  la pila habría leído de ella: el número de paquete y el índice de la clave
  ([E-379](../errores/E-379.md)).
- Una interfaz de varios enlaces no tiene vdev hasta que la pila configura cada
  enlace; la estación es un par por enlace y una clave de pareja va a todos.
- `srng.rs`: quién mueve cada puntero cambia según el anillo sea de origen o
  de destino.
- `mhi.rs`: el tamaño y la dirección de cada segmento de la imagen se los lee la
  ROM directamente de la memoria del equipo.

## Pruebas
Ninguna. Sin compilar y sin probar en hardware. Los datos se cotejaron como
dice [I-097](../investigacion/externa/I-097.md).

## Lo que falta
- La imagen de memoria que el chip deja tras caerse (RDDM) no se recoge: un
  módulo no tiene dónde guardarla. Al caer se anotan los registros del arranque
  y el estado de los anillos, y se vuelve a arrancar.
- `mac.rs` no anuncia el cambio de canal (contesta que no está soportado; la
  pila quita el punto y lo pone en el canal nuevo), no pone umbrales de RTS y
  fragmentación, no hace TWT ni despierta al equipo por la red.
