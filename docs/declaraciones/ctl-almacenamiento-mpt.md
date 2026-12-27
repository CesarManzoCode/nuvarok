---
id: ctl-almacenamiento-mpt
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/mpt
depende_de: [controlador, biblioteca, scsi, lsi]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores/almacenamiento/mpt/src/chip.rs
    huella: ""
    motivo: "Orden de reinicio, IOC INIT y entrega de colas: la memoria se da al firmware solo cuando no escribe en la anterior."
---

# ctl-almacenamiento-mpt

Módulo de las controladoras Fusion-MPT 1: SCSI paralelo 53C1030/1035 y SAS 1064, 1066,
1068 y 1078 en modo de adaptador, con o sin RAID integrado. Lo común es de
[lsi](lsi.md). Investigación: [I-100](../investigacion/externa/I-100.md).

## Qué hace y qué promete
- Saludo por timbre, IOC INIT, colas de respuesta, listas MPI de 64 bits con cadenas.
- Discos SAS y SATA (también tras expansores, que recorre el firmware), volúmenes RAID y
  destinos SCSI paralelos (se sondean con INQUIRY).
- Sucesos que hacen volver a mirar los discos; abortar, reiniciar unidad y destino;
  fallo del firmware con su código; reinicio, suspender y reanudar.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
`chip.rs`.

## Dónde tener más cuidado
La trama no pasa de 1020 bytes: el desplazamiento a la cadena es un byte en palabras.

## Pruebas
Sin compilar ni probar (2026-12-26).

### Lo que falta
- Una placa cuyo firmware lo carga el equipo no se puede reiniciar del todo:
  `NoSoportado`.
- No se comprueba que la tabla MSI-X sobreviva al reinicio de diagnóstico.
- CDB de más de 16 bytes: `NoSoportado`.
- Puertos de canal de fibra o iSCSI de esta familia: `NoSoportado`.
