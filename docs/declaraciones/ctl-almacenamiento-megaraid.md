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
Investigación: [I-100](../investigacion/externa/I-100.md).

## Qué hace y qué promete
- Estados del firmware hasta LISTO, IOC INIT en las Fusion, tramas MFI y peticiones
  Fusion, órdenes directas (DCMD).
- Volúmenes (hasta 64) y los discos que el firmware expone, por SCSI; sucesos de cambio;
  abortar; en las Fusion, reiniciar unidad y destino de los discos sueltos; fallo del
  firmware, reinicio en las Fusion, suspender con vaciado y reanudar.

## Se toca libremente
Textos, plazos e identificadores (con su fuente).

## No tocar sin revisar
`chip.rs`.

## Dónde tener más cuidado
Los volúmenes se leen y escriben sin candado de región, como la vía no rápida de otros
sistemas.

## Pruebas
Sin compilar ni probar (2026-12-26).

### Lo que falta
- Sin mapa de RAID ni vía rápida.
- Tareas sobre un volumen, o sobre un disco que el firmware no nombra: `NoSoportado`.
- En las MFI solo se aborta: reiniciar un disco y reiniciar el chip en falla dan
  `NoSoportado`.
- Las Aero/Sea en modo no seguro (10e0, 10e3, 10e4, 10e7) no se toman.
- Una orden que acaba bien no informa de lo transferido de menos.
- La clase de cada suceso se anota como informativa y el transporte de un disco suelto
  queda «Desconocido».
- CDB de más de 16 bytes: `NoSoportado`.
- No se crean, borran ni reconstruyen volúmenes: eso se hace en la BIOS de la placa.
