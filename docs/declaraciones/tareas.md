---
id: tareas
tipo: declaracion
capa: base
codigo: nucleo/src/tareas/
depende_de: [nucleo, comun, cpu, sinc, reloj, memoria, objetos, avisos, energia, hibernacion, fallos, medicion, llamadas, pila-sombra, seguridad]
decisiones: [D-029, D-035, D-045]
errores: [E-004, E-008, E-024, E-239, E-240, E-241, E-291, E-331, E-431]
zonas_protegidas:
  - ruta: nucleo/src/tareas/planificador.rs#cambiar
    huella: ""
    motivo: "Cambia de hilo: raíz de páginas y PCID, pila del núcleo, estado vectorial perezoso, FS y GS, registros de depuración, puertos y SSBD. Un error deja a un hilo correr con el estado o la memoria de otro."
  - ruta: nucleo/src/tareas/planificador.rs#antes_de_entrar_usuario
    huella: ""
    motivo: "Último paso antes de IRETQ o SYSRET: carga FS, GS, estado vectorial y DR7 del hilo. Un error filtra estado entre procesos."
  - ruta: nucleo/src/tareas/planificador.rs#aplicar_puertos_y_ssbd
    huella: ""
    motivo: "Carga el mapa de puertos de E/S del proceso en la TSS y la mitigación SSBD; un error da puertos de aparatos a un proceso que no los tiene."
  - ruta: nucleo/src/tareas/hilo.rs#inicio_hilo
    huella: ""
    motivo: "Primer código de todo hilo; arma el marco de usuario inicial y entra a usuario. Un error arranca hilos con registros del núcleo."
  - ruta: nucleo/src/tareas/futex.rs#esperar
    huella: ""
    motivo: "Lee memoria de usuario con un candado tomado y deja un nodo en la pila enlazado en una tabla global; un error es uso tras liberar o un despertar perdido."
  - ruta: nucleo/src/tareas/herencia.rs#ColaConDueno
    huella: ""
    motivo: "Cadenas de donación de prioridad entre hilos, con nodos en pilas ajenas; un error deja punteros colgando o prioridades donadas para siempre."
  - ruta: nucleo/src/tareas/depuracion.rs#validar
    huella: ""
    motivo: "Filtra los registros de depuración que pide un programa; dejar pasar un punto sobre el núcleo o un bit reservado da fallos en el núcleo."
---

# tareas

Procesos, hilos, grupos, planificador, esperas, herencia de prioridad y
futex del núcleo, escritos el 2026-12-19. Investigación de base:
[I-010](../investigacion/externa/I-010.md) (todas sus secciones) e
[I-011](../investigacion/externa/I-011.md) (sección 5, modo huésped).

Escrito en Rust sin dependencias ([D-029](../decisiones/D-029.md)); se tomaron
principios de los grandes, no código ([D-045](../decisiones/D-045.md)). Todo
bloqueo y todo invariante roto se muestran completos con su mensaje
([D-035](../decisiones/D-035.md)).

## Qué hace y qué promete

### Arranque
- `tareas::iniciar()` una vez en la CPU de arranque, con memoria, objetos y
  reloj listos: crea el grupo raíz y el proceso del núcleo (dueño de los
  hilos del núcleo; nunca termina).
- `tareas::iniciar_cpu()` en cada CPU (también en la de arranque, después de
  `iniciar`) con su APIC y sus temporizadores listos: crea su cola y su hilo
  inactivo. La primera llamada crea además los hilos del núcleo
  «recolector» (libera hilos muertos) y «rcu» (corre lo diferido de RCU).
- `tareas::comenzar() -> !` en cada CPU: empieza a planificar.
- `hilo_del_nucleo(nombre, fn(usize), dato) -> Result<Arc<Hilo>, Error>` (y
  `hilo_del_nucleo_con_pila`, con las páginas de su pila):
  crea y arranca un hilo del núcleo; al volver la función, muere.

