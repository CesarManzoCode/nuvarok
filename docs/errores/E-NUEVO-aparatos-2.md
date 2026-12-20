---
id: E-NUEVO-aparatos-2
tipo: error
titulo: ProcesoManijaDar dejaba el tercer argumento en rdx ante los errores tempranos
fecha: 2026-12-19
cometido_por: Claude
relacionadas: [D-035]
declaraciones: [tareas, llamadas]
---

# E-NUEVO-aparatos-2 · ProcesoManijaDar dejaba el tercer argumento en rdx ante los errores tempranos

## Qué pasó
`ProcesoManijaDar` promete en `rdx`, cuando falla, el valor de la manija que
no pudo dar. Solo lo escribía cuando el otro proceso no la recibía. Ante los
errores anteriores (proceso sin `ESCRIBIR`, derechos inválidos, proceso
terminado, manija sin `TRANSFERIR`), `rdx` quedaba con lo que traía al
entrar: el tercer argumento, los derechos. La biblioteca lo habría tomado
como manija y la cerraría al soltarla, y la manija verdadera quedaba sin
dueño en la tabla.

## Causa real
Se escribió el contrato de `rdx` pensando solo en el camino que mueve la
manija; `dejar_resultado` conserva `rdx` en cualquier error, y en la entrada
`rdx` es un argumento.

## Cómo se detectó
Al escribir la declaración de la llamada, antes de construir la imagen y de
cualquier prueba.

## Cómo evitarlo
El manejador fija `rdx` al principio (0, y la misma manija en cuanto se sabe
que es una manija) y solo lo cambia si la manija vuelve con otro valor.
Regla para todo manejador cuyo error tiene sentido en `rdx`: escribirlo antes
del primer `?`. Llevado a las declaraciones [tareas](../declaraciones/tareas.md)
y [llamadas](../declaraciones/llamadas.md).
