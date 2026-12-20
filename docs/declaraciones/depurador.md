---
id: depurador
tipo: declaracion
capa: base
codigo: nucleo/src/depurador/
depende_de: [comun, sinc, cpu, memoria, reloj, consola, registro, opciones, fallos, pila-sombra]
decisiones: [D-011, D-029, D-035, D-045]
errores: [E-022]
zonas_protegidas:
  - ruta: nucleo/src/depurador/mod.rs#parar
    huella: ""
    motivo: "La parada: toma de la parada, apagado de los puntos de esta CPU, consola antes de pausar a las demás, paso por encima de un int3 con las demás en pausa y fin de la parada (tiempo detenido, reanudar, recargar). Un cambio de orden deja la máquina colgada, repite un punto para siempre o ejecuta medio int3."
  - ruta: nucleo/src/depurador/puntos.rs#escribir_crudo
    huella: ""
    motivo: "Única forma de escribir el código del núcleo: por el alias escribible del mapa directo, página por página, comprobando memoria normal y permiso, y serializando después. Escribir por la dirección del código fallaría (W^X); sin serializar la CPU puede ejecutar bytes viejos."
  - ruta: nucleo/src/depurador/prueba.rs#pasos
    huella: ""
    motivo: "Secuencia fija de instrucciones con TF encendida: la cuenta esperada de pasos (PASOS_ESPERADOS) depende de cada instrucción."
---

# depurador

Depurador del núcleo: detener la máquina y verla por dentro con un monitor
mínimo o con gdb desde otra computadora, puntos de parada de software y de
hardware dentro del núcleo y paso a paso. Parte 16 de
[I-006](../investigacion/externa/I-006.md); protocolo, registros de
depuración y principios en [I-017](../investigacion/externa/I-017.md). Lo que
se ve en una parada se muestra completo ([D-035](../decisiones/D-035.md)).
Escrito aquí, sin código de Linux ni de gdb ([D-011](../decisiones/D-011.md),
[D-029](../decisiones/D-029.md), [D-045](../decisiones/D-045.md)).

## Qué hace y qué promete

- **Se activa por opción** (tabla en la declaración `registro`):
  `depurador` o `depurador=monitor` (monitor), `depurador=gdb` (protocolo
  remoto de gdb), `depurador_parar` (detenerse al arrancar, apenas están la
  consola, los símbolos, la IDT y el reloj, antes de las demás CPU),
  `depurador_espera=N` (segundos que una parada espera a que alguien la
  atienda; 0 = sin límite; por omisión 30). **Sin `depurador` el arranque y
  las excepciones del núcleo no cambian**: no se tocan DR0..DR7, no se sondea
  el serie, y un #DB o un `int3` del núcleo siguen siendo un fallo del núcleo.
- **Una parada** empieza por un punto de software o de hardware, por el fin
  de un paso, por un `int3` que esté en el código, por Ctrl-C (0x03) por el
  serie (sondeado cada 100 ms en la CPU de arranque) o por `depurador_parar`.
  La CPU que se detiene: toma la parada (una sola CPU a la vez; otra que se
  detiene espera en su pausa y toma la siguiente), apaga sus puntos de
  hardware, toma la consola (esperando hasta 1 s a que otra la suelte),
  pausa a las demás CPU por NMI (`cpu::ipi::pausar_las_demas`, 100 ms) y
  atiende el monitor o a gdb. Las CPU en pausa giran dentro de su NMI con su
  marco a la vista (`en_pausa`).
- **Seguir**: si en `rip` hay un `int3` del depurador, primero da un paso con
  el byte original y lo vuelve a escribir, con las demás todavía en pausa y
  sin interrupciones; después cuenta la parada para las esperas
  (`sinc::contar_parada`: sus plazos de 5 s vuelven a empezar), da a todas
  las CPU por vistas en el vigilante (`fallos::vigilante::tras_parada`),
  reanuda a las demás, recarga sus puntos de hardware y suelta la parada. RF
  queda puesta para no repetir un punto de ejecución en la misma
  instrucción.
- **Paso** (`s`): una instrucción con TF, sin interrupciones (su manejador
  podría esperar un candado de una CPU en pausa) y con el byte original si
  había `int3`; las demás siguen en pausa y la máquina se vuelve a detener.
  Si la instrucción vuelve a modo usuario, el #DB llega de modo usuario: se
  reconoce como fin del paso y la parada termina (no se entrega al programa).
  Regla general: todo lo que el depurador enciende (TF, puntos, la pausa) lo
  apaga él mismo en cualquier modo en que termine
  ([E-022](../errores/E-022.md)).