### Objetos
- `Proceso` (`TipoObjeto::Proceso`): espacio, tabla de manijas, grupo,
  hilos, símbolos del programa, mapa de puertos, SSBD, código de salida.
  `Proceso::nuevo(grupo, nombre, espacio)`. Termina con
  `terminar(codigo)` o cuando muere su último hilo arrancado; al finalizar
  cierra todas sus manijas (o deja la tabla, si es compartida), suelta puertos
  y símbolos, suelta la memoria de su espacio (`Espacio::cerrar`,
  [memoria](memoria.md)), sale de su grupo y activa `TERMINADO`. Un proceso nunca arrancado termina
  al cerrarse su última manija. Nombres de hasta 32 bytes.
- `Proceso::nuevo_junto_a(grupo, nombre, espacio, &anfitrion, manijas)`:
  comparte la zona anfitriona de otro, hereda los símbolos que tenga en ese
  momento y, con `manijas` (`PROCESO_MANIJAS_COMPARTIDAS`), usa su misma tabla.
  - La tabla la sostiene desde que arranca, no antes: uno sin arrancar no
    mantiene abierta la manija que lo mantiene vivo (no hay ciclo), y si termina
    sin arrancar no la toca. Con la tabla ya cerrada, arrancar es
    `EstadoIncorrecto`.
  - Las manijas de la tabla las paga el grupo de quien la creó.
  - Los hilos, avisos, rangos de reparo, puertos y canales de excepciones son
    de cada proceso. `anfitrion` puede haber terminado: su zona sigue mientras
    la use otro proceso sin terminar; si no queda ninguno, `EstadoIncorrecto`.
  - `ProcesoDarManija` entre dos con la misma tabla solo cambia el número.
- `Hilo` (`TipoObjeto::Hilo`): `Hilo::nuevo(&proceso, nombre)`,
  `iniciar_usuario`, `iniciar_primero` (el primero del proceso), prioridad,
  afinidad, suspensión (`Suspension`, el hilo sigue suspendido mientras
  exista alguna), estado detenido para depuradores (`con_detenido`) y en
  excepción (`detenido_en_excepcion`, lo usa `avisos`). Pila del núcleo de 8
  páginas (32 KiB); la del hilo «arranque», 16 (64 KiB, `PAGINAS_PILA_INICIO`,
  [E-431](../errores/E-431.md)). Estados: NUEVO, LISTO, CORRIENDO, BLOQUEADO, MUERTO (la interfaz
  agrega SUSPENDIDO y EN_EXCEPCION). La señal `CORRIENDO` del hilo se pone
  al arrancarlo (antes de entregarlo al planificador), se cambia por
  `SUSPENDIDO` mientras está detenido y por `TERMINADO` al morir
  ([E-051](../errores/E-051.md)).
- `Grupo` (`TipoObjeto::Grupo`): árbol de hasta 8 niveles bajo el grupo
  raíz. Límites jerárquicos (`limite::*` de `comun`): memoria blando (activa
  `PRESION_MEMORIA`) y duro, hilos, manijas, procesos, cuota de CPU en
  partes por mil por periodo de 100 ms, y peso 1..=10000 (1024 por omisión)
  que escala el peso de sus hilos. Aparte de la memoria cuenta la que está en
  un respaldo (`memoria_guardada`), sin límite; `cargar_memoria_forzada` pasa
  el límite duro y solo la usa el retiro de un respaldo. `terminar(codigo)` termina sus procesos y
  sus hijos. `procesos_de_todo()` da los procesos del grupo y de todos sus
  descendientes (la hibernación congela así los del grupo raíz).
  `Proceso::finalizar`, después de cerrar las manijas, avisa a la hibernación
  (`hibernacion::proceso_terminado`): si el proceso era el dueño de una imagen
  sin terminar, el núcleo la cancela y descongela todo. El aviso solo compara
  un número y despierta un hilo.

