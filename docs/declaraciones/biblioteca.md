---
id: biblioteca
tipo: declaracion
capa: pieza
codigo: usuario/biblioteca
depende_de: [comun, nucleo, reloj]
decisiones: [D-029, D-030, D-059, D-065]
errores: [E-048, E-264, E-288, E-437, E-478]
zonas_protegidas:
  - ruta: usuario/biblioteca/src/llamada.rs#syscall
    huella: ""
    motivo: "El ensamblador de `syscall0`…`syscall6` fija qué registros entran, salen y se destruyen según la convención de `comun::llamadas`; un registro mal declarado corrompe el programa entero sin avisar."
  - ruta: usuario/biblioteca/src/avisos.rs#nuvarok_entrada_aviso
    huella: ""
    motivo: "La entrada que ejecuta el núcleo al entregar un aviso: alinea la pila, llama a Rust y vuelve solo con `AvisoVolver`; depende del contrato de `MarcoAviso` (marco en `rdi`) y de que `r12` sobrevive a la llamada."
---

# biblioteca

La biblioteca nativa de Nuvarok para programas de modo usuario
(`usuario/biblioteca`, crate `biblioteca`). Es la capa fina sobre la interfaz
estable del núcleo (`comun::llamadas`, declarada en `nucleo`): no es la
personalidad Linux ni una biblioteca estándar. Es una de las piezas que corren
encima de la base ([D-029](../decisiones/D-029.md),
[D-030](../decisiones/D-030.md)); las personalidades y los programas pueden
usarla tal cual o ignorarla y llamar al núcleo por su cuenta.

Los programas la usan como `use biblioteca as nv;` y ven la interfaz del núcleo
como `nv::interfaz` (reexportación de `comun::llamadas`).

## Qué hace y qué promete

Código en `#![no_std]` con `alloc`, sin dependencias externas, para
`x86_64-unknown-none` (sin coma flotante por hardware). Cada `unsafe` es mínimo
y lleva su comentario `// SEGURIDAD:`.

### `llamada`
- `syscall0`…`syscall6` (`unsafe`): la instrucción `syscall` con la convención
  de la interfaz. Devuelven `Retorno { rax, rdx }`.
- Una función tipada por **cada** `Llamada`, con `Result<_, Error>`; punteros y
  largos salen de referencias y slices. Son `unsafe fn` las que tocan el código
  o la memoria del propio proceso: `hilo_iniciar`, `aviso_configurar`,
  `aviso_volver`, `rango_reparo`, `espacio_mapear`, `espacio_desmapear`,
  `espacio_proteger`, `espacio_operar`.
- Las llamadas que escriben en un búfer y pueden responder `BuferChico`
  (`canal_leer`, `canal_llamar`, `acpi_tabla`, `acpi_evaluar`,
  `efi_variable_leer`, `efi_variable_siguiente`) devuelven
  `ErrorBufer`, que además lleva lo que el núcleo dejó en `rdx`.
- `proceso_cargar(proceso, memoria, desplazamiento, largo)` (`ProcesoCargar`,
  devuelve `ProgramaCargado`) y `proceso_dar_manija(proceso, manija,
  derechos)` (`ProcesoDarManija`); en `manija`, `Proceso::cargar` y
  `Proceso::dar_manija(manija, derechos)`, que si el núcleo la rechaza
  devuelve el error y la manija sin cerrar (sigue siendo de este proceso).
- Las llamadas que no vuelven (`proceso_salir`, `hilo_salir`, `aviso_volver`)
  devuelven `!`; `energia_apagar` y `energia_reiniciar` devuelven el `Error`
  porque solo vuelven si fallan.

### `manija`
- `Manija`: dueña de una manija del núcleo; la cierra al soltarla. `duplicar`,
  `reemplazar`, `info`, `esperar`, `senalar`, `senalar_par`,
  `esperar_asincrono`, propiedades, `en_bruto`, `desde_bruto`,
  `soltar_sin_cerrar`.
- `Aparato::suscribir_eventos(recurso, puerto, clave)` (`AparatoEventos`) y
  `Aparato::suscribir_errores(puerto, clave)` (`AparatoErrores`),
  `Aparato::reinicio_propio(reiniciar)` (`AparatoReinicioPropio`, antes y después).