- **Monitor**: órdenes de una línea por el serie, con eco; respuestas en la
  pantalla y en el serie. Al detenerse muestra la razón, `rip` con símbolo,
  registros (más CR0, CR2, CR3, CR4 y los puntos de hardware), la cadena de
  llamadas con símbolos (la misma de la pantalla de fallos) y el estado de
  cada CPU. Órdenes: `r [cpu]`, `m dir [largo]` (hasta 4096; muestra los
  bytes originales bajo cada `int3`), `p [cpu]`, `cpus`, `b`, `b dir`,
  `bh dir [x|w|a] [1|2|4|8]`, `d n`, `dh n`, `s`, `c`, `gdb` (la misma
  parada sigue con gdb), `?`. Las direcciones van en hexadecimal o como
  nombre legible de función (`nucleo::tareas::planificador::ceder`), con
  `+desplazamiento`.
- **gdb**: paquetes con suma y acuse, Ctrl-C, `?`, `g`, `G`, `p`, `P`, `m`,
  `M`, `c`, `s`, `Z0`/`z0`, `Z1`, `Z2`, `Z4` (`Z3` sin soporte: x86 no tiene
  puntos de solo lectura), `H`, `T`, `qSupported` (`PacketSize=1000`,
  `swbreak+`, `hwbreak+`, `qXfer:features:read+`), `qAttached`, `qC`,
  `qfThreadInfo`/`qsThreadInfo` (cada CPU en línea es un hilo, id = índice
  + 1), `qThreadExtraInfo`, `qOffsets` (dirección de carga del núcleo, para
  reubicar los símbolos del ELF), `qSymbol`, `qXfer:features:read:target.xml`
  (solo la arquitectura `i386:x86-64`), `qRcmd` (`monitor …` ejecuta las
  órdenes del monitor), `D`, `k`, `vKill`. Registros: los 24 primeros del
  orden de gdb para x86-64 (generales, rip, eflags y seis selectores; ds, es,
  fs y gs en 0); `G`/`P` no cambian selectores ni bits de RFLAGS fuera de
  `BANDERAS_USUARIO`. Respuestas de parada `T05` (o `T02` si se pidió) con
  `thread:`, `swbreak:`, `hwbreak:`, `watch:` o `awatch:`. En modo gdb el
  serie es solo del protocolo: la consola deja de escribir en él (sigue en
  pantalla) hasta que una pantalla de fallo lo recupere.
- **Sin puerto serie** no hay por dónde recibir órdenes (el teclado es de
  modo usuario): la parada se muestra en la pantalla y la máquina sigue sola
  a los `depurador_espera` segundos (30 si vale 0). **Con serie**, si nadie
  escribe ni se conecta en ese plazo, también sigue. Nunca se cuelga
  esperando a nadie que no esté.
- **Puntos de software**: hasta 32; solo en el código del núcleo y, si hay
  símbolos, dentro de una función con símbolo (el ensamblador de entradas no
  tiene símbolo con tamaño y un `int3` allí correría con la pila o el GS del
  usuario). El `int3` se escribe por el alias escribible de la página física
  en el mapa directo (el código sigue de solo lectura por su dirección) y se
  serializa con `cpuid`. Un `int3` que se dispara dentro de la propia parada
  (en código que usa el depurador) se quita solo, se cuenta y se informa
  después. Un `int3` que ya no está en memoria al atenderlo (se quitó
  mientras la CPU entraba) vuelve a ejecutar la instrucción original.
- **Puntos de hardware**: hasta 4 (DR0..DR3, habilitación global), de
  ejecución (largo 1), escritura o acceso (1, 2, 4 u 8 bytes alineados), solo
  en la mitad alta. Son los mismos en todas las CPU: cada una los carga al
  salir de la pausa, al arrancar (`iniciar_cpu`) y al terminar una parada.
  Mientras el huésped de un hilo tiene cargados sus propios registros de
  depuración (`avisos::huesped`), los del núcleo quedan suspendidos en esa
  CPU (`prestar_registros` / `devolver_registros`).
- **Dentro de una parada** no se toma ningún candado salvo la consola (con
  espera acotada) y no se escribe en el registro; lo que hay que contar
  (paradas, CPU que no llegaron a la pausa, puntos quitados) lo informa el
  temporizador de sondeo después.
- **Prueba sin detener** (`probar`, llamada `DepuradorProbar`): funciona con o
  sin la opción. En la CPU que llama y con interrupciones apagadas pone un
  `int3` al inicio de una función propia y la llama 3 veces (cada disparo se
  cuenta y se pasa por encima), pone un punto de ejecución sobre la misma
  función (3 llamadas), uno de escritura sobre un dato propio (3
  escrituras) en una ranura que el depurador no use, y sigue con TF una
  secuencia fija (al menos 10 pasos). Devuelve los disparos, los pasos, si el
  byte original quedó en su lugar y la suma de resultados con y sin puntos;
  todo vuelve como estaba.

