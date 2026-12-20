---
id: E-NUEVO-depuracion-1
tipo: error
titulo: El depurador solo miraba las excepciones del núcleo y un paso que terminaba en modo usuario dejaba la máquina en pausa
fecha: 2026-12-19
cometido_por: Claude
relacionadas: [D-035]
declaraciones: [depurador, fallos]
---

# E-NUEVO-depuracion-1 · El depurador solo miraba las excepciones del núcleo y un paso que terminaba en modo usuario dejaba la máquina en pausa

## Qué pasó
Al escribir el depurador del núcleo, `fallos::excepcion` llamaba a
`depurador::excepcion` solo en la rama de las excepciones de modo núcleo. Un
paso del depurador (`s` del monitor o `stepi` de gdb) sobre una instrucción
que vuelve a modo usuario (`iretq`, `sysretq`) termina con un #DB que llega
de modo usuario: ese #DB iba al programa como una excepción suya, el paso
pendiente nunca terminaba, la parada nunca se soltaba y las demás CPU se
quedaban en pausa para siempre. Se corrigió antes de compilar la primera vez.

## Causa real
Se pensó «el depurador es del núcleo, así que solo ve excepciones del
núcleo», sin seguir hasta dónde llega lo que el depurador mismo provoca: TF
encendida por el depurador sigue viva en la instrucción que cruza a modo
usuario.

## Cómo se detectó
Revisión del camino de cada acción del depurador (seguir, paso, paso por
encima de un `int3`) hasta su #DB, antes de compilar.

## Cómo evitarlo
`fallos::excepcion` le da toda excepción primero al depurador, que de modo
usuario solo reconoce el fin de su propio paso y deja pasar lo demás sin
cambios. Regla general en la declaración [depurador](../declaraciones/depurador.md):
todo lo que el depurador enciende (TF, puntos, la pausa) lo apaga él mismo
en cualquier modo en que termine.