- `Recurso::pantalla()` (`PantallaObtener`) y
  `cambiar_pantalla(Some((memoria, desplazamiento, info)) | None)`
  (`PantallaCambiar`; `None` es la del firmware); en `llamada`,
  `pantalla_cambiar`.
- `Recurso::contadores_errores()` (`ErroresContadores`),
  `suscribir_errores(puerto, clave)` (`ErroresSuscribir`) y
  `estado_aer(direccion)` (`ErroresAer`); en `llamada`: `errores_contadores`,
  `errores_suscribir`, `errores_aer` y `aparato_errores`.
  Ranuras, BAR redimensionables y SR-IOV: `aparato_ranura`,
  `aparato_bar_tamano`, `aparato_virtuales`, y en `Aparato` `enumerar_ranura`,
  `mandar_ranura`, `tamanos_bar`, `cambiar_tamano_bar`, `virtuales`,
  `fijar_virtuales`.
- Un tipo por cada `TipoObjeto` (`Proceso`, `Hilo`, `Espacio`, `Memoria`,
  `Canal`, `Puerto`, `Evento`, `ParEventos`, `Temporizador`, `Interrupcion`,
  `Aparato`, `DominioDma`, `Fijacion`, `Grupo`, `Paginador`, `Recurso`,
  `Excepcion`, `Suspension`, `Contadores`, `MaquinaVirtual`,
  `ProcesadorVirtual`, `Respaldo`). Cada uno se comporta como `Manija` (`Deref`) y trae los
  métodos de sus llamadas; los objetos que se reciben como argumento van por
  referencia (`&Hilo`, `&Memoria`…).
- `Recurso` trae las variables de UEFI con nombres de texto:
  `variable_efi_leer` (datos y atributos, con búfer que crece),
  `variable_efi_escribir`, `variable_efi_borrar`, `variables_efi` (todas,
  como `VariableEfi { nombre, guid }` con `texto()`) y `variables_efi_info`.
- `Recurso::aspm(politica, &mut [EnlaceAspm]) -> Result<usize, Error>`
  (`EnergiaAspm`; la cantidad de enlaces, que puede pasar del largo dado) y
  `hibernacion_preparar`, `hibernacion_leer`, `hibernacion_terminar`
  (`HibernacionPreparar`, `HibernacionLeer`, `HibernacionTerminar`;
  declaración [hibernacion](hibernacion.md)).
- `Respaldo` (declaración [memoria](memoria.md)): `crear(&Recurso, &Puerto,
  clave, ranuras, prioridad)`, `tomar(&mut [PedidoRespaldo], &mut [u8]) ->
  usize` (tantos como quepan en los dos), `completar(&[ResultadoRespaldo],
  &[u8])`, `info()` y `retirar()`. Soltarlo con páginas guardadas las pierde.
  `Recurso` trae `respaldo_politica`, `respaldo_expulsar_proceso`,
  `respaldo_expulsar_grupo`, `respaldo_expulsar_todos` y `respaldo_excluir`; en
  `llamada`, una función `respaldo_*` por cada llamada 260 a 267.

### `acpi`
`AparatoAcpi` (`enumerar`, `abrir`, `desde`, `en_entrega`, `info`, `ruta`,
`hid`, `uid`, `duplicar`): `existe`, `argumentos`, `evaluar`, `evaluar_con` (plazo y capacidad; no repite el
método si el resultado no cabe), `dsm`, `funciones_dsm`; `recursos`, `mapear`
→ `RegistrosAcpi` (accesos comprobados), `memoria` (sin mapear), `puertos`, `interrupcion`,
`interrupcion_pin`, `asignar`, `desactivar`; `energia`, `despertar`,
`notificaciones`; `atender_espacio` → `Atencion` (`siguiente`, `esperar`,
`responder`); `registrar_pines`, `siguiente_cambio`, `disparar_pin`. `Valor`
es un valor de ACPI, `uuid` lo pasa del texto al orden de `ToUUID` y
`reposo_activo` lee `InfoReposoActivo`. La manija es `manija::EntregaAcpi`.

### `entrada`
- `programa!(principal)` define `_start(canal, base, entorno) -> !`. Primero
  fija el `EntornoDinamico` si `rdx` no es 0 (ver `dinamico`). Si `rdi` y `rsi`
  tienen la forma de un arranque con mensaje inicial, lee del canal el
  `MensajeInicial` y las `ManijaInicial`, le deja la manija del espacio propio
  al asignador, instala el bloque del hilo principal y arma el `Inicio`.
  Después llama a `principal(Inicio) -> i64`, corre los finalizadores de un
  programa dinámico (`dinamico::finalizar`) y termina el proceso con ese
  código (`ProcesoSalir`).
