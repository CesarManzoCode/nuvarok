---
id: objetos
tipo: declaracion
capa: base
codigo: nucleo/src/objetos/
depende_de: [nucleo, sinc, reloj, tareas, avisos, hibernacion, llamadas, seguridad]
decisiones: [D-016, D-029, D-031, D-035, D-045]
errores: [E-238]
zonas_protegidas:
  - ruta: nucleo/src/objetos/senales.rs#lista
    huella: ""
    motivo: "Lista intrusiva de observadores con punteros crudos a nodos que viven en la pila de un hilo o dentro de un `Arc`; un error es un uso de memoria liberada dentro de una interrupción."
  - ruta: nucleo/src/objetos/puerto.rs#esperas
    huella: ""
    motivo: "El puerto encola sin pedir memoria desde interrupciones y avisos de señales: la reserva de lugar, las banderas `activa` y `en_cola` y el orden de candados sostienen esa garantía."
  - ruta: nucleo/src/objetos/canal.rs#cementerio
    huella: ""
    motivo: "Vacía colas de canales cerrados sin recursión: un mensaje puede llevar canales con más mensajes en cadena sin fin."
---

# objetos

Objetos del núcleo, sus señales, las manijas que los nombran y los objetos de
comunicación (canales, puertos, eventos, temporizadores, recursos y
excepciones). Investigación de base:
[I-011](../investigacion/externa/I-011.md) (secciones 2, 3 y 4).

## Qué hace y qué promete

Se construye según [D-029](../decisiones/D-029.md) con principios de Zircon,
NT, seL4, epoll e IOCP y sin su código ([D-045](../decisiones/D-045.md)). Nada
es propio de Linux ([D-031](../decisiones/D-031.md)); la personalidad Linux
arma sobre esto sus descriptores, epoll y señales
([D-016](../decisiones/D-016.md)). Los errores vuelven completos al programa
([D-035](../decisiones/D-035.md)).

### Objeto (`objetos::Objeto`)
- `trait Objeto: Any + Send + Sync`: `tipo()`, `id()`, `senales()`,
  `id_relacionado()` (0), `al_cerrar_ultima_manija()` (nada),
  `derechos_por_defecto()`.
- `nuevo_id() -> u64`: nunca se repite.
- `como::<T>(Arc<dyn Objeto>) -> Result<Arc<T>, Error>` (`TipoIncorrecto`).
- Dos contadores, como NT: las referencias de `Arc` deciden cuándo se libera
  la memoria; la cuenta de manijas (guardada en las `Senales` del objeto, con
  `abrir_manija` y `cerrar_manija`) decide cuándo se llama a
  `al_cerrar_ultima_manija`. Una manija en un mensaje en vuelo
  (`ManijaEnVuelo`) cuenta como abierta.
- `senales_de_usuario(tipo)`: lo que `ObjetoSenalar` puede cambiar (las ocho de
  usuario; además `SENALADO` en eventos y pares de eventos).
- `par_de(&objeto)`: el otro extremo de un canal o par de eventos
  (`NoSoportado` si no tiene, `ParCerrado` si ya no existe).

### Señales (`objetos::senales`)
- `Senales::new(iniciales)` (const), `estado()`, `cambiar(limpiar, poner)`,
  `activar`, `limpiar`, `pulsar` (actividad sin cambio de estado),
  `esperar(mascara, plazo)`, `esperar_modo(mascara, plazo, Interrumpible)`.
- `unsafe agregar_observador(&Observador) -> u32` y `quitar_observador(&Observador) -> bool`.
  `Observador::para_cola(mascara, &ColaEspera)` despierta la cola cuando alguna
  señal pedida está activa.
- `esperar_varios(&[&Senales], &[u32], plazo, modo) -> Result<usize, Error>`:
  hasta 8 objetos sin memoria dinámica; hasta `MAX_ESPERA_VARIOS` (64).
- Todos los cambios de estado se hacen con el candado de la lista tomado: cada
  observador ve las transiciones exactas y en orden.

