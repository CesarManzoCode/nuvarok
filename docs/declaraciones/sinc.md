---
id: sinc
tipo: declaracion
capa: base
codigo: nucleo/src/sinc/
depende_de: [nucleo, cpu, reloj, fallos]
decisiones: [D-011, D-029, D-035, D-045]
errores: []
zonas_protegidas: []
---

# sinc

Sincronización del núcleo: candados giratorios e inicialización única.
Investigación de base: [I-006](../investigacion/externa/I-006.md) (parte 11) e
[I-008](../investigacion/externa/I-008.md) (secciones 10 y 11).

## Qué hace y qué promete

Escrito en Rust sin dependencias ([D-029](../decisiones/D-029.md)); se tomaron
principios de los grandes, no código ([D-045](../decisiones/D-045.md),
[D-011](../decisiones/D-011.md)). Todo bloqueo se muestra completo en vez de
colgar la máquina en silencio ([D-035](../decisiones/D-035.md)).

### `Candado<T>` (giratorio de tickets)
- `Candado::new(T)` (constante), `lock() -> GuardaCandado<T>`,
  `try_lock() -> Option<GuardaCandado<T>>`, `get_mut`, `into_inner`,
  `esta_tomado()`, `duena() -> Option<u32>` (diagnóstico) y
  `unsafe forzar_desbloqueo()` (solo en el camino de pánico, con las demás CPU
  detenidas).
- Orden de llegada: cada CPU saca un ticket y gira hasta que lo atiendan.
- Apaga las interrupciones de la CPU al tomarlo y restaura el estado anterior
  al soltarlo (`GuardaCandado` no se puede enviar a otra CPU); se pueden anidar.
- Registra la CPU dueña. Si la espera supera 5 s, o si una CPU pide un
  candado que ya tiene, llama a `fallos::bloqueo_candado(direccion, cpu_duena)`.
  La espera mira el TSC cada 1024 vueltas con `reloj::frecuencia_tsc()`; si
  todavía vale 0, supone 3 GHz.
- La dueña vale `u32::MAX` mientras GS no esté listo (antes de
  `cpu::iniciar_bsp_temprano`).

### `CandadoLectura<T>` (lectores y escritor, giratorio)
- `leer()`, `intentar_leer()`, `escribir()`, `intentar_escribir()`.
- Varios lectores a la vez o un escritor. Un escritor que llega cierra el paso
  a lectores nuevos, así que no espera para siempre.
- Apaga interrupciones igual que `Candado`, con la misma vigilancia de 5 s.

### `Una<T>` (inicialización única)
- `Una::new()` (constante), `iniciar(T) -> Result<(), T>` (devuelve el valor
  si ya estaba iniciada), `obtener_o_iniciar(|| T) -> &T`, `obtener() -> &T`
  (pánico si no está iniciada: error de orden de arranque),
  `intentar_obtener() -> Option<&T>`, `esta_iniciada()`.
- Después de iniciada se lee sin candado.

### Lo que falta en esta pieza
`Cerrojo<T>` (durmiente, con herencia de prioridad) y `Rcu` dependen de los
hilos y del planificador; se escriben junto con `tareas`.

## Se toca libremente
Los cuerpos de las funciones, mientras se conserven los contratos de arriba
(nombres, orden de llegada, interrupciones apagadas mientras se tiene un
candado, vigilancia de 5 s).

## No tocar sin revisar
Nada de esta pieza es zona protegida. El protocolo de tickets y de
lectores/escritor sí exige revisar el orden de memoria (adquirir al tomar,
liberar al soltar) en cualquier cambio.

## Dónde tener más cuidado
- Nunca se duerme ni se cede el procesador con un candado giratorio tomado.
- Una CPU que ya tiene un `CandadoLectura` como lectora no lo vuelve a pedir
  como lectora: si en medio llegó un escritor, se bloquean entre sí (la
  vigilancia lo hace visible a los 5 s).
- `forzar_desbloqueo` solo con las demás CPU detenidas.
- Las CPU secundarias no toman candados antes de cargar su GS
  (`cpu::reanudar_esta_cpu` lo hace primero).

## Pruebas
No hay pruebas automáticas ([D-038](../decisiones/D-038.md)). La prueba real es
el arranque en la máquina de César: todo el núcleo usa estos candados desde la
primera línea de registro; un bloqueo aparece como pantalla de fallo con la
dirección del candado y la CPU dueña.

Fecha de esta declaración: 2026-12-19.