- Una incoherencia en el mensaje inicial (versión distinta, cantidades que no
  cuadran, falta el espacio propio) termina el programa con un pánico que dice
  qué se esperaba y qué llegó.
- `Inicio` da las manijas por papel (`proceso`, `hilo`, `espacio`,
  `grupo_raiz`, `recurso_raiz`, `registro_previo`, `volcado_previo`,
  `programas`), las toma
  (`tomar_*`) y conserva las de papel desconocido en `otras`.
  `con_pruebas`, `con_depuracion_red` y `particion_de_arranque` dicen cómo se arrancó.
  `tomar_papel(papel, nombre)` saca de `otras` la primera con ese papel (y
  ese nombre, si se da): así recibe un programa las manijas que le da quien
  lo lanza (`papel::CANAL`, `papel::RECURSO`…).

### `lanzar`
El único mecanismo con que un programa arranca otro (D-017, E-002); lo usan
`inicio` (para `politica-energia`, `administrador` y el programa de prueba
dinámico) y lo puede usar cualquier servicio.
- `lanzar_con(…, &Opciones { huesped })` hace lo mismo con un proceso con
  huésped en esa zona; `lanzar` es sin ella.
- `lanzar(grupo, nombre, programa: &Archivo, disponibles: &[Archivo],
  entregas: Vec<Entrega>) -> Result<Lanzado, Fallo>`: crea el proceso en
  `grupo`, que paga su memoria (`ProcesoCrear`); carga con `ProcesoCargar`
  el programa o, si pide intérprete (`PT_INTERP`, leído con
  `interprete_de`), el archivo de `disponibles` con ese nombre; crea el hilo
  `principal` (`HiloCrear`); arma su `MensajeInicial` (proceso, hilo y
  espacio propios; con intérprete, el programa con `papel::EJECUTABLE` y cada
  otro disponible con `papel::BIBLIOTECA`, con derechos de solo leer y pasar;
  después cada `Entrega { manija, papel, indice, nombre }` movida, en su
  orden); lo escribe en un canal nuevo, le da el otro extremo con
  `ProcesoDarManija` y arranca el hilo con `ProcesoIniciar` (`rdi` = canal,
  `rsi` = base), igual que el núcleo con `inicio`.
- `Archivo { nombre, memoria, desplazamiento, largo }` (`Archivo::entero`
  toma la memoria entera). Con intérprete, el programa tiene que empezar en
  el byte 0 de su memoria (si no, `ArgumentoInvalido`): se entrega entero.
- Un nombre vacío es `ArgumentoInvalido` antes de crear nada. Si algo falla
  después de crear el proceso, el proceso se termina sin haber corrido (con
  el error, negativo, como código) y las entregas se cierran: quien quiera
  conservar una manija entrega una copia.
- `Lanzado { proceso, hilo, cargado: ProgramaCargado, interprete, manijas }`;
  `Fallo { paso, error, detalle }` dice qué llamada falló y con qué.
- `bytes_mensaje(pagina_tiempo, base, &[(papel, indice, nombre)])` arma los
  bytes de un mensaje inicial (también lo usa el cargador dinámico para el
  programa que carga) y `leer_archivo(memoria)` lee una memoria entera. Los
  tamaños de `MensajeInicial` y `ManijaInicial` se comprueban al compilar
  contra los que lee `programa!`.

- `lanzar_con(…, &Opciones)`: lo mismo con `Opciones { huesped: Option<(u32,
  u32)> }`, que le da al proceso una zona huésped en esas ranuras; `lanzar` la
  llama con `Opciones::default()`.

### Programas de varios procesos
Un programa con huésped puede tener más procesos: `Proceso::crear_huesped(grupo,
nombre, &anfitrion, ranuras)` crea uno que comparte su zona anfitriona y su
tabla de manijas, y `hilo::crear_en(&proceso, nombre, pila, primero, cierre)`
pone en él un hilo de la biblioteca (`primero` arranca el proceso). Todos ven el
mismo código, las mismas variables y las mismas manijas:
- `Mutex`, `Condvar`, `Una`, `Semaforo` y `Local` valen entre ellos, con
  donación de prioridad: el dueño se nombra por una manija de la tabla común.
