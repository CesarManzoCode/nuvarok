---
id: ctl-almacenamiento-mpt-sas
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/mpt-sas
depende_de: [controlador, biblioteca, scsi, lsi]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores/almacenamiento/mpt-sas/src/chip.rs
    huella: ""
    motivo: "Orden de reinicio, IOC INIT y colas: la memoria se da al firmware solo cuando no escribe en la anterior."
---

# ctl-almacenamiento-mpt-sas

Módulo de las SAS con MPI 2.0 (SAS2004 a 2308), 2.5 (SAS3004, 3008, 3108) y 2.6 (SAS34xx
a 39xx, tres modos), en modo IT o IR. Lo común es de [lsi](lsi.md).
Investigación: [I-100](../investigacion/externa/I-100.md).

## Qué hace y qué promete
- IOC INIT, cola de descriptores de respuesta, listas MPI (SAS 2) o IEEE (SAS 3 en
  adelante) con cadenas.
- Discos SAS y SATA (los expansores los recorre el firmware), volúmenes del RAID
  integrado (sus discos no se enseñan sueltos) y NVMe tras las de tres modos.
- Sucesos con acuse, asa devuelta al quitar un disco, abortar y reiniciar unidad y
  destino, código de falla, reinicio, suspender y reanudar.

## Se toca libremente
Textos, plazos y el número de órdenes.

## No tocar sin revisar
`chip.rs`.

## Dónde tener más cuidado
El desplazamiento de la cadena en la trama principal se escribe en unidades de 16 bytes
en MPI 2.5 y 2.6; coincide con lo que hacen otros sistemas solo si la trama y el segmento
miden lo mismo. Hay que confirmarlo en una controladora real.

## Pruebas
Sin compilar ni probar (2026-12-26).

### Lo que falta
- CDB de más de 32 bytes: `NoSoportado`.
- Los NVMe se limitan a 128 KiB por orden y van por SCSI, no por órdenes NVMe propias.
- Las colas usan un solo vector.