### Interfaz (`crate::depurador`)

| Elemento | Qué hace |
|---|---|
| `iniciar(&InfoArranque)` | Lee las opciones y activa el depurador; sin `depurador` no hace nada |
| `iniciar_cpu()` | Cada CPU secundaria carga los puntos de hardware |
| `excepcion(&mut MarcoInterrupcion) -> bool` | #DB y #BP: `true` si los atendió (lo llama `fallos::excepcion` antes de todo) |
| `en_pausa(&mut MarcoInterrupcion)` | NMI de pausa (lo llama `fallos::nmi`) |
| `en_parada() -> bool` | Alguna CPU tiene la máquina detenida (el vigilante calla) |
| `prestar_registros()`, `devolver_registros()` | El huésped toma y devuelve DR0..DR7 |
| `probar() -> Result<PruebaDepurador, Error>` | La prueba sin detener |
| `modo() -> u32`, `activo() -> bool` | `modo_depurador` actual |

## Se toca libremente
Los textos del monitor, sus órdenes y su forma de mostrar, los plazos
(sondeo, espera de la consola, espera por omisión) y las consultas `q` que se
contestan, mientras se cumplan las promesas de arriba y el protocolo de
[I-017](../investigacion/externa/I-017.md).

## No tocar sin revisar
- `mod.rs#parar` (con `preparar_paso`, `terminar_paso` y `terminar_parada`):
  ver el motivo arriba.
- `puntos.rs#escribir_crudo`: ver el motivo arriba.
- `prueba.rs#pasos`: ver el motivo arriba.

## Dónde tener más cuidado
- Un paso ejecuta una instrucción con las demás CPU en pausa: si esa
  instrucción necesita un candado que tiene una CPU en pausa (un fallo de
  página que se resuelve con candados, por ejemplo), la espera llega a los
  5 s y se muestra el fallo del candado.
- Puntos de datos sobre datos del propio depurador, de la consola, del
  manejador de NMI o de `fallos`, y puntos de software en el manejador de
  NMI: disparan dentro de la parada o de la pausa. Un `int3` se quita solo;
  un punto de datos se ignora dentro de la parada, pero en una CPU en pausa
  la deja esperando la parada siguiente.
- Una CPU que no llega a la pausa en 100 ms sigue corriendo (se muestra «no
  llegó a la pausa»); los puntos que se cambian no le llegan hasta que salga
  la parada siguiente o la recarga.
- `sinc::contar_parada` y `vigilante::tras_parada` deben llamarse antes de
  reanudar a las demás: si no, una CPU pausada a mitad de una espera o el
  vigilante creen que pasaron los segundos detenidos.
- El serie se lee sin el candado de la consola; en modo monitor la consola
  sigue escribiendo en él (son dos sentidos distintos del UART).
- La NMI de pausa que llega tarde (la pausa ya terminó) se consume sin hacer
  nada; si llega a una CPU que ya está dentro de otra NMI, queda bloqueada
  hasta que esa termine y la CPU no llega a la pausa.

- Cambiar el `rip` de un marco del núcleo (continuar en otra dirección,
  saltar un `int3`) se hace con `pila_sombra::cambiar_rip_de_marco`: con la
  pila sombra del núcleo encendida, el `iretq` compara el rip con su copia
  en la pila sombra ([pila-sombra](pila-sombra.md)).

## Pruebas
- `inicio`, sección `mediciones`: «DepuradorProbar (puntos de parada del
  núcleo y paso a paso)» exige 3 de 3 disparos del `int3` con el byte
  restaurado, una ranura libre, 3 de 3 disparos del punto de ejecución, 3 de
  3 del de escritura, al menos 10 pasos y el mismo resultado con y sin
  puntos; muestra además el modo del depurador y si hay serie.
- Prueba real con cable serie (no la corre `inicio`): arrancar con
  `depurador depurador_parar`, ver la parada en pantalla y serie, `r`, `m`,
  `p`, `b nucleo::tareas::planificador::ceder`, `c` hasta el punto, `s`, `c`;
  y con `depurador=gdb`, `target remote` desde otra computadora con el ELF
  del núcleo (`qOffsets` reubica los símbolos), `break`, `stepi`, `continue`,
  `info threads`, `monitor r`. Sin cable: la parada de `depurador_parar` se ve
  en pantalla y la máquina sigue sola a los 30 s.

Fecha de esta declaración: 2026-12-19.
