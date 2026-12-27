---
id: ata
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/ata
depende_de: [controlador]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ata

Lo que contestan los aparatos ATA y cómo se arman sus órdenes, sin tocar ninguno. Lo
usan [ctl-almacenamiento-ahci](ctl-almacenamiento-ahci.md), [scsi](scsi.md) y
[disco](disco.md) (`disco::ata`). Investigación:
[I-026](../investigacion/externa/I-026.md), [I-070](../investigacion/externa/I-070.md).

## Qué hace y qué promete
- `interpretar` e `Identificacion`: IDENTIFY DEVICE; `mas::detalle`, lo que hace falta
  para ahorro, descarte y SMART; `mas::interpretar_paquete`, el de las ATAPI.
- `fis_registro` y las demás `fis_*`: el FIS de cada orden. Quien no usa FIS (IDE, USB)
  toma los `RegistrosAta`.
- `mas::lista_trim`: los rangos de un descarte.
- `smart`: los registros de cada suborden, el veredicto y `salud`, que junta atributos,
  umbrales y estadísticas. Las estadísticas, que son de la norma, valen más.

## Se toca libremente
Los nombres de los atributos SMART.

## No tocar sin revisar
`identificar.rs`: vino del servicio `disco` y es el camino del disco de César.

## Dónde tener más cuidado
El valor crudo de un atributo SMART lo define cada fabricante: solo se interpretan los
de uso común y el resto se muestra tal cual.

### Lo que falta
Contraseñas (Security), HPA y órdenes por zonas: solo por orden cruda.

## Pruebas
La sección «discos» de [inicio](inicio.md) compara `interpretar` con lo que lista el
servicio. Sin compilar ni probar lo nuevo (2026-12-25).
