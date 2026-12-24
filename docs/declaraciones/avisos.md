---
id: avisos
tipo: declaracion
capa: base
codigo: nucleo/src/avisos/
depende_de: [nucleo, cpu, sinc, tareas, memoria, objetos, llamadas, fallos, depurador, pila-sombra]
decisiones: [D-016, D-029, D-031, D-035, D-045]
errores: [E-239, E-249]
zonas_protegidas:
  - ruta: nucleo/src/avisos/marco.rs
    huella: ""
    motivo: "Marco de aviso: decide qué registros y qué estado vectorial ve un manejador y con cuáles vuelve el programa; un error deja correr a un programa con un estado que no eligió."
  - ruta: nucleo/src/avisos/huesped.rs
    huella: ""
    motivo: "Entrada y salida del huésped: cambia la raíz de tablas de páginas, el estado vectorial, las bases de FS y GS y los registros de depuración; un error deja al huésped ver la memoria del anfitrión."
---

# avisos

Avisos asíncronos a hilos, entrega de excepciones de los programas, rangos de
reparo y modo huésped. Investigación de base:
[I-011](../investigacion/externa/I-011.md) (sección 5).

## Qué hace y qué promete

Se construye según [D-029](../decisiones/D-029.md) con principios de las
señales de Unix, las excepciones de Zircon y su modo restringido, sin su código
([D-045](../decisiones/D-045.md)). Las señales de Linux, `sigaltstack`,
`sigreturn` y la ejecución de programas de Linux en modo huésped se arman
encima ([D-016](../decisiones/D-016.md)) sin que la base sepa de Linux
([D-031](../decisiones/D-031.md)). Una excepción que nadie resuelve se muestra
completa ([D-035](../decisiones/D-035.md)).

### Avisos (`avisos`)
- Números 1..=63; máscara de 64 bits con el bit 0 siempre puesto; los hilos
  nacen con todo enmascarado. Dos avisos iguales pendientes se juntan (queda
  el dato del primero).
- `EstadoAvisos` (lo guarda `tareas::Hilo`): `nuevo()` (const),
  `hay_pendiente_no_enmascarado()`, `expulsion_pendiente()`, `mascara()`,
  `pendientes()`, `cambiar_mascara(bloquear, desbloquear) -> anterior`,
  `fijar_mascara`, `tomar(mascara) -> Option<(numero, dato, remitente)>`,
  `configurar(entrada, pila, tamano)` (`entrada == 0` quita), `manejador()`,
  `pedir_expulsion`, `consumir_expulsion`. Los registros de un hilo detenido
  los guarda y entrega `tareas` (`Hilo::con_detenido`).
- `enviar(&Arc<Hilo>, numero, dato, remitente)`: sin memoria dinámica ni
  sueño (se usa desde la interrupción de un temporizador). Si el aviso queda
  pendiente y no enmascarado, `tareas::planificador::despertar(hilo)` (si
  estaba bloqueado) y, si corre en otra CPU, una interrupción `VECTOR_REVISAR`
  a esa CPU.
- `elegir_hilo(&Arc<Proceso>, numero)`: el actual si es del proceso y no lo
  bloquea; si no, el primero vivo que no lo bloquee; si no, el primero vivo.
- `al_volver_a_usuario(marco)`: con un aviso no enmascarado o una expulsión en
  modo huésped, sale del huésped (expulsión antes que aviso) y después entrega
  al manejador todos los avisos que la máscara permite, uno por marco. Habilita
  interrupciones mientras trabaja y vuelve con ellas apagadas.
- `volver(marco, direccion)` (`AvisoVolver`): valida el marco, el estado
  vectorial (`fpu::validar`) y las bases de FS y GS antes de cambiar nada.
- `validar_bases(fs, gs)`: canónicas y debajo de `USUARIO_FIN`.
- `bases_actuales() -> (fs, gs)`: las bases de usuario del hilo actual tal
  como están en la CPU (`FS_BASE` y `KERNEL_GS_BASE`; el programa puede
  cambiarlas con `wrfsbase`). `fijar_bases_actuales(fs, gs)` las valida y las
  carga en la CPU; `tareas` las guarda al sacar el hilo. Aquí, al entrar al huésped
  y al salir solo se escribe la base que cambia (`cambiar_bases`), comparada con la
  que se acaba de leer de la CPU.

### Marco de aviso (`avisos::marco`)
- En la pila alterna si está configurada y el hilo no está ya en ella; si no,
  128 bytes debajo de `rsp` (zona roja). `base` alineada a 64:
  `MarcoAviso` (256 bytes) y el área XSAVE (`tamano_vectorial()`, múltiplo de
  64). `[base - 8] = 0` como dirección de retorno; `rsp = base - 8`,
  `rdi = base`, RFLAGS limpias, estado vectorial inicial; la máscara mientras
  corre agrega el número entregado. Una excepción va al manejador aunque esté
  enmascarada y no cambia la máscara.
