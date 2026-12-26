---
id: ctl-red-bnx2x
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/bnx2x
depende_de: [controlador]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-red-bnx2x

## Qué hace y qué promete
Reconoce los Ethernet Broadcom de 10 y 20 Gbit (BCM57710 a 57840, funciones
virtuales incluidas) y falla al iniciar con `NoSoportado` y el identificador de
la tarjeta. No toca el aparato. Identificadores cotejados: I-079.

## Se toca libremente
Todo.

## No tocar sin revisar
Nada.

## Dónde tener más cuidado
No prometer capacidades mientras no haya camino de datos.

## Lo que falta
El controlador entero: tablas de inicialización y microcódigo `bnx2x/*`, memoria
de contexto, colas y rampas (SPQ), buzón con el MCP, PHY internos y externos,
funciones virtuales, errores y energía. Con estas tarjetas no hay red.

## Pruebas
No tiene.