### Manijas (`objetos::manijas`)
- Manija = `generacion << 20 | indice`; generación 1..=4095; hasta 2^20
  ranuras; 0 nunca es manija. Una ranura que agota sus generaciones se retira,
  y solo si no queda otra vuelve a usarse, desde la 1 y empezando por la que
  lleva más tiempo retirada.
- Las ranuras van en bloques de 128, una página cada uno: la tabla crece hasta
  el tope sin pedir memoria contigua, que el montón da hasta 4 MiB
  ([E-238](../errores/E-238.md)). Un bloque no se devuelve hasta cerrar la
  tabla.
- `TablaManijas::new()` (const, sin grupo) y `con_grupo(Arc<Grupo>)` (cada
  manija abierta se carga con `Grupo::cargar_manijas`).
- `agregar`, `obtener`, `obtener_como::<T>(manija, derechos)` (errores en orden
  `ManijaInvalida`, `TipoIncorrecto`, `SinDerechos`), `obtener_con`, `quitar`
  (quita y cierra), `duplicar` (requiere `DUPLICAR`), `reemplazar` (atómico),
  `info`, `cantidad`.
- Una tabla puede ser de varios procesos (`PROCESO_MANIJAS_COMPARTIDAS`):
  nace con un usuario; `sostener` suma uno (`EstadoIncorrecto` si ya se cerró)
  y `dejar_de_sostener` lo quita y, con el último, cierra todas y no admite
  más. Las manijas las paga el grupo con que se creó la tabla.
- Mensajes: `sacar_para_mensaje(&[ManijaEnMensaje], prohibidos)` (todas o
  ninguna; `TRANSFERIR`, y `DUPLICAR` para `MANIJA_DUPLICAR`; tipo pedido;
  sin repetidas; nunca el propio canal ni su par), `poner_en_vuelo` (todas o
  ninguna, devuelve las manijas si falla) y `retirar_en_vuelo` (deshace sin
  pedir memoria).
- Los derechos solo se reducen: `MISMOS` conserva; otro valor debe ser un
  subconjunto (`SinDerechos`). Esa regla es `manijas::reducir`, visible en el
  núcleo para que `ProcesoDarManija` la aplique igual que los mensajes.
- Lecturas con candado de lectores; ningún objeto se cierra con el candado tomado.
- El índice de la manija se acota contra ejecución especulativa
  (`llamadas::acotar_indice`).

### Canales (`objetos::canal`)
- `Canal::crear_par()`, `par()`, `reservar_envio(largo, manijas, grupo) -> ReservaEnvio`,
  `ReservaEnvio::{prohibidos, enviar, llamar}`, `leer(capacidad, capacidad_manijas) -> Lectura`
  (`Lectura::{mensaje, mensaje_mut, confirmar}`; soltarla sin confirmar
  devuelve el mensaje al frente) y `escribir_nucleo(bytes, manijas)`.
- Cola por extremo: `MAX_MENSAJES_COLA` (1024) mensajes y `MAX_BYTES_COLA`
  (4 MiB) contados con `COSTO_FIJO` (64) + bytes + `COSTO_MANIJA` (16) por
  manija, cargados al grupo del proceso que escribe hasta que el mensaje se
  lee o se descarta. Llena: `DebeEsperar` y el escritor pierde `ESCRIBIBLE`.
- Escribir: reserva lugar, saca manijas, pone el mensaje. Si el par se cerró
  entre medio, el mensaje se descarta (sus manijas se cierran) y vuelve `ParCerrado`.
- Leer: si no cabe, `BuferChico` sin consumir. Cola vacía: `ParCerrado` si el
  par se cerró, si no `DebeEsperar`.
- Par cerrado: el otro extremo recibe `PAR_CERRADO`, pierde `ESCRIBIBLE` y
  sus llamadas pendientes terminan con `ParCerrado`; lo encolado se sigue
  leyendo. Las llamadas del extremo que se cierra terminan con `Cancelado`.
- `CanalLlamar`: identificador de transacción del núcleo (bit 31) en los 4
  primeros bytes; la respuesta con ese identificador va directo a quien llamó.
