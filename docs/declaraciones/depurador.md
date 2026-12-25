---
id: depurador
tipo: declaracion
capa: base
codigo: nucleo/src/depurador/
depende_de: [comun, sinc, cpu, memoria, reloj, consola, registro, opciones, fallos, pila-sombra, objetos, tareas]
decisiones: [D-011, D-029, D-035, D-045]
errores: [E-022, E-041, E-044, E-049]
zonas_protegidas:
  - ruta: nucleo/src/depurador/mod.rs#parar
    huella: ""
    motivo: "La parada: toma de la parada (atendiendo las llamadas remotas mientras espera), apagado de los puntos de esta CPU, espera a la llamada del transporte en curso antes de elegir el canal, consola antes de pausar a las demás (parada por el serie), paso por encima de un int3 y fin de la parada (tiempo detenido, reanudar o terminar la parcial, recargar y, si fue parcial, sincronizar a las demás). Un cambio de orden deja la máquina colgada, repite un punto para siempre, ejecuta medio int3 o deja a dos CPU leyendo el mismo anillo."
  - ruta: nucleo/src/depurador/transporte.rs#intercambiar
    huella: ""
    motivo: "La exclusión entre la llamada del transporte y la CPU de una parada: la llamada marca ATENDIENDO y después mira SESION; la parada marca SESION y después espera a que ATENDIENDO se suelte, los dos con orden secuencial. Con otro orden las dos atienden paquetes a la vez y consumen el mismo anillo, o la parada espera para siempre a una llamada que la espera a ella."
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
hardware dentro del núcleo y paso a paso, por el puerto serie o por un
transporte entregado a un programa de modo usuario (la depuración por red y
por USB de [depuracion-red](depuracion-red.md); investigación
[I-030](../investigacion/externa/I-030.md)). Parte 16 de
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
  atienda; 0 = sin límite; por omisión 30). **Sin `depurador` y sin un
  transporte de modo usuario conectado, el arranque y las excepciones del
  núcleo no cambian**: no se tocan DR0..DR7, no se sondea el serie, y un #DB
  o un `int3` del núcleo siguen siendo un fallo del núcleo. Un transporte
  conectado activa el depurador (`activo()`) sin la opción mientras dure;
  al desconectarse, si la opción no estaba, se quitan todos los puntos.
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
  temporizador de sondeo después (solo corre con la opción y puerto serie).
  Única excepción, en una parada parcial: si la CPU tenía interrupciones
  encendidas al detenerse (no tiene candados giratorios), activa la señal
  del objeto del transporte (`try_lock` del objeto y `Senales::activar`).
- **Prueba sin detener** (`probar`, llamada `DepuradorProbar`): funciona con o
  sin la opción. En la CPU que llama y con interrupciones apagadas pone un
  `int3` al inicio de una función propia y la llama 3 veces (cada disparo se
  cuenta y se pasa por encima), pone un punto de ejecución sobre la misma
  función (3 llamadas), uno de escritura sobre un dato propio (3
  escrituras) en una ranura que el depurador no use, y sigue con TF una
  secuencia fija (al menos 10 pasos). Devuelve los disparos, los pasos, si el
  byte original quedó en su lugar y la suma de resultados con y sin puntos;
  todo vuelve como estaba.

### Transporte de modo usuario (`transporte.rs`)
- **Conectar.** Un programa con un recurso `Depuracion` (o el raíz) llama a
  `DepuracionConectar(recurso, modo)` con `modo_depurador::MONITOR` o `GDB` y
  recibe un objeto `TransporteDepuracion` (declaración
  [llamadas](llamadas.md)). Uno solo a la vez (`YaExiste`); tras una caída
  del núcleo, `EstadoIncorrecto`. **El puerto serie no se quita**: sigue como
  estaba (consola, Ctrl-C y paradas cuando el transporte no puede atender).
  Cerrar la última manija lo desconecta; si la opción `depurador` no estaba,
  se quitan todos los puntos y todas las CPU serializan y recargan sus
  registros de depuración.