- El asignador y `memoria` mapean por el espacio del primero, en la zona común.
  Su manija sostiene ese espacio, así que sigue sirviendo cuando ese proceso
  termina.
- `hilo::crear` pone el hilo siempre en el primero, y falla si terminó.
- Un hilo desprendido libera su pila al terminar aunque sea el último de su
  proceso. Si al proceso lo terminan desde fuera, la pila y lo que tuviera
  tomado quedan así: se terminan haciendo que sus hilos salgan.
- Los rangos de reparo, los avisos y los puertos son de cada proceso.
- Un pánico termina el proceso de quien lo tuvo y el primero, después de correr
  todo lo registrado con `panico::al_morir(fn())` (hasta 16 funciones, en orden;
  contesta `false` si no cabe), que es donde el programa termina los demás y un
  módulo devuelve su aparato (sin tomar ningún `Mutex` ni reservar memoria). Un
  módulo con una función ahí no se descarga.

### `dinamico`
- Lo que el cargador dinámico le pasa a un programa enlazado con bibliotecas
  (`EntornoDinamico` de `comun::llamadas`, en `rdx` al arrancar; un
  static-pie recibe 0). `fijar` lo valida (versión, alineación potencia de
  dos de al menos 64, tamaño múltiplo de la alineación, puntero de hilo
  alineado) y termina con un pánico que dice qué no cuadra.
- `presente()`, `tp_principal()`, `tls() -> (tamaño, alineación)` (`(0, 64)`
  sin entorno), `tls_iniciar(tp)` (`unsafe`: copia las imágenes iniciales de
  TLS bajo `tp`), `finalizar()` (corre los finalizadores de todos los
  módulos una sola vez) y `RESERVA` (= `RESERVA_BLOQUE_HILO`, 512 bytes; una
  comprobación al compilar exige que el bloque del hilo quepa).

### `memoria`
- `#[global_allocator]` propio. Hasta 32 KiB, 12 clases de tamaño (16 B a
  32 KiB, potencias de dos) con listas libres, que salen de regiones de 1 MiB
  (`MemoriaCrear` + `EspacioMapear`); se reutilizan y no se devuelven al núcleo.
  Cada clase tiene su `sinc::Mutex` en su propia línea de caché (2026-12-23).
- De 32 KiB a 4 MiB, cada bloque es un mapeo propio en tamaños escalonados
  (cuatro por cada potencia de dos: 40, 48, 56, 64, 80 KiB…). Al liberarlo queda
  mapeado para la próxima reserva de ese tamaño, hasta 16 MiB por proceso; si se
  pasa, se desmapean primero los más grandes de otros tamaños (2026-12-23, sin
  probar en la máquina real). Más de 4 MiB se mapea y se desmapea cada vez.
- `alloc_zeroed` pone en cero lo reutilizado; solo un mapeo recién hecho ya viene
  en ceros. Alineaciones de hasta 4096.
- `mapear`, `mapear_en`, `desmapear`, `proteger`, `mapear_anonima` (con
  `Region`, que se desmapea al soltarla), `fijar_espacio`.
- No se define `alloc_error_handler` (no es estable): se usa el manejador por
  defecto, que termina con pánico.

### `sinc`
- `Mutex<T>` sobre futex: 0 libre, 1 tomado, 2 con esperas; quien lo toma
  publica su hilo como dueño y los que esperan lo pasan a `FutexEsperar` para la
  herencia de prioridad; si el núcleo no acepta a ese dueño (terminó, o ya cambió
  y haría un círculo), esperan sin él ([E-264](../errores/E-264.md)). Nunca reserva memoria. `Condvar`, `Una<T>`,
  `Semaforo`. `Condvar` cuenta los hilos que esperan: avisar sin ninguno no entra
  al núcleo. Quien espera se anota antes de leer la secuencia y quien avisa la
  cambia antes de mirar la cuenta, todo `SeqCst`; ese orden evita perder un aviso.

