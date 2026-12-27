---
id: ctl-almacenamiento-aacraid
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/aacraid
depende_de: [controlador, hba, scsi]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-aacraid

## Qué hace y qué promete
Adaptec (luego PMC y Microchip) series 2 a 8 y los Dell PERC 2 y 3 con su
firmware: arranque y negociación (comunicación clásica y de tipos 1 a 3), colas
de FIB, SGL, volúmenes y discos físicos, avisos del firmware, órdenes crudas y
SMART, reinicio, firmware caído, vaciado de caché, suspender y reanudar.

## Se toca libremente
Textos y la tabla de nombres de tarjetas.

## No tocar sin revisar
`fib.rs` (formatos) y `chip.rs` (registros y reinicio de cada familia).

## Dónde tener más cuidado
El formato de la FIB depende de la interfaz negociada; una mezcla rompe la
comunicación sin aviso.

## Pruebas
No tiene pruebas propias ni se ha compilado ni probado contra el hardware. Los
datos del hardware están cotejados con las fuentes que anota I-101.

## Lo que falta
- Las variantes StrongARM (1011:0046) y «nark» (9005:0288).
- La comunicación de tipo 4 (sincrónica).
- Abortar una orden suelta y reiniciar un volumen.
- Incorporar configuraciones ajenas.
- Poner la hora del anfitrión al firmware.
- Más de un vector MSI-X.