### Planificador (I-010, secciones 2 a 7)
- Una cola por CPU con tres bandas: tiempo real (64 niveles, FIFO o
  rotativo con turnos de 100 ms), justa (EEVDF con árbol aumentado, clases
  Normal con rebanada de 3 ms y Lotes con 12 ms; pesos por amabilidad
  -20..=19, 1024 en 0) e Inactivo (solo cuando no hay nada más).
- El tiempo real no pasa de 950 ms por cada segundo en una CPU
  (`planificador::fijar_limite_tiempo_real(Option<u64>)`; `None` lo quita).
- Sin tic periódico: un temporizador por CPU vence al fin del turno. La
  expropiación entre CPU usa la IPI de reprogramación.
- Equilibrio: al despertar se elige CPU por afinidad, caché y núcleo libre
  (SMT); las CPU que se quedan sin trabajo roban, y cada 4..64 ms la más
  cargada empuja a la menos cargada.
- **Topología** (`topologia.rs`, [I-062](../investigacion/externa/I-062.md), sección 4): núcleo, módulo, caché de
  último nivel, dado, paquete, nodo y tipo de cada CPU. Con todas las CPU iguales y juntas (`plana()`) el reparto es el de
  arriba. Si no, `equilibrio.rs` elige por capacidad (`fijar_capacidad`, 1 a 1024), preferencia, nodo de la memoria del hilo y
  cercanía; una CPU libre que rinde más se lleva el trabajo de una más lenta aunque esté corriendo.
- Cada hilo tiene una política de memoria (`Hilo::fijar_politica`; llamada `MemoriaPolitica`, en [memoria](memoria.md)).
- Contabilidad con el TSC en cada transición (usuario, huésped, núcleo,
  inactivo): por hilo, por proceso y por grupo, y a `medicion::contabilizar`
  por CPU. Utilización y carga como promedios que decaen (32 ms de media
  vida); latencia de despertar a correr en histograma por CPU
  (`planificador::latencias(cpu) -> [p50, p90, p99, máx]` en ns).
- En cada cambio de hilo: `fallos::vigilante::latido()`,
  `medicion::al_cambiar_hilo(saliente, entrante)` y
  `medicion::contar(CambiosContexto)`; el bucle inactivo también late.
- El bucle inactivo duerme con `energia::reposo(esperado_ns)` y suelta el
  espacio del último proceso si ya solo lo sostienen las CPU que lo tienen
  cargado (`ESPACIOS` anota cuál sostiene cada una; solo se compara). Así dos CPU
  ociosas con el mismo espacio muerto no se esperan entre sí. Si las cuentas
  cambian mientras se miran, lo peor es volver a cargar un espacio vivo.
- Al dejar el hilo inactivo por otro, `planificar` avisa a
  `energia::al_empezar_trabajo` (gobernador de frecuencia);
  `planificador::inactiva(cpu)` dice si una CPU corre su hilo inactivo.
- Los hilos que se quedan sin cuota de su grupo esperan el próximo periodo
  al volver a usuario.

### Esperas y despertares
- `espera::ColaEspera`: `esperar`, `esperar_mientras(condicion, plazo,
  modo)`, `despertar_uno`, `despertar_todos`, `despertar_con(error)`. La
  condición se evalúa ya encolado, así que un despertar entre la comprobación
  y el sueño no se pierde.
- `Interrumpible::{Si, No, SoloTerminar}`: `Si` vuelve con `Interrumpido` si
  el hilo debe terminar, suspenderse o tiene un aviso sin máscara; `SoloTerminar`
  solo si debe terminar.
- `espera::dormir_hasta(plazo, modo)` y `dormir_ns(ns)`.
- `planificador::despertar(&Arc<Hilo>)`: hace que el hilo revise su estado
  (lo usa `avisos`).

### Herencia de prioridad (I-010, sección 9)
- Quien espera un `Cerrojo` o un futex con dueño le dona su prioridad al
  dueño, y en cadena hasta 64 eslabones. Un ciclo de esperas se detecta: en
  `Cerrojo` es pánico con mensaje (error del núcleo); en un futex devuelve
  `EstadoIncorrecto`. Un hilo que muere suelta todo lo que recibía.