- Un extremo sin manijas guardado por el núcleo (canales de excepciones)
  avisa al par cuando se libera.

### Puertos (`objetos::puerto`)
- `Puerto::nuevo()`, `encolar(Paquete)` (sin memoria dinámica: desde
  interrupciones; `SinRecursos` sin lugar), `encolar_usuario` (crece hasta
  `MAX_PAQUETES`), `reservar(clave, tipo) -> Arc<ReservaPaquete>`
  (`ReservaPaquete::{encolar(estado, datos), retirar, clave, puerto, activa}`;
  encolar una reserva no pide memoria; soltarla la retira),
  `esperar_asincrono(objeto, clave, mascara, modo)`, `cancelar_esperas(clave)`,
  `esperar(capacidad, plazo)` (lote de hasta `MAX_LOTE`), `esta_cerrado()`
  (ya no tiene manijas: quien guarda un `Arc<Puerto>` para avisar lo usa
  para soltarlo).
- Modos: `UNA_VEZ` (se retira al entregarse), `NIVEL` (se reevalúa al sacar y
  se vuelve a encolar si sigue activo), `BORDE` (al pasar de inactivo a
  activo), `ACTIVIDAD` (cada activación, aunque ya estuviera activa). Todos
  encolan al registrarse si alguna señal pedida ya está activa. Un paquete
  todavía en cola acumula señales (`datos[0]`) y cuenta (`datos[1]`).
- Sacar paquetes mide con el candado cuántos hay, reserva la memoria sin él y
  vuelve a tomarlo; un puerto sin nada no reserva. Las esperas de una vez y
  las reservas que se entregan se sueltan sin el candado del puerto.
- Puertos que observan puertos: sin ciclos (`ArgumentoInvalido`) y cadenas de
  hasta `MAX_ANIDAMIENTO` (4) puertos (`FueraDeRango`).
- Cerrar la última manija cancela todas las esperas y descarta los paquetes.

### Eventos, temporizadores, recursos y excepciones
- `Evento::nuevo()`, `Evento::con_senales(iniciales)`; `ParEventos::crear_par()`,
  `par()`; cerrar un lado da `PAR_CERRADO` al otro (una sola vez).
- `TemporizadorUsuario::nuevo(Option<(Arc<Hilo>, numero)>)`, `armar(plazo, holgura)`
  (limpia `VENCIDO`), `cancelar`. Al vencer: `VENCIDO` y, si avisa,
  `avisos::enviar(hilo, numero, id del temporizador, 0)` desde la interrupción.
- `Recurso::raiz()` (único), `tipo_recurso()`, `permite(tipo)`, `derivar(tipo)`
  (del raíz cualquiera, de uno derivado solo el mismo); `recurso::tipo_desde(u32)`;
  `recurso::exigir(manija, TipoRecurso)` en el proceso actual (`SinDerechos`
  si es de otra parte); devuelve el recurso. Al cerrarse la última manija de
  un recurso avisa a la hibernación (`hibernacion::recurso_cerrado(id)`): si
  con él se preparó una imagen sin terminar, el núcleo la cancela.
  `TipoRecurso::Seguridad` (13) da el registro de seguridad y las pruebas de
  protección ([seguridad](seguridad.md)).
- `objetos::Excepcion::nueva(hilo, avisos::Excepcion, oportunidad)`,
  `resuelta`/`fijar_resuelta`, `oportunidad`, `hilo`, `datos`. Al cerrarse su
  última manija activa `SENALADO` (el hilo detenido sigue).

### Derechos por defecto
- Canal: `DUPLICAR|TRANSFERIR|LEER|ESCRIBIR|ESPERAR|SENALAR|SENALAR_PAR|LEER_PROPIEDADES|ESCRIBIR_PROPIEDADES`.
- Puerto: los del canal sin `SENALAR_PAR`.
- Evento: `DUPLICAR|TRANSFERIR|ESPERAR|SENALAR|LEER_PROPIEDADES|ESCRIBIR_PROPIEDADES`; par de eventos, además `SENALAR_PAR`.
- Temporizador: `DUPLICAR|TRANSFERIR|ESPERAR|ESCRIBIR|LEER_PROPIEDADES|ESCRIBIR_PROPIEDADES`.
- Recurso: `DUPLICAR|TRANSFERIR|LEER_PROPIEDADES`.
- Excepción: `TRANSFERIR|ESPERAR|LEER_PROPIEDADES|ESCRIBIR_PROPIEDADES`.