### `energia`
Eventos de energía repartidos entre los hilos de un proceso
([E-048](../errores/E-048.md)). El núcleo los entrega por proceso (una
suscripción y una máscara que se limpia al leerla), así que lo hace una
**central** por proceso: `energia::iniciar_desde(&mut Inicio)` toma del mensaje
inicial el recurso de energía (`papel::RECURSO`, nombre `energia`), se suscribe
y crea el hilo «energia», que lee la máscara y la entrega a los **oyentes**
(`energia::oyente(nombre)`, uno por manejador). Cada oyente tiene su propio
evento (`SENALADO`) para observarlo en el puerto del manejador con
`modo_espera::NIVEL`, `leer()` (lo que llegó: `SUSPENDIENDO` y `REANUDADO`; limpia
el evento), `confirmar()` y `anotar_reanudado(retomado, fallido)`, y `informe()`
(`InformeEnergia`, 40 bytes: suscrito, suspensiones, reanudaciones, retomados,
fallidos; `a_bytes` y `desde_bytes` para llevarlo en mensajes). Sin recurso
en el mensaje no hay central y `oyente` da `NoEncontrado`.
- La conformidad del núcleo con una suspensión es la lectura siguiente a
  haber leído `SUSPENDIENDO`. La central la da por el proceso solo cuando
  todos los oyentes llamaron a `confirmar`, con un plazo de 4 s; si alguno no
  lo hizo lo nombra en pantalla y **no** lee otra vez, para que el núcleo
  cancele la suspensión a los 5 s.
- Un oyente que se suelta deja de contar para la conformidad.
- `energia::temperatura_mc()` pide con ese recurso la temperatura del procesador que el núcleo
  ya lee, en milésimas de °C; `NoSoportado` si no la tiene.

### `hilo`
- El bloque del hilo principal va en `dinamico::tp_principal()` si el
  programa es dinámico (el cargador reservó ahí 512 bytes en cero, con el TLS
  debajo) y en una variable estática si no.
- `crear(nombre, pila_bytes, cierre)` mapea la pila con una página de guarda
  debajo y el bloque del hilo en la cima; en un programa dinámico, el bloque
  queda alineado a la alineación del TLS, los bloques de TLS justo debajo
  (`dinamico::tls_iniciar`) y la pila debajo de ellos. Fija la base de FS del hilo con la
  propiedad `BASE_FS` (no se usa `wrfsbase`), y lo arranca. `HiloUnido::unir`
  espera `TERMINADO`, lee el código y libera la pila; si se suelta sin unir, el
  hilo libera su propia pila al terminar.
- `dormir`, `dormir_hasta`, `ceder`, `id`, y `Local<T>` (almacenamiento local de
  hilo, 32 ranuras, con destructores al terminar el hilo).
- Los hilos que no crea la biblioteca no tienen bloque propio y no pueden usar
  `Mutex`, `Local` ni `crear`.

### `tiempo`
- Lee la `PaginaTiempo` sin entrar al núcleo con el protocolo de secuencia
  (repite si la secuencia es impar o cambió) y `rdtsc`; si `tsc_confiable` es 0
  (se mira antes de leer el TSC y lo demás) o no hay página, usa `RelojMonotonico` y `RelojPared`.
- `monotonico`, `pared`, `Instante`, `Duracion`, `plazo_en`, y `FechaHora`
  (ns desde 1970 ↔ fecha y hora con calendario gregoriano propio).

### `avisos`
- `registrar` (una función Rust por proceso), `activar` (en cada hilo, con pila
  alterna propia), `instalar`, `quitar`, máscaras, `SinAvisos`, `enviar`,
  `enviar_proceso`, `pendientes`, `tomar`. La entrada en ensamblador llama a la
  función registrada con el `MarcoAviso` y vuelve con `AvisoVolver`.

### `estadisticas`
Métodos de `Recurso` para recorrer y leer el árbol de estadísticas del
núcleo: `estadisticas_listar`, `estadisticas_leer` (`Valor`: `Nada`,
`Entero`, `Texto`, `Lista`), `estadisticas_leer_natural`,
`estadisticas_leer_entero` y `estadisticas_recorrer`. Repiten la llamada ante
`DebeEsperar` (cediendo) y agrandan el búfer ante `BuferChico`. En `llamada`:
`estadisticas_listar` y `estadisticas_leer`. Ver [estadisticas](estadisticas.md).

