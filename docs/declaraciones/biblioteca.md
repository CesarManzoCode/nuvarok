---
id: biblioteca
tipo: declaracion
capa: pieza
codigo: usuario/biblioteca
depende_de: [comun, nucleo, reloj]
decisiones: [D-029, D-030]
errores: []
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
- Las llamadas que no vuelven (`proceso_salir`, `hilo_salir`, `aviso_volver`)
  devuelven `!`; `energia_apagar` y `energia_reiniciar` devuelven el `Error`
  porque solo vuelven si fallan.

### `manija`
- `Manija`: dueña de una manija del núcleo; la cierra al soltarla. `duplicar`,
  `reemplazar`, `info`, `esperar`, `senalar`, `senalar_par`,
  `esperar_asincrono`, propiedades, `en_bruto`, `desde_bruto`,
  `soltar_sin_cerrar`.
- `Proceso::dar_manija(manija, derechos)` (`ProcesoManijaDar`; si falla
  devuelve la manija recuperada) y `Aparato::suscribir_eventos(recurso,
  puerto, clave)` (`AparatoEventos`).
- Un tipo por cada `TipoObjeto` (`Proceso`, `Hilo`, `Espacio`, `Memoria`,
  `Canal`, `Puerto`, `Evento`, `ParEventos`, `Temporizador`, `Interrupcion`,
  `Aparato`, `DominioDma`, `Fijacion`, `Grupo`, `Paginador`, `Recurso`,
  `Excepcion`, `Suspension`, `Contadores`, `MaquinaVirtual`,
  `ProcesadorVirtual`). Cada uno se comporta como `Manija` (`Deref`) y trae los
  métodos de sus llamadas; los objetos que se reciben como argumento van por
  referencia (`&Hilo`, `&Memoria`…).
- `Recurso` trae las variables de UEFI con nombres de texto:
  `variable_efi_leer` (datos y atributos, con búfer que crece),
  `variable_efi_escribir`, `variable_efi_borrar`, `variables_efi` (todas,
  como `VariableEfi { nombre, guid }` con `texto()`) y `variables_efi_info`.
- `Grupo::cargar_programa(memoria, desplazamiento, largo, nombre, adjuntas)
  -> Proceso` (`ProgramaCargar`): envía una copia de cada manija de
  `adjuntas` (`canal::Adjunto`), así que quien carga conserva las suyas pase
  lo que pase; si quiere que solo el programa tenga una, suelta la suya
  después. `llamada::programa_cargar(grupo, &ArgumentosPrograma)` es la
  llamada en bruto.

### `entrada`
- `programa!(principal)` define `_start(canal, base) -> !`. Si `rdi` y `rsi`
  tienen la forma de un arranque con mensaje inicial, lee del canal el
  `MensajeInicial` y las `ManijaInicial`, le deja la manija del espacio propio
  al asignador, instala el bloque del hilo principal y arma el `Inicio`.
  Después llama a `principal(Inicio) -> i64` y termina el proceso con ese
  código (`ProcesoSalir`).
- Una incoherencia en el mensaje inicial (versión distinta, cantidades que no
  cuadran, falta el espacio propio) termina el programa con un pánico que dice
  qué se esperaba y qué llegó.
- `Inicio` da las manijas por papel (`proceso`, `hilo`, `espacio`,
  `grupo_raiz`, `recurso_raiz`, `registro_previo`, `programas`,
  `entregadas`), las toma (`tomar_*`; `tomar_entregada(indice)` la entregada
  con ese índice) y conserva las de papel desconocido en `otras`. Las de
  `papel::ENTREGADA` (las que pasa quien carga el programa con
  `ProgramaCargar`) llegan con cualquier tipo, en `ManijaSuelta`, por su
  índice; una repetida va a `otras`.
  `grupo_raiz`, `recurso_raiz`, `registro_previo`, `programas`), las toma
  (`tomar_*`) y conserva las de papel desconocido en `otras`.
  `tomar_papel(papel, nombre)` saca de `otras` la primera con ese papel (y
  ese nombre, si se da): así recibe un servicio las manijas `papel::RECURSO`
  y `papel::CANAL` que le da quien lo lanza.

