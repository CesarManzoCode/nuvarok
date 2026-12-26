---
id: ctl-red-mlx4
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/mlx4
depende_de: [biblioteca, controlador, rednube]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores/red/mlx4/src/arranque.rs
    huella: ""
    motivo: "Presta memoria al firmware (MAP_FA, ICM) y la recupera. Soltarla sin UNMAP o sin reiniciar la función deja al aparato escribiendo en memoria ajena."
  - ruta: usuario/controladores/red/mlx4/src/colas.rs
    huella: ""
    motivo: "Formato de las WQE, bits de dueño y margen de la cola de envío (el chip lee 2 KiB por delante). Un orden distinto hace enviar descriptores a medias."
---

# ctl-red-mlx4

NVIDIA Mellanox ConnectX-2 y 3, físicas y virtuales. Lo carga [red](red.md).
Investigación: [I-081](../investigacion/externa/I-081.md).

## Qué hace y qué promete

| Archivo | Qué tiene |
|---|---|
| `hcr.rs` | órdenes por el HCR o por el canal de comunicación |
| `arranque.rs` | firmware, ICM, capacidades y apagado |
| `recursos.rs`, `colas.rs` | MPT/MTT, EQ, CQ, QP de envío y recepción |
| `direccion.rs`, `puerto.rs` | filtros, promiscuo, VLAN y puerto |
| `chip.rs` | arranque, envío, sucesos, vigilancia, suspender y reanudar |
| `main.rs` | la familia `red` |

- Un puerto por función PCI: el primer puerto Ethernet con enlace, o el primero.
- MSI-X, hasta 4 colas con reparto RSS, sumas, TSO, VLAN, tramas grandes (hasta
  9600), filtros y promiscuo, contadores, despertar por paquete mágico (física).
- Ante un error del firmware, una cola rota o una colgada se reinicia la función
  y se arma todo de nuevo; dice en el diario lo que dejó el firmware.
- Identificadores: `15b3:1002` a `1010` y los ConnectX-2 (`6340` a `676e`).

## Se toca libremente
Tamaños de cola y moderación.

## No tocar sin revisar
`arranque.rs` (memoria prestada) y `colas.rs` (formatos que lee el chip).

## Dónde tener más cuidado
Lo que falta: el segundo puerto de una función con dos; el modo A0; cambiar el
tipo de puerto (VPI en InfiniBand); elegir o anunciar velocidades (solo acepta
`Negociar::Todo`); pausas configurables (siempre encendidas); ser función física
para funciones virtuales; reglas de flujo de usuario, túneles, LRO y marcas de
tiempo; en una virtual no hay contadores del aparato ni despertar.

## Pruebas
No hay. No se ha compilado ni probado con hardware.