### Transporte del depurador
`Recurso::depuracion_conectar(modo) -> TransporteDepuracion` (pide un recurso
`Depuracion`; pasa búfer de clave nulo y capacidad 0),
`Recurso::depuracion_conectar_red(modo) -> (TransporteDepuracion, clave)`
(con `modo_depurador::RED`: solo con la opción de arranque
`depuracion_red=<clave>`, si no `NoEncontrado`; devuelve la clave en un
`Vec<u8>`) y `TransporteDepuracion::intercambiar(entrada, salida,
espera_ns) -> (bytes de salida, bytes de entrada tomados)`; tipo de objeto 23
en `tipo_desde_u32`. En `llamada`: `depuracion_conectar`,
`depuracion_conectar_red` y `depuracion_intercambiar`. Ver
[depurador](depurador.md).

### `consola`, `canal`, `puerto`
- `consola`: `escribir`, `print!`, `println!`, `eprint!`, `eprintln!` (los de
  error salen en rojo), colores ANSI. El texto con formato se arma en un búfer
  de pila y se entrega al núcleo de una vez. `tamano() -> (columnas, filas)`
  de la región donde se escribe, sin la barra (`ConsolaInfo`).
- `canal`: mensajes con `Vec<u8>` y manijas con dueño; enviar copias
  (`escribir_duplicando`) o mover (`escribir_moviendo`, que devuelve las manijas
  si falla); llamadas con respuesta que manejan solas el identificador de
  transacción (`llamar`, `esperar_peticion`, `responder`); `esperar_excepcion`.
  Los mensajes de hasta 1 KiB, con su identificador, pasan por la pila; los
  mayores, por memoria a su medida, sin ponerla antes en cero. `datos` mide lo que
  llegó, no la capacidad pedida. La copia por la que se leyó un mensaje se deja en
  cero, porque los servicios que reciben claves solo pueden borrar `datos`.
- `puerto`: `esperar_paquetes`, `esperar_uno`, `esperar_varios`, `encolar`,
  `observar`, `cancelar_espera`.

### Pánico
Imprime hilo, archivo, línea, columna y mensaje en rojo con `ConsolaEscribir`,
sin reservar memoria, y termina el proceso con código -1.

### Ancla
`Recurso::{ancla_info, ancla_levantar}` (proceso `None` = el que llama) y
`Recurso::{msr_leer, msr_escribir}`, con sus funciones en `llamada` (270 a 273).
Ver [nucleo-ancla](nucleo-ancla.md).

### Seguridad y pila sombra
- `llamada`: `seguridad_leer`, `seguridad_suscribir`, `seguridad_info`,
  `seguridad_probar` y `hilo_pila_sombra` (llamadas 242 a 246).
- `Recurso::{seguridad_leer, seguridad_suscribir, seguridad_info,
  seguridad_probar, seguridad_volcado_prueba}` y `Hilo::pila_sombra`.
- `biblioteca::volcado` reexporta `comun::volcado` para leer el volcado
  previo ([volcado](volcado.md)).
- Los hilos de la biblioteca no hacen nada para tener pila sombra: el núcleo
  la crea al arrancar cada hilo. La entrada de avisos
  (`nuvarok_entrada_aviso`) llama a `AvisoVolver` desde el marco más externo;
  el núcleo busca su testigo hacia arriba ([pila-sombra](pila-sombra.md)).
- Un programa que reemplace su pila a mano o salte sin `ret` (corrutinas,
  `longjmp`) debe usar las instrucciones de pila sombra o recibirá #CP.

**`medir`** ([medicion](medicion.md)): `sesion` (el número de la grabación en curso, 0 apagada, que se lee en `PaginaTiempo.medicion`; 2026-12-29, sin probar en la máquina real), `activa`, `anotar`, `hito`, `Tabla` (veces, total y máximo por lugar), `contadores` y `contador`. `Canal` mide solo, para todos los servicios, cuánto pasa entre leer una petición y contestarla; la operación es el primer `u32` de todo protocolo. Los nombres de los servicios se vuelven a decir en cada grabación. Apagada cuesta una lectura atómica.

`Canal::pedir_sin_respuesta` manda una petición que nadie espera (identificador `SIN_RESPUESTA`); quien la atiende no la contesta.
Para mandar sin perder datos: `Canal::escribir_esperando` en quien puede esperar; `canal::Buzon` y `vaciar_buzones` (antes de dormir, con una clave del puerto solo para eso) en un servicio que no. El buzón guarda hasta 4096 mensajes. ([E-288](../errores/E-288.md); 2026-12-23, escrito, sin probar en la máquina real).

## Se toca libremente
- Los cuerpos de las funciones, mientras cumplan la interfaz de
  `comun::llamadas` y lo que promete esta declaración.
