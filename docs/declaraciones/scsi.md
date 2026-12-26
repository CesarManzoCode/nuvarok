---
id: scsi
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/scsi
depende_de: [controlador, ata]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# scsi

Arma órdenes SCSI, lee lo que contestan y traduce sus errores, para todo controlador
que las lleve: USB, UAS, RAID, SAS, UFS, ATAPI, cintas. No toca ningún aparato.
Investigación: [I-070](../investigacion/externa/I-070.md).

## Qué hace y qué promete
| Módulo | Qué tiene |
|---|---|
| `cdb` | órdenes de todo aparato (SPC), de discos (SBC) y ATA por dentro (SAT) |
| `mmc`, `ssc` | ópticas y cintas, con sus respuestas |
| `datos` | INQUIRY, VPD, capacidad, modo, registros, LUN, lista de descarte |
| `sentido` | `Sentido::leer` (fijo o por descriptores), su `ClaseFallo` y su texto |
| `unidad` | lo que usa un controlador completo |

`UnidadScsi` hace casi todo el trabajo de un controlador:
1. El controlador implementa `Ejecutor`: una orden con sus datos, esperando.
2. `UnidadScsi::descubrir` identifica la unidad y da su `InfoUnidad`; `None` si no hay
   nada en ese LUN. `Rarezas` dice qué no pedirle.
3. `traducir(que)` da el `Comando` de una orden del servicio (CDB, sentido, plazo);
   `None` si no hay nada que mandar.
4. `interpretar(que, resultado, largo, intento)` da la `Accion`: terminar bien o mal, o
   repetir.
5. `medio_cambio` y `revisar_medio` para las de medio removible; `salud` para SMART.

## Se toca libremente
Agregar órdenes y códigos de sentido, con su fuente en I-070.

## No tocar sin revisar
Que las lecturas `be16`… den 0 con una respuesta corta: los llamadores cuentan con eso.

## Dónde tener más cuidado
- Hay aparatos que contestan su INQUIRY a cualquier página VPD: `cuerpo_vpd` lo comprueba.
- ATA PASS-THROUGH (12) comparte código con BLANK: a una óptica no se le manda.

### Lo que falta
- Reservas, zonas (ZBC) y protección de extremo a extremo no tienen función propia: van
  por orden cruda.
- De ópticas y cintas solo se arma y se lee cada orden; grabar un disco o manejar una
  cinta de principio a fin es de quien las use.

## Pruebas
Ninguna propia. Sin compilar ni probar (2026-12-25).