### Futex (I-010, sección 10)
- Tabla fija de 4096 cubetas. Clave privada (identificador de la zona +
  dirección), la misma para todos los procesos que comparten zona anfitriona,
  o compartida (objeto de memoria + desplazamiento) para direcciones
  registradas con `FutexCompartido`. El registro es de la zona
  ([memoria](memoria.md)), así que vale para todos ellos.
- La donación con dueño va de hilo a hilo, sean o no del mismo proceso.
- `FutexEsperar` compara el valor con la cubeta tomada; si la página no está,
  suelta la cubeta, la trae y reintenta. `ValorDistinto` si no coincide,
  `PlazoVencido`, `Interrumpido`.
- `FutexDespertar` con `nuevo_dueno` pasa la donación de los que siguen
  esperando a ese hilo. `FutexMover` despierta y mueve en un solo paso,
  comprobando el valor.

### Vuelta a usuario
`tareas::al_volver_a_usuario(marco)` (con interrupciones apagadas) repite
hasta que no quede nada: reprogramación pendiente, terminación pedida,
suspensión, cuota del grupo agotada, `avisos::al_volver_a_usuario`; después
carga el estado de usuario del hilo. Pasa por el estado quieto de RCU. La cuota
se mira con `Grupo::limitado_ahora`, que solo lee el reloj si algún grupo de la
cadena se quedó alguna vez sin ella.

### Llamadas al sistema (`nucleo/src/llamadas/tareas.rs`)
ProcesoCrear, ProcesoIniciar, ProcesoSalir, ProcesoTerminar,
ProcesoSimbolos, ProcesoInfo, ProcesoActual, HiloCrear, HiloIniciar,
HiloSalir, HiloCeder, HiloPrioridad, HiloAfinidad, HiloLeerEstado,
HiloEscribirEstado, HiloSuspender, HiloInfo, HiloActual, GrupoCrear,
GrupoLimite, GrupoTerminar, GrupoInfo, FutexEsperar, FutexDespertar,
FutexMover, FutexCompartido, ProcesoCargar, ProcesoDarManija. Derechos que
pide cada una: al principio de ese archivo.

Estas dos últimas son, con `ProcesoCrear`, `HiloCrear` y `ProcesoIniciar`, el
único mecanismo con que un programa arranca otro (en la biblioteca,
`lanzar`; D-017, E-002):
- `ProcesoCargar(proceso, memoria, desplazamiento, largo, *ProgramaCargado)`
  pide `ESCRIBIR` sobre el proceso y `LEER` sobre la memoria, rechaza un
  proceso terminado (`EstadoIncorrecto`), comprueba el destino antes de
  cargar y carga con `programas::cargar_en` (ver [programas](programas.md)),
  con la memoria cargada al grupo del proceso cargado.
- `ProcesoDarManija(proceso, manija, derechos) -> manija en ese proceso` pide
  `ESCRIBIR` sobre el proceso y `TRANSFERIR` sobre la manija, que se mueve
  con los derechos pedidos (`derechos::MISMOS` para no cambiarlos; si no son
  un subconjunto, `SinDerechos`): primero se agrega en la tabla del otro
  proceso y después se quita de la propia, así el objeto nunca queda sin
  manija en el medio. Si la manija cambió de objeto entre los dos pasos, se
  deshace todo (`ManijaInvalida`). Si falla, la manija sigue en la tabla
  propia con el mismo valor; nada vuelve en `rdx` (E-024).

