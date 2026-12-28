---
id: disco-ata
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/disco-ata
depende_de: [biblioteca, controlador, ata, scsi]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# disco-ata

Biblioteca de los discos y lectoras ATA de los chips que no son AHCI. La usan
[ctl-almacenamiento-ide](ctl-almacenamiento-ide.md) y
[ctl-almacenamiento-sata-propia](ctl-almacenamiento-sata-propia.md). Investigación: I-103.

## Qué hace y qué promete
`Servidor<C: Chip>` es el controlador que ve el servicio `disco`: cada chip pone
solo cómo llega a sus puertos (`Chip`). Hace IDENTIFY, leer y escribir (28 y 48
bits, DMA o PIO, FUA), vaciar, TRIM, órdenes crudas ATA, salud por SMART,
ahorro (APM, reposo), ATAPI por SCSI, medios que cambian, reintentos, reinicio
del puerto, bajada de velocidad ante errores del enlace, desenchufe y
suspender/reanudar. `sff` es el juego de registros heredado; `sata`, el enlace
SATA por SStatus/SControl. Cada orden termina dentro de `encolar`. `Reparto` junta
varios `Servidor` que no comparten cables y presta cada uno a su hilo (`obrero`) mientras
hace una orden: uno ocupado no detiene a los otros. Lo usa el módulo IDE.

## Se toca libremente
Textos, plazos y reintentos.

## No tocar sin revisar
El orden de los registros en `Sff::orden` y la reposición del mismo disco por su serie.

## Dónde tener más cuidado
Los datos pasan por una memoria intermedia (`Datos::Bytes`): el DMA es de 32 bits.

### Lo que falta
- Los chips de [ctl-almacenamiento-sata-propia](ctl-almacenamiento-sata-propia.md) no usan
  `Reparto`: ahí una lectora ocupada sí detiene a los otros puertos.
- Una orden a la vez por `Servidor`: sin NCQ ni colas etiquetadas. Contesta
  `cola = 1`.
- Se sondea, y quien hace la orden queda esperando. Un canal IDE compatible duerme hasta su interrupción (`Sff::con_interrupcion`), con un tope corto por si se pierde.
- Sin PIO múltiple ni multiplicadores de puerto.

## Pruebas
Ninguna todavía. Sin compilar ni probar en hardware (2026-12-26).
