---
id: lsi
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/lsi
depende_de: [controlador, biblioteca, scsi]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores-comun/lsi/src/hba.rs#propia
    huella: ""
    motivo: "Una orden propia que no contesta se recupera antes de volver: su búfer no se reutiliza mientras el aparato pueda escribirlo."
  - ruta: usuario/controladores-comun/lsi/src/hba.rs#tras_reinicio
    huella: ""
    motivo: "Tras un reinicio entero las fichas en curso se perdieron: se concluye lo que alcanzó a terminar, se repite el resto con las asas nuevas y no se repite la orden que causó el reinicio."
---

# lsi

Lo común de las controladoras SAS y RAID de Broadcom/LSI, que hablan SCSI con sus discos.
Lo usan [mpt](ctl-almacenamiento-mpt.md), [mpt-sas](ctl-almacenamiento-mpt-sas.md),
[mpi3](ctl-almacenamiento-mpi3.md) y [megaraid](ctl-almacenamiento-megaraid.md).
Investigación: [I-100](../investigacion/externa/I-100.md).

## Qué hace y qué promete
- `Adaptador`: lo que pone cada módulo (mandar, recoger, tareas, listar destinos,
  reiniciar, detener, reanudar).
- `hba::Hba`: el trait de almacenamiento entero sobre un `Adaptador`: una unidad por
  destino y LUN, reintentos, discos que llegan y se van, salud (SMART por SAT en los
  SATA), órdenes crudas, ahorro, suspender y reanudar.
- Una orden que no contesta sube de escalón: abortarla, reiniciar la unidad, reiniciar el
  destino y reiniciar la controladora.
- La ficha 0 es de las órdenes propias; se usan 256 como mucho.
- `mpi`: listas de tramos MPI e IEEE y el final de una orden en términos SCSI.
  `timbre`: el saludo por el registro de timbre. `memoria`: campos y tramos.

## Se toca libremente
Plazos, número de repeticiones y textos.

## No tocar sin revisar
Las dos zonas protegidas.

## Dónde tener más cuidado
`olvidar` solo se llama cuando no queda ninguna unidad ni orden en esa asa.

## Pruebas
Sin compilar ni probar (2026-12-26).

### Lo que falta
- Las órdenes propias (reconocer, salud, vaciar) se esperan donde se mandan: mientras
  tanto no se entregan otras terminadas.
- El ahorro de un volumen, un NVMe o algo que no es un disco contesta `NoSoportado`.
