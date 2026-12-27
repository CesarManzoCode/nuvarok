---
id: ctl-almacenamiento-sdhci
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/sdhci
depende_de: [sdmmc, controlador]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-sdhci

## Qué hace y qué promete
Controladores que siguen la norma SDHCI (1.00 a 4.20), por PCI (clase 08/05 y
algunos identificadores) y por ACPI. SDMA, ADMA2 o el registro de datos, cola de
órdenes, afinación y voltajes. Lo propio de Intel, AMD, O2 Micro, Ricoh, JMicron
y Genesys está en `chips.rs`.

## Se toca libremente
La tabla de identificadores y rarezas.

## No tocar sin revisar
Ninguna zona protegida todavía.

## Dónde tener más cuidado
- Los registros propios de cada fabricante y sus candados: una escritura fuera de
  sitio deja la ranura muerta hasta apagar el equipo.
- El voltaje: se pide a la ranura solo lo que dice admitir.

## Pruebas
No tiene. Nada de esta pieza se ha compilado ni probado en un equipo.

## Lo que falta
- Por ACPI no hay dominio de DMA: se va por el registro de datos, más lento.
- _DSM de Intel solo por el camino ACPI: un aparato PCI no trae su par ACPI.
- ADMA3 solo se elige donde la cola lo pide; no se arman cadenas de órdenes.
- UHS-II no se maneja.
- SD Express solo en O2 Micro 986x; el del GL9767 no.
- En Genesys no se hace el apagado y encendido por D3hot ni se enmascaran sus
  avisos de error del enlace.
- El servicio de discos solo carga aparatos PCI: los de ACPI no llegan todavía.