- Si el marco no se puede escribir, el hilo recibe un fallo de página que no
  pasa por su propio manejador (sigue a los canales).

### Excepciones (`avisos::excepciones`)
- `Excepcion { vector, codigo, direccion, motivo_fallo }`.
- `excepcion_de_usuario(marco, Excepcion)`: modo huésped → sale al anfitrión;
  si no: manejador propio → canal de depurador (primera oportunidad) → canal
  del hilo → del proceso → de los grupos de adentro hacia afuera → depurador
  (segunda oportunidad) → `fallos::fallo_de_programa` y el proceso termina con
  `CODIGO_EXCEPCION - vector` (`CODIGO_EXCEPCION = -0x1_0000`). Atiende con
  interrupciones habilitadas y deja el estado con que se la llamó.
- En cada canal: `MensajeExcepcion` con las manijas del hilo y de la
  excepción; el hilo queda detenido (`Hilo::detenido_en_excepcion`, con lo
  que un depurador ve y cambia sus registros) hasta que se cierra la manija
  de la excepción (espera `Interrumpible::SoloTerminar`); si quedó
  resuelta, sigue con los registros detenidos (quizá cambiados). Si el canal
  no acepta el mensaje, se pasa al siguiente.
- `MotivoAviso`: `SinMemoria` y `PaginadorFallo` según `motivo_fallo`; si no, `Excepcion`.

### Canales de excepciones y rangos de reparo
- `CanalesExcepcion` (const `nuevo()`): `crear(depurador) -> extremo del programa`
  (`YaExiste` si hay uno vivo), `obtener(depurador)`, `cerrar()`. Una ranura
  cuyo extremo de programa se cerró cuenta como vacía.
- `RangosReparo` (const `nuevo()`): hasta 16; `fijar(inicio, fin, reparo)`
  (`reparo == 0` quita, `NoEncontrado` si no estaba; un rango nuevo que pisa a
  otro da `YaExiste`; `SinRecursos` sin lugar), `buscar(rip)`.
  `buscar_reparo(&Proceso, rip)` para `memoria::fallo`. Son de cada proceso:
  los que comparten zona anfitriona registran cada uno los suyos.

### Modo huésped (`avisos::huesped`)
- `EstadoHuespedHilo` (const `nuevo()`, `en_huesped()`, `al_sacar_de_cpu()`,
  `al_poner_en_cpu()`).
- `entrar(marco, direccion, opciones)`: requiere `Espacio::tiene_huesped()`;
  opciones `HUESPED_VECTORIAL_PROPIO | HUESPED_DEPURACION`; con expulsión
  pendiente vuelve `Expulsado` (y la consume), con aviso no enmascarado vuelve
  `Aviso`, sin correr el huésped. Valida bases de FS y GS, registros de
  depuración (DR7 sin bits fuera de 0..=7 y 16..=31, sin puntos de E/S, de
  ejecución con largo 1, direcciones de usuario alineadas a su largo) y el
  área vectorial (alineada a 64, de al menos `fpu::tamano_area()`, aceptada
  por `fpu::validar`). Con interrupciones apagadas guarda el marco del
  anfitrión, carga el del huésped, activa la raíz huésped y empieza a contar
  tiempo de huésped.
- `salir(marco, SalidaHuesped)` y `salir_por_excepcion(marco, &Excepcion)`:
  con interrupciones apagadas descarga los registros de depuración (lee DR6),
  cambia el estado vectorial si es propio y activa la raíz unificada; después
  repone las bases del anfitrión, deja su marco con `rax = motivo` y recién
  entonces escribe `EstadoHuesped` (y el área vectorial) en su memoria. Si esa
  escritura falla, `rax = -DireccionInvalida`. Nunca va a un canal de excepciones.
- `expulsar(&Arc<Hilo>)`: deja la expulsión pendiente; si el hilo está en modo
  huésped, lo hace revisar (interrupción a su CPU, o corta la espera del fallo
  de página en que duerma). El hilo puede ser de otro proceso. No despierta
  ninguna otra espera, varias sin consumir cuentan como una y a un hilo
  terminado es `EstadoIncorrecto`.
- Sin `HUESPED_VECTORIAL_PROPIO` el estado vectorial es uno solo por hilo y lo
  conserva el cambio de hilo entero (x87, SSE, AVX y PKRU), también entre CPU.
  Un hilo pone el suyo con `xrstor` desde modo usuario: el núcleo no interviene.

### Pila sombra de usuario
- PKRU nunca se comparte: cada entrada pone el del huésped y cada salida el del
  anfitrión, antes de escribir en su memoria (E-249).
