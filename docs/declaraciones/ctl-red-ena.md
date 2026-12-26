---
id: ctl-red-ena
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/ena
depende_de: [biblioteca, controlador, rednube]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: [E-359]
zonas_protegidas:
  - ruta: usuario/controladores/red/ena/src/cola.rs
    huella: ""
    motivo: "Formatos de descriptores y bit de fase de las colas de entrada y salida, incluida la escritura en el BAR (LLQ)."
---

# ctl-red-ena

Amazon ENA (`1d0f:0051`, `0ec2`, `1ec2`, `ec20`, `ec21`). Lo carga
[red](red.md). Investigación: [I-081](../investigacion/externa/I-081.md).

## Qué hace y qué promete

| Archivo | Qué tiene |
|---|---|
| `regs.rs` | registros, lectura sin lectura de bus y reinicio con su motivo |
| `admin.rs` | cola de órdenes y AENQ |
| `cola.rs` | colas de envío (con LLQ) y recepción |
| `chip.rs`, `main.rs` | el aparato y la familia `red` |

- MSI-X, hasta 4 pares de colas, RSS, sumas, TSO, tramas grandes, contadores,
  enlace por AENQ, vigilancia por latido y colas colgadas, reinicio, suspender y
  reanudar, retiro.

## Se toca libremente
Tamaños de cola y textos.

## No tocar sin revisar
`cola.rs`: lo lee el aparato.

## Dónde tener más cuidado
Lo que falta: VLAN, filtros, cambiar la MAC y despertar (el aparato no lo da);
envío en varios trozos; LLQ cuando admite menos de 2 líneas entre timbres (usa
colas en memoria del equipo); moderación ajustable, reloj del aparato y reglas de
flujo; más de 4 pares.

## Pruebas
No hay. No se ha compilado ni probado con hardware.
