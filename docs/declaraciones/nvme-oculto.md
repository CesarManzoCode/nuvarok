---
id: nvme-oculto
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/nvme-oculto
depende_de: [biblioteca, controlador, nvme]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# nvme-oculto

Biblioteca de los NVMe que un chip de Intel esconde. La usan
[ctl-almacenamiento-intel-vmd](ctl-almacenamiento-intel-vmd.md) y, cuando se una,
el módulo AHCI. Investigación: I-103.

## Qué hace y qué promete
`Grupo` presenta varios NVMe de la biblioteca [nvme](nvme.md) como un solo
controlador; sus unidades llevan la marca `0x8000_0000` y el número de aparato.
`rst::abrir` halla y abre los NVMe que RST en modo «RAID» mete en el BAR 5 de la
AHCI, y se sondean.

## Se toca libremente
Textos.

## No tocar sin revisar
La numeración de las unidades: no puede chocar con la del chip que las contiene.

## Dónde tener más cuidado
El remapeo no tiene MSI ni reinicio PCI.

### Lo que falta
- El módulo AHCI todavía no llama a `rst::abrir`: hasta entonces esos NVMe no se
  ven. Tiene que sumar el `Grupo` a sus unidades, pasarle órdenes de las suyas
  (`Grupo::es_suya`), dar otra manija de su aparato y su dominio como `Dma`.
- Volúmenes RAID de RST (metadatos IMSM): propuesta, un lector del formato en
  [raid](raid.md) que arme su `Conjunto` sobre los discos que dan este módulo y
  AHCI (RAID 0, 1, 10 y 5). Sin investigar el formato ni escribir.

## Pruebas
Ninguna todavía. Sin compilar ni probar en hardware (2026-12-26).