- **Por la red, solo si el usuario lo pide** (E-044). Un transporte que va
  a salir por la red se conecta con el bit `modo_depurador::RED` y un búfer
  de `MAX_CLAVE_DEPURACION_RED` (64) bytes:
  `DepuracionConectar(recurso, modo | RED, *clave, capacidad)`. El núcleo
  solo lo acepta si arrancó con la opción `depuracion_red=<clave>`
  (`transporte::leer_opcion_red`, desde `iniciar`, con o sin la opción
  `depurador`): si no, `NoEncontrado` y no conecta nada; con capacidad
  menor, `ArgumentoInvalido`. Con la opción escribe la clave en el búfer y
  devuelve su largo en `rdx`. La clave tiene de 16 a 64 bytes
  (`MIN_CLAVE_DEPURACION_RED`, `MAX_CLAVE_DEPURACION_RED`); `no`, `0` o
  `false` la dejan apagada sin aviso, y una clave de otro largo, o la opción
  sin valor, la dejan apagada con un aviso en el registro que dice por qué.
  **La clave no se escribe nunca en el registro ni en la pantalla**: el
  registro dice solo que la depuración por red quedó encendida y el largo
  de la clave, y al conectar que el transporte sale por la red. Sin el bit
  `RED` todo sigue como antes (un programa local, como la sección de
  `inicio`). Qué hace el programa con la clave: declaración
  [depuracion-red](depuracion-red.md). `DepuracionConectar` está en la
  lista `PRIVILEGIADAS` de `despacho`: cada transporte conectado queda en el
  registro de seguridad.
- **Bytes.** `DepuracionIntercambiar(transporte, entrada, salida, espera)`
  deja la entrada en un anillo de 16 KiB y saca la salida de uno de 64 KiB
  (un productor y un consumidor por sentido). Son los bytes crudos del
  protocolo elegido: paquetes de gdb con su suma y sus acuses, o las líneas
  del monitor. El objeto se ve `LEGIBLE` cuando el núcleo tiene salida (lo
  activa la llamada y, en una parada, la CPU detenida si al detenerse tenía
  interrupciones encendidas; si no, el programa lo ve en su próximo
  intercambio). Si no hay salida, la llamada espera hasta `espera` (a lo más
  100 ms, durmiendo de a 1 ms).
- **Con la máquina en marcha** (ninguna parada), la misma llamada atiende
  los paquetes o líneas completos, en la CPU que llama, con interrupciones
  apagadas (`atender_en_marcha`); un paquete a medias queda para el próximo
  intercambio y no se empieza uno si su respuesta podría no caber. Con gdb:
  `?` contesta `T00` con el hilo de esa CPU; `g`/`p` dan los registros de
  esa CPU en ese momento (`instantanea`: `rip` dentro del depurador, `rsp`,
  `rbp`, RFLAGS, `cs`, `ss`; los generales van como no disponibles, `xx`) y
  los de las demás CPU como no disponibles; `m`, `M`, `Z`/`z`, las
  consultas `q` (con `monitor …`), `H`, `T`, `D`, `k` y `vKill` funcionan
  como en una parada; `G`/`P` y `s` dan `E01`; `c` no contesta (gdb queda
  esperando la próxima parada). Después de cambiar puntos o escribir memoria,
  todas las CPU serializan y recargan sus puntos de hardware
  (`sincronizar_puntos`). Con el monitor: las mismas órdenes, sin eco;
  `c` y `s` dicen que no hay parada; `gdb` cambia el protocolo del
  transporte. **Ctrl-C** (0x03) detiene otra CPU (la de arranque, o la
  siguiente en línea si el transporte corre en ella): le pide por llamada
  remota que arme un temporizador inmediato, y la parada empieza en ese
  temporizador, donde la CPU no tiene candados giratorios. Con una sola CPU
  en línea no se detiene nada y se avisa.
