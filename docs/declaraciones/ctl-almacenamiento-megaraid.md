---
id: ctl-almacenamiento-megaraid
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/megaraid
depende_de: [controlador, biblioteca, scsi, lsi]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores/almacenamiento/megaraid/src/chip.rs
    huella: ""
    motivo: "Cómo se lleva al firmware a LISTO y cómo se le entrega una trama, distinto en cada generación."
---

# ctl-almacenamiento-megaraid

Módulo de las RAID MegaRAID: MFI (SAS1078, SAS2108, «skinny» SAS2008) y Fusion (SAS2208 a
Aero/Sea). Lo común es de [lsi](lsi.md).
Investigación: [I-100](../investigacion/externa/I-100.md) y, para la vía rápida,
[I-129](../investigacion/externa/I-129.md).

## Qué hace y qué promete
- Estados del firmware hasta LISTO, IOC INIT en las Fusion, tramas MFI y peticiones
  Fusion, órdenes directas (DCMD).
- Volúmenes (hasta 64, o 256 si el firmware los admite) y los discos que el firmware expone, por SCSI; sucesos de cambio;
  abortar; en las Fusion, reiniciar unidad y destino de los discos sueltos; fallo del
  firmware, reinicio en las Fusion, suspender con vaciado y reanudar.

- Vía rápida (`mapa.rs`), solo en las Fusion: con el mapa de RAID del firmware, una lectura
  o escritura que cabe en un disco va derecho a él, sin que el firmware la calcule. Vale
  para RAID 0, 1, 10, 5, 6 y sus grupos iguales, según lo que cada volumen permite, y para los
  discos sueltos. Lo demás va por el firmware, con su candado de región.
- En un espejo en buen estado se lee de la copia más cercana o menos ocupada. En las Ventura y
  posteriores se escriben las dos copias a la vez (hasta 32 KiB) y la orden termina cuando
  contestan ambas; si una falla, falla la orden.
- El firmware avisa cuando cambia el mapa. Si contesta que la configuración cambió, el mapa
  se deja de usar hasta que llega el nuevo y la orden se repite por el firmware.

## Se toca libremente
Textos, plazos e identificadores (con su fuente).

## No tocar sin revisar
`chip.rs`.

## Dónde tener más cuidado
El mapa lo escribe el firmware y no se cree sin comprobar: un cálculo malo escribiría en otro
lugar del disco. Todo índice y toda cuenta se comprueba, y ante la duda la orden va por el
firmware. Sin mapa, los volúmenes se leen y escriben sin candado de región.

## Pruebas
Sin compilar ni probar (2026-12-28).

### Lo que falta
- La vía rápida de los volúmenes está escrita y apagada (`LUGAR_PROPIO` en `adaptador.rs`):
  todo volumen va por el firmware hasta comprobar en una tarjeta real el lugar que calcula
  `mapa.rs`. La de los discos sueltos está puesta, porque no calcula lugar.
- Vía rápida: los volúmenes con grupos de distinto número de discos, los que llevan
  protección PI, las escrituras de más de una franja en RAID 5 y 6 si el volumen no lo permite
  y las órdenes de más de 16 KiB a un NVMe van por el firmware. No se detectan lecturas
  seguidas para dejárselas a su lectura adelantada, ni se reparte la cuenta de la paridad en
  las Aero.
- Tareas sobre un volumen, o sobre un disco que el firmware no nombra: `NoSoportado`.
- En las MFI solo se aborta: reiniciar un disco y reiniciar el chip en falla dan
  `NoSoportado`.
- Las Aero/Sea en modo no seguro (10e0, 10e3, 10e4, 10e7) no se toman.
- Una orden que acaba bien no informa de lo transferido de menos.
- La clase de cada suceso se anota como informativa y el transporte de un disco suelto
  queda «Desconocido».
- CDB de más de 16 bytes: `NoSoportado`.
- No se crean, borran ni reconstruyen volúmenes: eso se hace en la BIOS de la placa.
