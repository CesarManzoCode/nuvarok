---
id: ctl-red-ixgbevf
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/ixgbevf
depende_de: [controlador, intel-ethernet]
decisiones: [D-011, D-035]
errores: []
zonas_protegidas: []
---

# ctl-red-ixgbevf

## Qué hace y qué promete
Funciones virtuales del 82599, X540, X550 y X552/X553: pide por buzón a la función física la MAC, el filtro, las VLAN y
el MTU; como mucho 2 pares de colas.

## Se toca libremente
Número de colas dentro de lo que da la función física.

## No tocar sin revisar
Ninguna zona marcada todavía.

## Dónde tener más cuidado
La función física puede reiniciarse en cualquier momento (`chip.rs`).

## Pruebas
Ninguna: no se ha compilado ni probado en un chip. Los datos de hardware están cotejados según I-077.

## Lo que falta
- Elegir velocidad: responde que no se puede (la gobierna la función física).
- Contadores de errores del puerto: no existen para la función virtual.