- **Parada parcial.** Una parada que empieza con un transporte conectado,
  con señal de vida reciente (un intercambio en los últimos 3 s), sin fallo
  del núcleo y con al menos dos CPU en línea **detiene solo a la CPU que
  paró**: las demás siguen corriendo para que el programa del transporte, el
  servicio de red y su manejador pasen los bytes. Esa CPU atiende el
  protocolo leyendo el anillo con interrupciones apagadas, atiende mientras
  tanto las llamadas remotas que le lleguen (invalidaciones de TLB) y no
  retiene la consola: cada escritura en pantalla la toma hasta 100 ms y la
  suelta. Lo demás es igual que en una parada por el serie: registros,
  memoria, puntos, paso a paso (el paso sigue siendo parcial), `monitor …`.
  gdb ve las demás CPU como hilos que corren (registros no disponibles).
  Mientras dura, las esperas giratorias de las demás CPU no cuentan su plazo
  de 5 s (`sinc::espera`) y el vigilante calla. Al terminar, las demás CPU
  serializan y cargan los puntos que se cambiaron.
- **Vuelta al serie.** Si en medio de una parada parcial el programa deja de
  dar señal de vida 3 s (`ESPERA_LATIDO_NS`) o el transporte se desconecta,
  el núcleo ya no puede correrlo (la CPU detenida tiene algo que él necesita,
  o él mismo no corre): la pantalla lo dice («el transporte de modo usuario
  (proceso N) dejó de dar señal de vida… la parada sigue por el puerto
  serie») y la misma parada sigue como parada clásica: pausa a las demás
  CPU por NMI, toma la consola y atiende por el serie (o, sin serie, sigue
  sola a los `depurador_espera` segundos).
- **Caída del núcleo.** La pantalla de fallo tiene un bloque «depurador»: si
  había un transporte conectado, lo marca caído para siempre y dice que el
  depurador vuelve al puerto serie. Al terminar la pantalla, si el depurador
  estaba activo (por opción o por ese transporte) y hay puerto serie, atiende
  **una sesión por el serie** sobre el marco del fallo con el monitor o con
  gdb (el protocolo de la opción, o el del transporte si la opción no
  estaba): se pueden leer memoria, registros y la cadena de llamadas; seguir
  no (la máquina no puede continuar: gdb vuelve a recibir la parada, señal
  11, y el monitor lo dice). Termina cuando nadie habla en
  `depurador_espera` segundos; una sola vez, aunque falle algo dentro.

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
| `modo() -> u32` | `modo_depurador` de la opción |
| `activo() -> bool` | Por la opción o porque hay un transporte conectado |
| `parada_parcial() -> bool` | La parada en curso es por el transporte (lo mira `sinc::espera`) |
| `escribir_caida(&mut dyn Write)` | Bloque «depurador» de la pantalla de fallo |
| `tras_caida(&MarcoInterrupcion)` | Sesión por el serie al terminar la pantalla de fallo |
| `transporte::{conectar, desconectar, intercambiar, Transporte}` | Lo que usan `llamadas::depuracion` y el objeto |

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
- **Parada parcial con algo que el transporte necesita.** Si la CPU se
  detuvo con un candado giratorio tomado (un punto dentro de código con
  interrupciones apagadas) y el camino del transporte (el programa, el
  servicio `red`, su manejador, el planificador) necesita ese candado, las
  demás CPU giran esperándolo sin plazo y el programa deja de dar señal de
  vida: a los 3 s la parada vuelve al serie y pausa a todas. Lo mismo si los
  hilos del transporte estaban en la cola de la CPU detenida. Es el camino
  previsto, no un cuelgue; pero sin cable serie esa parada termina sola a
  los `depurador_espera` segundos.
- **Ctrl-C por el transporte** detiene una CPU que no se elige desde gdb
  (la de arranque o la siguiente). El temporizador inmediato corre en el
  tic siguiente de esa CPU; si está dormida, cuando despierte.
- **Registros con la máquina en marcha.** Los de `g` sin parada son de la
  CPU que atiende, dentro del propio depurador: sirven para ver que el
  canal funciona, no para depurar lo que corre.
