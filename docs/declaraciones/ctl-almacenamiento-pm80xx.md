---
id: ctl-almacenamiento-pm80xx
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/pm80xx
depende_de: [controlador, hba, scsi, ata]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-pm80xx

## Qué hace y qué promete
HBA PMC-Sierra y Microchip 8001 (SPC) y 8006 a 8077 (SPCv), y los Adaptec y
ATTO con esos chips: reinicio suave, colas MPI con un vector, dirección SAS de
la memoria no volátil, arranque de phys, expansores por SMP, registro de
aparatos, discos SAS (SSP) y SATA (con traducción SCSI a ATA, NCQ y TRIM),
SMART por ATA PASS-THROUGH, recuperación de errores NCQ, abortar, reiniciar
unidad (LUN reset o reinicio del phy) y controlador, firmware caído, altas y
bajas, vaciado de caché, suspender, reanudar y apagado.

## Se toca libremente
Textos, plazos de la exploración y la descripción.

## No tocar sin revisar
`mpi.rs` (tablas y colas), `reinicio.rs` (las dos secuencias) y los mensajes
de `adaptador.rs` y `sas.rs`: cada desplazamiento es del firmware.

## Dónde tener más cuidado
Una orden SATA sin cola no puede convivir con otras en el mismo disco; de eso
se ocupa `lanzar`. El reinicio de los SPC escribe en la ventana del BAR 4.

## Pruebas
No tiene pruebas propias ni se ha compilado ni probado contra el hardware. Los
datos del hardware están cotejados con las fuentes que anota I-101.

## Lo que falta
- ATAPI (ópticas y cintas SATA) y multiplicadores de puertos.
- CDB de más de 16 bytes.
- Cifrado, protección de datos (DIF) y configuración térmica y de tiempos del
  protocolo de los SPCv; ajustes de phy (SPASTI, perfiles) de la memoria no
  volátil.
- Más de una cola y un vector.
- Descargar firmware y volcar su registro de sucesos.
- UNMAP de SCSI en discos SATA: el descarte va por WRITE SAME con UNMAP.
- Dirección SAS en los 8001 que no son de Adaptec ni ATTO: se usa la genérica.
- Los phys de un puerto ancho que cae se vuelven a registrar.
- En los SPC las respuestas miden 64 bytes: el sentido SAS llega recortado.
