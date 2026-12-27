---
id: ctl-almacenamiento-hpsa
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/hpsa
depende_de: [controlador, hba, scsi]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-hpsa

## Qué hace y qué promete
HPE Smart Array P2xx a P8xx (y los CISS que comparten su interfaz): arranque y
negociación con el firmware en modo simple o performant, descubrimiento de
volúmenes y discos físicos, camino directo ioaccel (lecturas y escrituras donde
el volumen lo admite), paso de órdenes crudas y SMART, abortar, reiniciar,
firmware colgado, vaciado de caché, suspender y reanudar.

## Se toca libremente
Textos de estado y descripción.

## No tocar sin revisar
`cfg.rs` (tabla de configuración y cambio de modo) y el armado de las órdenes en `adaptador.rs`.

## Dónde tener más cuidado
El camino directo: si el mapa del volumen no encaja, la orden va por el
firmware. Toda respuesta del controlador se valida antes de usar sus índices.

## Pruebas
No tiene pruebas propias ni se ha compilado ni probado contra el hardware. Los
datos del hardware están cotejados con las fuentes que anota I-101.

## Lo que falta
- Abortar por gestión de tarea (TMF) una orden suelta.
- Encadenar tramos: cada orden admite hasta 31.
- Escrituras por el camino directo en RAID con paridad o espejo: solo RAID 0 y
  discos físicos.
- El reinicio del controlador es el del aparato (PCI).
- Los sucesos se consultan, no se reciben por orden pendiente.
