---
id: ctl-red-mlx5
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/mlx5
depende_de: [biblioteca, controlador, rednube]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: [E-359]
zonas_protegidas:
  - ruta: usuario/controladores/red/mlx5/src/paginas.rs
    huella: ""
    motivo: "Las páginas prestadas solo se sueltan cuando el firmware las devolvió o la función se reinició; si no, el aparato escribe en memoria reusada."
  - ruta: usuario/controladores/red/mlx5/src/ordenes.rs#enviar
    huella: ""
    motivo: "La entrada se escribe entera y firmada antes de dar el bit de dueño y tocar el timbre."
---

# ctl-red-mlx5

NVIDIA Mellanox ConnectX-4 a 8 y BlueField, físicas y virtuales. Lo carga
[red](red.md). Investigación: [I-081](../investigacion/externa/I-081.md).

## Qué hace y qué promete

| Archivo | Qué tiene |
|---|---|
| `ordenes.rs`, `fw.rs`, `paginas.rs`, `arranque.rs` | cola de órdenes, páginas, arranque, salud y apagado |
| `objetos.rs`, `eq.rs`, `anillos.rs` | UAR, PD, clave, EQ, CQ, SQ, RQ, TIS, TIR, RQT |
| `flujo.rs` | tablas de VLAN, MAC y protocolo |
| `puerto.rs` | vport, PTYS, PAOS, PMTU, contadores, despertar |
| `chip.rs`, `main.rs` | el aparato entero y la familia `red` |

- MSI-X, hasta 4 canales con RSS, sumas, TSO, VLAN, tramas grandes, filtros,
  promiscuo, contadores, velocidades anunciadas y despertar (función física).
- Se reinicia ante fallo que el firmware declara, orden sin respuesta, cola rota
  o colgada, falta de señales de vida o interfaz apagada.

## Se toca libremente
Tamaños de cola, moderación y textos.

## No tocar sin revisar
`paginas.rs` y la puesta de órdenes; y los desplazamientos de cada contexto, que
salen de `mlx5_ifc.h` ([I-081](../investigacion/externa/I-081.md)).

## Dónde tener más cuidado
Lo que falta: puertos InfiniBand (se rechazan); más de 4 canales y más de una SQ
por canal; velocidad fija sin autonegociar; elegir velocidad desde una virtual;
moderación configurable; túneles, LRO, reglas de usuario y marcas de tiempo;
despertar desde una virtual.

## Pruebas
No hay. No se ha compilado ni probado con hardware.
