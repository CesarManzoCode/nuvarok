---
id: ctl-red-gve
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/gve
depende_de: [biblioteca, controlador, rednube]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores/red/gve/src/chip.rs#apagar
    huella: ""
    motivo: "El aparato se reinicia antes de soltar la memoria que se le registró."
---

# ctl-red-gve

Google gVNIC (`1ae0:0042`). Lo carga [red](red.md). Investigación:
[I-081](../investigacion/externa/I-081.md).

## Qué hace y qué promete

| Archivo | Qué tiene |
|---|---|
| `admin.rs` | registros, cola de órdenes y opciones del aparato |
| `gqi.rs` | colas GQI, con páginas registradas (QPL) o direcciones (RDA) |
| `dqo.rs` | colas DQO-RDA |
| `chip.rs`, `main.rs` | el aparato y la familia `red` |

- Elige el formato que anuncia el aparato. MSI-X, hasta 4 pares, sumas, TSO,
  tramas grandes, RSS, contadores, enlace, colas colgadas, reinicio (también a
  pedido del aparato), suspender y reanudar, retiro.

## Se toca libremente
Tamaños de cola y textos.

## No tocar sin revisar
`apagar`: orden entre reiniciar el aparato y soltar la memoria.

## Dónde tener más cuidado
Lo que falta: DQO-QPL (se informa como error); reglas de flujo, informe de
estadísticas al aparato, LRO/RSC del chip, cabecera separada y búferes de 4 KiB;
VLAN, filtros, cambiar la MAC y despertar; RSS en GQI solo si lo ofrece; GQI-RDA
usa una cola de rebote contigua.

## Pruebas
No hay. No se ha compilado ni probado con hardware.
