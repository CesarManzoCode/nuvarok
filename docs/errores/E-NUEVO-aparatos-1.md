---
id: E-NUEVO-aparatos-1
tipo: error
titulo: Los avisos de aparatos iban por la cola fija del puerto y podían perderse sin que nadie lo supiera
fecha: 2026-12-19
cometido_por: Claude
relacionadas: [D-035, D-017]
declaraciones: [aparatos, administrador]
---

# E-NUEVO-aparatos-1 · Los avisos de aparatos iban por la cola fija del puerto y podían perderse sin que nadie lo supiera

## Qué pasó
La primera versión de `aparatos::presencia::avisar` encolaba cada aviso con
`Puerto::encolar`, la cola sin memoria dinámica pensada para
interrupciones (16 paquetes). Una ráfaga de avisos (un reinicio de bus que
retira y devuelve varias funciones, o varias entregas seguidas) llenaba la
cola y los avisos de más se descartaban con `SinRecursos`, sin que el
suscriptor pudiera enterarse.

## Causa real
Se eligió la cola por costumbre (la usan las interrupciones) sin mirar que
los avisos de presencia salen de un hilo del núcleo que sí puede pedir
memoria, y sin prever cómo se entera el suscriptor de que le faltó algo.

## Cómo se detectó
Al revisar el código antes de construir, antes de cualquier prueba.

## Cómo evitarlo
Los avisos se encolan con `encolar_usuario` (crece hasta `MAX_PAQUETES`) y
cada uno lleva una generación global que sube de a uno: un salto dice que
se perdió algo y el suscriptor vuelve a leer la lista entera (el
administrador lo hace y avisa `RESINCRONIZADO`). Principio general para
cualquier aviso de estado que pueda perderse: número de generación y
relectura completa, no confiar en que la cola no se llene. Llevado a las
declaraciones [aparatos](../declaraciones/aparatos.md) y
[administrador](../declaraciones/administrador.md).