- Los tamaños de las clases del asignador, de las pilas predeterminadas y de los
  búferes de lectura, mientras sigan siendo coherentes entre sí.

## No tocar sin revisar
- `llamada.rs#syscall`: el ensamblador de las llamadas.
- `avisos.rs#nuvarok_entrada_aviso`: la entrada de avisos.

## Dónde tener más cuidado
- **`energia`: mientras un proceso tenga la central, el núcleo lo cuenta como
  receptor de eventos de energía.** Si `politica-energia` no corre, el botón de
  encendido ya no apaga en orden por sí solo (el núcleo lo hace solo cuando
  ningún programa escucha) mientras haya manejadores suscritos.
- **Lo que la biblioteca supone de la interfaz y el núcleo debe cumplir:**
  - Un objeto de memoria sigue vivo mientras tenga mapeos aunque se cierre su
    manija (la biblioteca cierra la manija justo después de mapear).
  - `EspacioProteger` acepta permisos 0 (página de guarda).
  - Los valores numéricos de propiedades (`BASE_FS`, `BASE_GS`, `ID`,
    `CODIGO_SALIDA`, `PROPIEDAD_EXCEPCION_*`) viajan como 8 bytes; escribir
    `BASE_FS` del propio hilo o de un hilo sin arrancar surte efecto de
    inmediato.
  - El largo de las máscaras de CPU (`HiloAfinidad`, `InterrupcionAfinidad`) se
    pasa en bytes.
  - `AvisoMascara` y `AvisoPendientes` devuelven la máscara en `rdx` (con
    `rax = 0`), porque usa los 64 bits y en `rax` se leería como error (E-017).
  - `DominioFijar` tiene siete datos y la convención solo seis registros: la
    biblioteca empaqueta `permisos` (bits 0 a 7), las opciones `FIJAR_*` (bits 8
    a 31) y la capacidad de `direcciones_bus` (bits 32 a 63) en el quinto
    argumento y manda el puntero a las direcciones en el sexto. La interfaz y el
    núcleo deben decidir esto juntos.
  - `CanalLlamar` devuelve `BuferChico` con el mismo `rdx` que `CanalLeer`
    (`(manijas << 32) | bytes`).
  - El primer programa recibe `rdi` = canal con el `MensajeInicial` y `rsi` =
    base de carga; la biblioteca solo lee el canal si la base está alineada a
    página y contiene a `_start`. `rdx` es 0 o la dirección de un
    `EntornoDinamico`: el núcleo arranca los hilos con `rdx` en 0.
- **Un programa dinámico tiene dos bibliotecas**: la suya y la del cargador
  dinámico, cada una con su asignador y sus candados. Las funciones del
  `EntornoDinamico` son código del cargador que corre con el bloque de hilo
  del programa: no pueden reservar memoria ni tomar candados.
- **Los estáticos que son uno por proceso están en `compartido.rs`.** Un módulo de
  [controlador](controlador.md) lleva su copia de esta biblioteca y usa los del programa que
  lo cargó. Un estático nuevo con estado del proceso va ahí; suelto, cada módulo
  tendría el suyo.
- `tiempo::por_pagina()` dice si los relojes se leen de la página de tiempo o
  por llamada al núcleo (la usa `inicio` para explicar la contabilidad, E-020).
- La lectura de la página de tiempo y el cálculo de nanosegundos deben cambiar
  junto con `nucleo/src/reloj/pagina_tiempo.rs` (ver `reloj`).
- En el asignador, el candado de `REGION` se toma con el de una clase tomado,
  nunca al revés, y los bloques guardados se desmapean sin ningún candado.
- El asignador y `Mutex` se usan antes que casi todo lo demás: no pueden
  reservar memoria ni depender de nada que la reserve. Un manejador de avisos
  que tome un `Mutex` o reserve memoria puede bloquear al hilo que interrumpió.
- El bloque del hilo (`fs:[0]` = su propia dirección) lo usan `Mutex` (hilo
  dueño), `Local`, el pánico y las pilas alternas de avisos.

## Pruebas
Las comprobaciones automáticas son opcionales y vienen apagadas
([D-038](../decisiones/D-038.md)). La prueba real es el arranque: el programa
`inicio`, escrito sobre esta biblioteca, ejercita cada mecanismo (consola,
asignador, hilos, sincronización, tiempo, canales, puertos, avisos) y muestra
el resultado en pantalla.