### Lectura sin esperar para estadísticas
`Hilo::info_sin_esperar`, `Proceso::info_sin_esperar` (sin memoria residente),
`Proceso::hilos_sin_esperar`, `Grupo::hijos_sin_esperar`,
`Grupo::procesos_sin_esperar`, `Grupo::manijas_abiertas`, `Grupo::esta_terminado`,
`tareas::grupos_sin_esperar` y `tareas::procesos_sin_esperar` toman los
candados con `try_lock` y, si están tomados, dan `DebeEsperar`; copian las
listas reservando fuera del candado. Los usa [estadisticas](estadisticas.md).
### Pila sombra y canarios
- Cada hilo tiene `cet: CetHilo` (`tareas/pila_sombra.rs`, declaración
  [pila-sombra](pila-sombra.md)): `iniciar_usuario_con` crea la pila sombra
  de usuario (1 MiB) antes de arrancar el hilo; `preparar_muerte` la
  desmapea; el planificador guarda `U_CET`/`PL3_SSP` al sacar el hilo de la
  CPU (`guardar_de_cpu`) y los repone al entrar (`cargar_en_cpu`), y en
  `entrar_a` fija `PL0_SSP` al testigo de la pila del núcleo del hilo.
- `ContextoNucleo::nuevo` recibe el testigo de la pila sombra de la pila del
  núcleo del hilo (`PilaNucleo::token_sombra`); `comenzar` usa
  `contexto::cambiar_primero`.
- `planificador::cambiar` comprueba el canario al pie de la pila del hilo
  que sale, del que entra y de las IST de la CPU
  (`seguridad::canario::comprobar_al_cambiar`) antes de cambiar de contexto.
- Lista global de hilos para el volcado de fallos (`hilo::anotar`,
  `borrar_anotacion`, `para_cada_hilo_en_fallo`, que usa `try_lock` y nunca
  espera) y `Hilo::datos_volcado` (estado, CPU, rsp y tope de su pila).

## Se toca libremente
Constantes de rebanadas, periodos de equilibrio, holguras de temporizador y
el reparto de trabajo entre CPU, mientras se conserven los contratos de
arriba. El texto de los mensajes de pánico.

## No tocar sin revisar
- `planificador.rs#cambiar`: el orden es raíz y PCID, pila del núcleo en la
  TSS, estado vectorial (perezoso por CPU), FS y GS, depuración, puertos y
  SSBD, `huesped().al_sacar_de_cpu` del saliente y `al_poner_en_cpu` del
  entrante. El espacio viejo se suelta después, con interrupciones
  habilitadas (soltarlo hace trabajo de TLB).
- `planificador.rs#antes_de_entrar_usuario` y `#aplicar_puertos_y_ssbd`: ver
  los motivos arriba.
- `hilo.rs#inicio_hilo`: el hilo arrancado se sostiene a sí mismo (una
  referencia que suelta el recolector); `inicio_hilo` no vuelve nunca.
- `futex.rs#esperar`: los nodos viven en la pila de quien espera; nadie
  sale de la espera sin tomar la cubeta en la que está su nodo (que puede
  cambiar con `FutexMover`).
- `herencia.rs#ColaConDueno` y `depuracion.rs#validar`: ver los motivos.

## Dónde tener más cuidado
- **RFLAGS iniciales (E-008).** Todo hilo de usuario arranca con
  `banderas_seguras(0)`: solo IF y el bit reservado 1. `BANDERAS_USUARIO` es
  la máscara de lo que un programa puede elegir, nunca un valor inicial.
- **Lo que queda cargado en la CPU se anota siempre
  ([E-240](../errores/E-240.md)).** `cambiar` refresca las cachés de FS, GS y
  raíz huésped de la CPU y descarga los registros de depuración también cuando
  el hilo que sale ha muerto; lo único que un muerto se ahorra es guardar su
  propio estado.
- **Una expulsión corta un fallo de página del huésped
  ([E-239](../errores/E-239.md)).** `espera::interrumpido` la mira solo con el
  hilo en modo huésped, donde lo único que espera es un fallo que se repite
  solo. Cualquier otra espera no se entera.
- **Bases de FS y GS antes de arrancar (E-013).** Un hilo creado y sin
  arrancar acepta que se lean y fijen sus bases (`con_bases_sin_arrancar`);
  `arrancar` las toma con el mismo candado y son las del hilo en su primera
  instrucción. La biblioteca fija la base de FS de cada hilo antes de
  arrancarlo.
