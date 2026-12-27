---
id: ctl-almacenamiento-intel-vmd
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/intel-vmd
depende_de: [biblioteca, controlador, nvme, nvme-oculto, disco]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-intel-vmd

Módulo de Intel VMD. Investigación: I-103.

## Qué hace y qué promete
Recorre el dominio PCI que el VMD esconde (ECAM en su BAR 0, memoria en los BAR
2 y 4), enciende puentes y NVMe, programa sus MSI-X para que el VMD las remapee
a sus vectores y los maneja con [nvme-oculto](nvme-oculto.md). Repone la
configuración de puentes y discos al despertar y la de un disco tras su reinicio
de función.

No pide nada nuevo al núcleo: usa los BAR, los vectores MSI-X y el dominio DMA
del propio VMD. Todo el dominio interno queda bajo ese único dominio DMA, así que
no se aíslan sus aparatos entre sí.

## Se toca libremente
Las reglas.

## No tocar sin revisar
La dirección de las MSI (`0xFEE00000 | vector << 12`) y la traducción de direcciones a las ventanas.

## Dónde tener más cuidado
Depende de que el firmware haya numerado los puentes y asignado las direcciones.

### Lo que falta
- No asigna buses ni ventanas si el firmware no lo hizo.
- No atiende el modo con registros sombra (VMD entregado a una máquina virtual).
- Sin enchufe en marcha de discos nuevos detrás del VMD; la retirada la ve la
  biblioteca NVMe.
- Solo NVMe: otros aparatos del dominio (discos SATA de una AHCI interna) no se
  toman.

## Pruebas
Ninguna todavía. Sin compilar ni probar en hardware (2026-12-26).