### `lanzar`
- `lanzar(grupo, elf, largo_elf, nombre, entregas) -> Lanzado`: carga el
  programa con `ProcesoCargar`, arma su `MensajeInicial` (proceso, hilo y
  espacio propios, después cada `Entrega { manija, papel, indice, nombre }`
  movida), lo escribe en un canal nuevo, le da el otro extremo con
  `ProcesoManijaDar` y arranca el hilo con `ProcesoIniciar` (`rdi` = canal,
  `rsi` = base), igual que el núcleo con `inicio`. Si algo falla, termina el
  proceso. `Lanzado` trae el proceso, el hilo, la base y la entrada.
- Los tamaños de `MensajeInicial` y `ManijaInicial` se comprueban al
  compilar contra los que lee `programa!`.

### `memoria`
- `#[global_allocator]` propio: pide regiones de 1 MiB al núcleo
  (`MemoriaCrear` + `EspacioMapear`), reparte con 12 clases de tamaño (16 B a
  32 KiB, potencias de dos) con listas libres, protegido por un `sinc::Mutex`.
  Lo que pasa de 32 KiB se mapea aparte y se desmapea al liberar. La memoria de
  las clases se reutiliza pero no se devuelve al núcleo. Alineaciones de hasta
  4096.
- `mapear`, `mapear_en`, `desmapear`, `proteger`, `mapear_anonima` (con
  `Region`, que se desmapea al soltarla), `fijar_espacio`.
- No se define `alloc_error_handler` (no es estable): se usa el manejador por
  defecto, que termina con pánico.

### `sinc`
- `Mutex<T>` sobre futex: 0 libre, 1 tomado, 2 con esperas; quien lo toma
  publica su hilo como dueño y los que esperan lo pasan a `FutexEsperar` para la
  herencia de prioridad. Nunca reserva memoria. `Condvar`, `Una<T>`,
  `Semaforo`.

### `hilo`
- `crear(nombre, pila_bytes, cierre)` mapea la pila con una página de guarda
  debajo y el bloque del hilo en la cima, fija la base de FS del hilo con la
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
  o no hay página, usa `RelojMonotonico` y `RelojPared`.
- `monotonico`, `pared`, `Instante`, `Duracion`, `plazo_en`, y `FechaHora`
  (ns desde 1970 ↔ fecha y hora con calendario gregoriano propio).

### `avisos`
- `registrar` (una función Rust por proceso), `activar` (en cada hilo, con pila
  alterna propia), `instalar`, `quitar`, máscaras, `SinAvisos`, `enviar`,
  `enviar_proceso`, `pendientes`, `tomar`. La entrada en ensamblador llama a la
  función registrada con el `MarcoAviso` y vuelve con `AvisoVolver`.

### `consola`, `canal`, `puerto`
- `consola`: `escribir`, `print!`, `println!`, `eprint!`, `eprintln!` (los de
  error salen en rojo), colores ANSI. El texto con formato se arma en un búfer
  de pila y se entrega al núcleo de una vez.
- `canal`: mensajes con `Vec<u8>` y manijas con dueño; enviar copias
  (`escribir_duplicando`) o mover (`escribir_moviendo`, que devuelve las manijas
  si falla); llamadas con respuesta que manejan solas el identificador de
  transacción (`llamar`, `esperar_peticion`, `responder`); `esperar_excepcion`.
- `puerto`: `esperar_paquetes`, `esperar_uno`, `esperar_varios`, `encolar`,
  `observar`, `cancelar_espera`.

### Pánico
Imprime hilo, archivo, línea, columna y mensaje en rojo con `ConsolaEscribir`,
sin reservar memoria, y termina el proceso con código -1.

## Se toca libremente
- Los cuerpos de las funciones, mientras cumplan la interfaz de
  `comun::llamadas` y lo que promete esta declaración.
- Los tamaños de las clases del asignador, de las pilas predeterminadas y de los
  búferes de lectura, mientras sigan siendo coherentes entre sí.

## No tocar sin revisar
- `llamada.rs#syscall`: el ensamblador de las llamadas.
- `avisos.rs#nuvarok_entrada_aviso`: la entrada de avisos.

## Dónde tener más cuidado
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
    página y contiene a `_start`.
- `tiempo::por_pagina()` dice si los relojes se leen de la página de tiempo o
  por llamada al núcleo (la usa `inicio` para explicar la contabilidad, E-020).
- La lectura de la página de tiempo y el cálculo de nanosegundos deben cambiar
  junto con `nucleo/src/reloj/pagina_tiempo.rs` (ver `reloj`).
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
