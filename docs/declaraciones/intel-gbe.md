---
id: intel-gbe
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/intel-gbe
depende_de: [biblioteca, controlador]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# intel-gbe

Lo común de los módulos [e1000](ctl-red-e1000.md), [e1000e](ctl-red-e1000e.md),
[igb](ctl-red-igb.md) e [igc](ctl-red-igc.md). Se enlaza dentro de cada módulo.
Investigación: [I-076](../investigacion/externa/I-076.md).

## Qué hace y qué promete
| Parte | Para qué |
|---|---|
| `motor` | `Motor<Variante>`: cumple `ControladorRed` entero |
| `regs` | registros y bits; traduce los del 82542 |
| `anillos` | colas de 256 descriptores (clásicos, extendidos, avanzados) con búferes de 2 KiB |
| `phy` | MDIC o I²C, autonegociación (hasta 2,5G) |
| `nvm` | `EERD`, bit a bit, flash de ICH/PCH |
| `semaforo` | cerrojos con el firmware |
| `tramas` | sumas por programa, etiqueta VLAN, preparar TSO |

El motor: MAC de `RAL0`, si no de la NVM, si no local al azar (lo dice); hasta 4 pares de
colas con RSS (un vector MSI-X por par y uno para lo demás; si no, MSI o línea); sumas,
TSO, VLAN, filtros, promiscuo, tramas grandes (juntando descriptores); pausas recibidas
y propias según lo acordado con el PHY (marcas y `FCTTV`); contadores; despertar por paquete mágico o enlace (`WUC/WUFC`
y `PME_En`); envío colgado 5 s con enlace reinicia el chip; suspender deja sin DMA y
reanudar reprograma si el chip lo perdió; un chip que se lee todo unos queda `ausente`.
Lo que el chip no puede con una suma o una VLAN se hace por programa.

## Se toca libremente
Todo; una función nueva del chip entra como método de `Variante` con su omisión.

## No tocar sin revisar
El orden en `anillos` (descriptor completo, `publicar`, y solo entonces `TDT/RDT`) y en
`Drop`/`suspender` (chip quieto antes de soltar la memoria).

## Dónde tener más cuidado
- Nada se compiló ni se probó en hardware.
- Registros y secuencias cotejados con las fuentes de [I-076](../investigacion/externa/I-076.md).
- El último descriptor de cada trama es el único que pide `RS`: `reclamar` cuenta con eso.

### Lo que falta
- No programa `PBA`: queda el reparto de fábrica entre envío y recepción.
- Sin LED, sin PTP, sin SR-IOV, sin coalescencia adaptativa.
- La clave RSS y el reparto no se pueden cambiar desde fuera.

## Pruebas
Ninguna todavía.