### Estadísticas
`recurso::tipo_desde(16)` es `TipoRecurso::Estadisticas`, el recurso que
exigen `EstadisticasListar` y `EstadisticasLeer`.
`TablaManijas::cantidad_sin_esperar()` cuenta las manijas con `intentar_leer`
y da `DebeEsperar` si la tabla está tomada. Ver [estadisticas](estadisticas.md).

## Se toca libremente
Los cuerpos de las funciones mientras cumplan estos contratos; los límites
(`MAX_MENSAJES_COLA`, `MAX_BYTES_COLA`, `MAX_PAQUETES`, `MAX_ESPERAS`,
`MAX_LOTE`, `MAX_LLAMADAS`) y la capacidad inicial de un puerto.

## No tocar sin revisar
- `senales.rs#lista`: un observador registrado no se mueve ni se libera hasta
  quitarlo; los avisos y los cambios de estado van con el candado de la lista;
  `quitar_observador` garantiza que ningún aviso a ese nodo sigue en curso.
- `puerto.rs#esperas`: siempre `ranuras.capacity() >= registros + reservas`;
  `activa` y `en_cola` cambian con el candado del puerto; una espera activa
  está en `registros`, por eso el aviso puede armar un `Arc` desde el puntero;
  quien la retira quita el observador después de soltar el candado del puerto;
  nada que pueda ser la última referencia de una reserva se suelta con el
  candado tomado.
- `canal.rs#cementerio`: los extremos cerrados se encadenan con
  `siguiente_cementerio`; una sola llamada vacía (bandera `vaciando` bajo el
  candado del cementerio); las llamadas pendientes terminan con el candado de
  su extremo tomado, en el mismo tramo en que salen de la lista.

## Dónde tener más cuidado
- Orden de candados: `ANIDAMIENTO` (solo al registrar un puerto en otro) →
  señales de un objeto → candado interno de un puerto → señales de ese puerto
  → (siguiente puerto…); estado de un extremo de canal → señales de
  cualquiera de los dos extremos → cola de espera de una llamada; temporizador
  `aviso` → estado de avisos del hilo; cementerio → enlace de un extremo. Las
  copias a usuario nunca van con un candado tomado.
- `al_cerrar_ultima_manija` corre sin candados y sin dormir.
- Suposiciones sobre otras piezas: `ColaEspera::nueva()`; `esperar_mientras`
  anota al hilo en la cola antes de evaluar la condición (un aviso que llega
  entre la condición y el sueño no se pierde) y `despertar_todos` se puede llamar
  desde una interrupción y con candados tomados; `Grupo::cargar_manijas`,
  `descargar_manijas`, `cargar_memoria` y `descargar_memoria` no duermen.

- Ningún `Vec` del núcleo pasa de 4 MiB: una lista cuyo tope mida más va por
  bloques ([E-238](../errores/E-238.md)).

## Pruebas
`inicio` crea canales y se pasa manijas entre dos procesos (movidas y
duplicadas, con menos derechos), llena una cola hasta `DebeEsperar`, lee con
búfer chico (`BuferChico` y luego el mismo mensaje), cierra un extremo con
mensajes pendientes (el otro los sigue leyendo y ve `PAR_CERRADO`), hace
`CanalLlamar` con respuesta y con plazo vencido, registra esperas en los cuatro
modos sobre un evento y un puerto que observa otro puerto, intenta un ciclo de
puertos, y arma temporizadores con y sin aviso. Muestra en pantalla el
resultado de cada paso. La sección «modo huésped» abre un millón de manijas en
una tabla y comparte una entre procesos.


Fecha de esta declaración: 2026-12-19; actualizada el 2026-12-23 (sacar paquetes:
está escrito, sin probar en la máquina real).