- La llamada del transporte que atiende paquetes corre con interrupciones
  apagadas y puede hacer llamadas remotas a todas las CPU
  (`sincronizar_puntos`): toda espera dentro del depurador atiende las
  llamadas remotas (`ipi::atender_llamadas_pendientes`) para no trabarla.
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
  saltar un `int3`, y también escribir el registro `rip` con `G` o `P` de
  gdb, E-049) se hace con `pila_sombra::cambiar_rip_de_marco` (en gdb, por
  `gdb::cambiar_rip`): con la pila sombra del núcleo encendida, el `iretq`
  compara el rip con su copia en la pila sombra
  ([pila-sombra](pila-sombra.md)). Esa función lee el puntero de la pila
  sombra **de la CPU que la llama** y busca hacia arriba el trío que dejó la
  interrupción: solo vale para el marco de la propia CPU, dentro de su
  propia excepción. Por eso:
  - `G`, `P`, `c` y `s` con dirección solo cambian el marco de la CPU de la
    parada (`Hg` de otra CPU da `E01`), y la CPU de la parada es la que
    atiende el protocolo también en la parada parcial por el transporte (el
    programa del transporte solo pasa bytes; la CPU detenida los lee del
    anillo dentro de su #BP o su #DB).
  - Con la máquina en marcha (`atender_en_marcha`) el marco es una
    instantánea y no se puede seguir ni cambiar registros (`E01`).
  - En la sesión que sigue a una caída (`tras_caida`) el marco es una copia
    y la máquina no sigue: solo se cambia la copia, sin tocar la pila
    sombra.
  - Una parada dentro de `sin_pila_sombra` (UEFI, un invitado, S3) no toca la
    pila sombra: `cambiar_rip_de_marco` mira si está encendida en esta CPU.
- Pila sombra y paradas: la CPU detenida (en parada clásica o parcial)
  espera dentro de su #BP (pila del hilo) o su #DB (IST 4, con su testigo de
  la ISST ocupado mientras dura) con interrupciones apagadas, sin cambiar de
  hilo; las llamadas remotas que atiende mientras espera son llamadas
  normales, equilibradas. Las demás CPU en pausa esperan dentro de la NMI
  (IST 2, con el margen de la NMI anidada en la pila y en la pila sombra,
  declaración `nucleo`). Una parada que vuelve al serie pausa a las demás
  por NMI igual que una clásica.
- Caída del núcleo con transporte: los bloques de la pantalla de fallo
  guardan el volcado ([volcado](volcado.md)) **antes** de que
  `tras_caida` atienda la sesión por el serie, así que una sesión larga o
  un reinicio durante ella no pierden el volcado.

## Pruebas
- `inicio`, sección «depuración por red» (declaración [inicio](inicio.md)):
  conecta el transporte y sus rechazos; con la máquina en marcha pide por él
  `qOffsets`, `g`, `m` (dos veces sobre el código y una sobre una dirección
  de usuario), `?` y `qfThreadInfo`, y comprueba acuse, suma y contenido;
  suelta y vuelve a conectar. Comprueba el candado de la red: sin la opción
  `depuracion_red`, `RED` da `NoEncontrado` y no deja nada conectado; con
  ella, la clave entregada tiene un largo válido (no se muestra); sin lugar
  para la clave, `NoEncontrado` o `ArgumentoInvalido`. No pone puntos ni
  detiene nada.
- Prueba real por red (no la corre `inicio`): arrancar con
  `depuracion_red=<clave>`; en Arch, `puente-depuracion <dirección> --clave
  <clave>`, y lo de abajo. Con otra clave, el puente no pasa del saludo.
- Prueba real por red, sigue: con `depuracion-red`
  corriendo y la herramienta `puente-depuracion` en Arch, `target remote
  :1234` con el ELF del núcleo, `info threads`, `x/16xb` sobre una función,
  `break nucleo::tareas::planificador::ceder`, `continue` hasta el punto
  (parada parcial: la máquina sigue respondiendo por red), `info
  registers`, `stepi`, `continue`, Ctrl-C, `detach`. Para ver la vuelta al
  serie: un punto en código que usa el servicio de red (la parada debe pasar
  al serie a los 3 s y decirlo en pantalla).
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

Fecha de esta declaración: 2026-12-19; transporte de modo usuario agregado el 2026-12-20; candado de la red (`depuracion_red`) y convivencia con la pila sombra revisada el 2026-12-20.