- Al armar un aviso con la pila sombra de usuario activa, `marco::armar`
  escribe con `WRUSS` el testigo `ssp | TESTIGO_AVISO_PILA_SOMBRA` en
  `ssp − 8` y deja `PL3_SSP` debajo; `AvisoVolver` busca hacia arriba el
  testigo (puede llamarse desde marcos anidados del manejador), exige que
  valga `(dirección + 8) | bit 63`, lo borra y repone `PL3_SSP` encima; si no
  está, `ArgumentoInvalido`.
- El modo huésped guarda el estado CET del anfitrión aparte
  (`CetHilo::entrar_huesped` y `salir_huesped`).
- Un #CP de usuario llega al programa como cualquier excepción (vector 21).
  Ver [pila-sombra](pila-sombra.md).

## Se toca libremente
Los cuerpos de las funciones mientras cumplan estos contratos;
`CODIGO_EXCEPCION`.

## No tocar sin revisar
- `marco.rs`: la disposición del marco (espejo `MarcoPlano` comprobado contra
  `MarcoAviso` al compilar), la elección de pila, que todo se escribe antes de
  cambiar el marco del procesador y la máscara, y que `volver` valida todo
  antes de cambiar nada.
- `huesped.rs`: el orden de la salida (registros de depuración y estado
  vectorial con interrupciones apagadas, raíz unificada antes de escribir en
  el anfitrión), la validación de DR7 y que `en_huesped` y la raíz cambian
  juntos con interrupciones apagadas.

## Dónde tener más cuidado
- `cpu::llamada_sistema` vuelve por SYSRET solo si `rcx == rip` y
  `r11 == rflags`: los marcos que arma esta pieza (manejador, `AvisoVolver`,
  entrada y salida del huésped) vuelven por IRETQ y conservan rcx y r11.
- Un punto de datos del huésped sobre una dirección de usuario se dispararía
  también en el núcleo: por eso los registros de depuración solo están
  cargados mientras corre el huésped y `tareas` los descarga al cambiar de hilo.
- Los registros de depuración son del núcleo (puntos de hardware del
  `depurador`): al cargar los del huésped se llama a
  `depurador::prestar_registros()` y al descargarlos a
  `depurador::devolver_registros()`, que vuelve a cargar los del núcleo.
  Mientras corre el huésped, los puntos de hardware del núcleo no valen en
  esa CPU.
- Suposiciones sobre otras piezas: `Hilo::{id, avisos, huesped,
  canales_excepcion, proceso, estado, cpu_actual, terminacion_pedida,
  detenido_en_excepcion}` (esta última visible para todo el núcleo);
  `Proceso::{espacio, grupo, hilos, canales_excepcion, rangos_reparo,
  terminar, esta_terminado}`; `Grupo::{padre, canales_excepcion}`;
  `Espacio::{tiene_huesped, activar_en_esta_cpu}`;
  `tareas::planificador::despertar` se puede llamar desde una interrupción;
  las esperas de `tareas` consultan `hay_pendiente_no_enmascarado()`;
  `tareas` guarda y repone `FS_BASE` y `KERNEL_GS_BASE` al cambiar de hilo,
  elige la raíz de tablas por `huesped().en_huesped()`, cobra el tiempo del
  huésped aparte por ese mismo dato, llama a `al_sacar_de_cpu` y
  `al_poner_en_cpu` del estado de huésped al cambiar de hilo, y vuelve a
  revisar lo pendiente después de `avisos::al_volver_a_usuario`.

- Quien expulsa escribe la marca y mira `en_huesped`; quien entra escribe
  `en_huesped` y mira la marca. Los dos lados llevan una barrera `SeqCst` entre
  escribir y mirar: sin ella la expulsión se pierde
  ([E-239](../errores/E-239.md)).

## Pruebas
`inicio` instala un manejador con pila alterna, se envía avisos a sí mismo y a
otro hilo (enmascarados y no), comprueba el marco (registros, estado vectorial
y máscara), vuelve con `AvisoVolver` cambiando un registro, provoca una
excepción resuelta por su manejador, otra resuelta por un canal de
excepciones del proceso (cambiando `rip`) y otra que nadie resuelve (el
proceso termina y su fallo aparece completo), usa un rango de reparo, entra en
modo huésped con estado vectorial propio y sale por `syscall`, por excepción,
por aviso y por expulsión desde otro hilo, y con un punto de depuración del
huésped. Muestra en pantalla el resultado de cada paso. La expulsión se prueba
además contra un hilo de otro proceso: corriendo, dormido en un futex, esperando
al paginador, terminado y 20000 veces justo al entrar.

Con la pila sombra de usuario activa, todas las pruebas de avisos de
`inicio` pasan por el testigo de aviso.

Fecha de esta declaración: 2026-12-20; actualizada el 2026-12-23 (bases de FS y GS:
está escrito, sin probar en la máquina real).