- Constantes calculadas al compilar ([E-004](../errores/E-004.md)): cada una lleva una comprobación `const` de su rango esperado; si la comprobación falla, se revisa el cálculo, no el rango.
- Orden de candados, de afuera hacia adentro: `Cerrojo` → cubetas de futex
  (por índice) → lista de hilos de un proceso → llave de herencia →
  `ColaEspera` / señales de objetos → `Hilo.planif` → colas de listos (por
  índice de CPU) → cola de temporizadores → hojas (cuotas de grupo, puertos
  del proceso). La lista de muertos no tiene candado.
- Nunca se duerme con un `Candado` tomado ni dentro de una lectura RCU
  (`bloquear` lo comprueba).
- Con un candado tomado no se resuelven fallos de página: la lectura de
  usuario falla y se reintenta sin el candado (futex).
- Un hilo que corre no se libera: lo sostiene su propia referencia hasta que
  el recolector la suelta, después de que otra CPU ya no esté sobre su pila.
- El integrador llama a `tareas::entrada_desde_usuario()` al principio de
  cada entrada al núcleo con marco de usuario (llamada al sistema,
  interrupción, excepción), antes de habilitar interrupciones: apaga DR7 del
  programa mientras corre el núcleo.

- El orden en `cambiar`: guardar el estado CET del hilo que sale después de
  `al_sacar_de_cpu` del huésped, comprobar canarios y recién ahí
  `contexto::cambiar`; `entrar_a` fija `PL0_SSP` antes de que el hilo pueda
  volver a usuario.
- La pila sombra de usuario se desmapea solo con interrupciones encendidas
  (`CetHilo::soltar` no hace nada con ellas apagadas: la suelta el objeto).
- **Un proceso terminado no conserva memoria.** Las manijas del proceso, de sus
  hilos o del espacio solo mantienen los objetos: código de salida, nombre,
  estado, tiempos y fallos de página contestan igual; leer o escribir su memoria
  da `NoEncontrado` (salvo la zona anfitriona que use otro proceso) y mapear en
  su espacio, `EstadoIncorrecto`. La memoria se suelta antes de `TERMINADO`, así
  que quien espera el fin la ve ya libre. Quien necesite leerla (el informe del
  fallo, un depurador por su canal de excepciones) lo hace antes de `terminar`.
- `Proceso::finalizar` corre en el último hilo que muere o en quien termina un
  proceso sin hilos vivos: con interrupciones y sin candados ni cerrojos de
  memoria, porque cerrar manijas y soltar el espacio toma cerrojos. Al morir el
  último hilo se marca `terminando` con la lista de hilos tomada: no arranca otro
  mientras se finaliza.
- Si un hilo no llega a arrancar, se suelta la pila sombra que se le acababa
  de crear: la zona anfitriona puede vivir más que su proceso
  ([E-241](../errores/E-241.md)).

## Pruebas
No hay pruebas automáticas ([D-038](../decisiones/D-038.md)). La prueba real
es el arranque en la máquina de César: `inicio` corre como primer proceso;
las mediciones de cada CPU (utilización, latencias, hilos listos) muestran
el planificador funcionando; un bloqueo o un invariante roto aparece como
pantalla de fallo completa.

Fecha de esta declaración: 2026-12-19; actualizada el 2026-12-22 y el 2026-12-23
(espacios de CPU ociosas, cuota al volver y memoria soltada al finalizar: está
escrito, sin probar en la máquina real).
La sección «seguridad» de `inicio` comprueba la pila sombra de usuario
de un hilo (`HiloPilaSombra`), el #CP de un hijo y los canarios al pie que
comprueba cada cambio de hilo.

Fecha de esta declaración: 2026-12-20.

## Lo que falta
Topología y reparto entre CPU desiguales: escrito el 2026-12-25, sin compilar ni probar.
- Un hilo nuevo no hereda la política de memoria de quien lo crea: empieza en `Cercana`.
- Procesadores que aparecen o se van con la máquina en marcha.
- Más de 256 CPU.
