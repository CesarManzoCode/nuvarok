---
id: inicio
tipo: declaracion
capa: usuario
codigo: usuario/inicio
depende_de: [entrada, comun, biblioteca, nucleo, fat, archivos, ntfs, ext4, btrfs, usuarios, politica-energia, administrador, controlador, catalogo, cargador-dinamico, prueba-dinamica, estadisticas, disco, hibernar, sonido, red, usb, paquetes, linux, prueba-linux, aspm, hibernacion, anfitrion, seguridad, pila-sombra, volcado, depuracion-red, hora, cripto, cifrado, volumenes, video-pantalla, video-dibujo, raid, maquinas, capas, respaldo, virtio, video, video-edid, nucleo-ancla, entorno, configuracion, aplicaciones, teclado, interprete, instalador, ancla, sistema, escritorio, dibujo, bluetooth, wifi]
decisiones: [D-029, D-035, D-038, D-045, D-056, D-059, D-065]
errores: [E-075, E-005, E-045, E-047, E-048, E-041, E-044, E-058, E-070, E-071, E-080, E-081, E-082, E-065, E-066, E-067, E-085, E-086, E-087, E-089, E-115, E-117, E-118, E-119, E-126, E-127, E-128, E-130, E-131, E-132, E-095, E-097, E-100, E-111, E-133, E-134, E-135, E-140, E-141, E-142, E-143, E-144, E-196, E-202, E-203, E-211, E-212, E-217, E-237, E-269, E-453, E-457, E-458, E-471]
zonas_protegidas:
  - ruta: usuario/inicio/src/zona_usb.rs#ZonaUsb
    huella: ""
    motivo: "Acota lo que las pruebas escriben a la partición de pruebas de la USB de arranque; un rango mal calculado escribe sobre la partición de arranque o fuera de la USB de Nuvarok."
  - ruta: usuario/inicio/src/ensamblador.rs#codificacion
    huella: ""
    motivo: "Cada instrucción de los programas de los procesos hijos está codificada a mano byte a byte; un byte mal puesto no falla al compilar, hace que el hijo ejecute otra cosa y las pruebas de excepciones, huésped y memoria dejen de decir la verdad."
  - ruta: usuario/inicio/src/hijos.rs#Pagina
    huella: ""
    motivo: "La disposición de la página compartida (offsets de `ir`, `hecho`, `salida`, `estado`, `orden`, `respuesta`, `listo`, `dato`, `texto`) la comparten el programa del padre y los programas de código de máquina de los hijos, que calculan sus direcciones con `offset_of!`; cambiarla sin regenerar ambos lados rompe las pruebas entre procesos."
  - ruta: usuario/inicio/src/pruebas/avisos.rs#inicio_leer_reparado
    huella: ""
    motivo: "Función en ensamblador cuyo rango y reparo se registran con `RangoReparo`: el rango debe cubrir solo la instrucción de lectura y el reparo debe ser un `ret` que devuelva `rax` tal como lo dejó el núcleo."
  - ruta: usuario/inicio/src/pruebas/aparatos.rs#elegir
    huella: ""
    motivo: "Decide qué aparato PCI se abre. Está escrita para no tocar nunca almacenamiento, pantalla ni USB (ni los aparatos que comparten grupo de aislamiento con ellos); aflojarla pone en riesgo el disco o el USB de arranque."
---

# inicio

El primer programa de usuario de Nuvarok (`usuario/inicio`, crate `inicio`).
Lo carga el núcleo y lo arranca con el mensaje inicial y las manijas iniciales
(grupo raíz, recurso raíz, su proceso y su hilo). Enciende los servicios y entra a
Nuvarok. Con la opción de arranque `pruebas` hace además lo que pide
[D-035](../decisiones/D-035.md): **ejercitar en
la máquina real cada mecanismo del núcleo y mostrarlo en pantalla**, una línea
por prueba, para probar el núcleo arrancando desde USB y ver sin adivinar qué
funciona y qué no ([D-035](../decisiones/D-035.md)). Es una de las piezas de
usuario que corren encima de la base ([D-029](../decisiones/D-029.md)).

## Qué hace y qué promete

Código en Rust `#![no_std]` con `alloc`, sin dependencias fuera del
espacio de trabajo, para `x86_64-unknown-none`, como ejecutable estático
independiente de la posición. Usa la biblioteca (`use biblioteca as nv;`) y,
donde la biblioteca no envuelve una llamada, la usa directo con `nv::llamada`.

**Con pruebas o sin ellas ([D-056](../decisiones/D-056.md)).** De fábrica no corre
ninguna: `encender.rs` pone en marcha los servicios que recibe `sistema`, con las
mismas funciones `encender` que usa cada sección de prueba, y entra enseguida, sin
informe. Lo que no enciende se dice completo y no detiene lo demás. Con la opción
`pruebas` ([registro](registro.md)) hace todo lo que sigue. Se enciende con
`./construir.sh pruebas` o escribiendo `pruebas` en la primera línea de
`\NUVAROK\OPCIONES.TXT` de la memoria USB.

**Formato de cada línea.** Antes de correr cada prueba escribe su nombre; así,
si el núcleo la deja colgada, queda en pantalla cuál fue. Al terminar escribe
qué hizo, lo medido (tiempos, cuentas, direcciones) y `bien` con su duración, o
`FALLO:` con la llamada, el error del núcleo tal cual y su nombre. Un error
`NoSoportado` se cuenta aparte y se muestra como `no soportado`. Bajo la línea
pueden salir líneas de detalle en gris.

**Nunca se detiene en una falla.** Cada prueba devuelve su resultado y el
informe sigue. Al final provoca el fallo no atendido de un hijo (como una
prueba más), guarda el informe en la USB, escribe el resumen (cada fallo, cada
no soportada, si se pudo guardar el informe y, **al final, la línea de la
cuenta total**: cuántas bien, con fallo y no soportadas).

**Entrada a Nuvarok (`entrar.rs`).** Tras las pruebas espera 15 segundos con el
resumen a la vista; sin ellas no espera. Lanza [sistema](sistema.md) en un grupo propio, con conexiones a los
servicios que quedaron corriendo (usb, video, red, un `hora.elf` nuevo, sonido,
bluetooth, política de energía y disco **de solo lectura**), el disco de arranque (USB o interno),
el recurso raíz y los programas del paquete. Lo que falte se dice y no lo
impide; un fallo en las pruebas tampoco. Mientras `sistema` vive, `inicio` no
escribe en la consola y conserva vivos los servicios. Si `sistema` termina, dice
con qué código y lo vuelve a lanzar, hasta tres veces; después se queda
reescribiendo cada segundo, con cadencia fija y en el mismo renglón, el tiempo
encendido y la memoria libre (E-016).

**Informe en la USB (`guardar.rs`).** La pantalla solo guarda lo último, así
que con muchos fallos se pierden la cuenta y los primeros (D-035). `Informe`
lleva además el texto plano de toda la corrida (cada sección, cada prueba con
su resultado, duración y detalle). Antes del resumen, `guardar::guardar` lo
escribe, con el registro del servicio USB y el resumen (que termina con la
cuenta total), en **`\NUVAROK\INFORME.TXT`** de la partición de sistema EFI
de la memoria USB de la que arrancó Nuvarok, reemplazando el de la corrida
anterior; se lee después desde Linux. Usa [fat](fat.md) sobre `usb::BloquesUsb`
(servicio [usb](usb.md), clase de almacenamiento masivo). Para saber cuál es,
de cada aparato de almacenamiento listo lee la GPT y
monta en solo lectura sus particiones EFI; es la de arranque la que tiene en
`\NUVAROK\PROGRAMAS` todos los archivos del paquete de arranque recibido, del
mismo tamaño y, los `.elf` y `.so`, iguales byte por byte. El núcleo entrega cada
archivo en una memoria de páginas enteras: el tamaño se compara redondeado a páginas y
lo que sobra tiene que ser cero ([E-133](../errores/E-133.md)). El contenido se compara
una vez por corrida; después, a esa misma partición se le miran los nombres y los
tamaños ([E-269](../errores/E-269.md)). Si ninguna coincide
o coinciden varias, no escribe nada y dice qué archivo o qué partición no coincidió. Tras escribir y sincronizar relee el
archivo y lo compara. Si algo falla (sin servicio USB, sin aparato, sin
coincidencia, un error de la orden SCSI o de FAT), el resumen muestra
`INFORME NO GUARDADO` con la causa completa. Se escribe como `INFORME.NUE` y, ya
releído, reemplaza al anterior ([E-203](../errores/E-203.md)). No se usó el servicio
[archivos](archivos.md): para un solo archivo en una partición reconocida
basta `fat`; el servicio sirve el árbol de nombres de los programas.

**Zona de pruebas en la USB (`zona_usb.rs`).** Lo que necesita un disco de
verdad (cifrado, RAID, volúmenes, capas y memoria de respaldo) escribe solo en la
partición `NUVAROK-PRUEBAS` de la USB desde la que corre Nuvarok: 256 MiB con tipo GPT propio
(`4E555641-524F-4B00-8000-505255454241`), que hace `construir.sh`. La USB se
reconoce igual que para guardar el informe, y cada pieza recibe un aparato de
bloques acotado a su zona (`Uso`), que rechaza todo pedido fuera de ella:
respaldo 0–64 MiB, cifrado 64–112, RAID 112–176, volúmenes 176–232, capas
232–256 (la de capas la usa después el montaje `DISCO`). La partición no trae
contenido conocido: cada prueba prepara su zona.

**Grabador de mediciones (`medir.rs`).** ([D-059](../decisiones/D-059.md), [D-065](../decisiones/D-065.md); probado en la máquina real el 2026-12-30, grabando desde el arranque.) Siempre
está listo y apagado duerme. Lo manda [sistema](sistema.md) por el canal `medicion` (`comun::medicion::grabador`): `AJUSTAR`
(encendida o no, límite y, la primera vez, la conexión con `archivos`), `CERRAR` (guardar lo último y soltar el disco antes de
desmontar) y `PEDIDA` (la huella de la imagen, si se arrancó con la opción `medir`).
- Un hilo vacía los anillos de [medicion](medicion.md) cada 100 ms y junta en memoria: cada pila distinta una vez, con sus
  cuentas. Otro escribe un trozo cada 2 s (`CADA_NOTAS`): siempre lleva lo anotado; cada 10 s, pilas, tablas y contadores; cada
  60 s, las cuentas del núcleo y el árbol de estadísticas. El último, al apagar la medición o la máquina.
- Si el núcleo arrancó midiendo junta desde el principio, y los trozos (16 como mucho) esperan a que `sistema` diga dónde guardar.
- Se guarda en segmentos de 8 MiB que se leen solos: cada uno repite la sesión, los programas y las notas que siguen valiendo
  (`nota::queda`). En el disco, `/sistema/mediciones/<número>.medicion` (0700/0600), y antes de empezar uno se borran los más
  viejos hasta que quepa en el límite. Sin instalación, en los 21 lugares de los MiB 64–232 de `NUVAROK-PRUEBAS`
  (`Uso::Medicion`), en el más viejo.
- Cada trozo lleva su suma, así que uno a medias no se lee. En el disco se vacía una sola vez por trozo.
- Si la máquina se congela se pierden como mucho los últimos 2 s de lo anotado (10 s en la USB) y 10 s de pilas y tablas
  ([E-453](../errores/E-453.md)).
- Si no se puede guardar, lo dice, deja de medir y contesta el motivo a quien lo encendió.

- Si el arranque anterior se paró de golpe, al tener disco guarda en `parada-<segundos>.caja` el registro del núcleo, la caja y el
  volcado; quedan las 4 últimas ([E-453](../errores/E-453.md); 2026-12-30, sin probar en la máquina real).
- Cada trozo guardado en el disco es un latido para el núcleo (`orden::LATIDO`); al soltar el disco se le avisa que no habrá más.

Lo lee [leer-mediciones](leer-mediciones.md).

**Orden de las últimas secciones.** El video va casi al final porque cambia lo
que se ve. Antes de los discos de prueba, de las máquinas virtuales, de la
memoria de respaldo y del video se guarda el informe con lo que lleva
(`guardar_parcial`), para no perder lo ya probado si la máquina se detiene.
Después del video va el sonido, con la pantalla tomada y su señal HDMI puesta: se ve
un patrón hasta que termina, porque la señal del firmware es DVI y no lleva sonido.
Desde el video hasta el fin del sonido, cada prueba escribe antes de empezar su
nombre y lo hecho hasta ella en **`\NUVAROK\AVANCE.TXT`** (`guardar::Avance`), aparte
y corto para no reescribir el informe entero. Siguen
el fallo no atendido y el informe completo, que reemplaza a los parciales.

**Procesos hijos sin programa en disco.** Los hijos que necesitan las
pruebas son programas diminutos de código de
máquina, armados por un ensamblador mínimo propio (`ensamblador.rs`) y
cargados por el padre con `ProcesoCrear`, `MemoriaCrear`/`MemoriaEscribir` y
`EspacioMapear` en direcciones fijas. Padre e hijo se hablan por una página de
memoria compartida (`hijos.rs`, `Pagina`) con palabras de futex compartido, y
por el código de salida del hijo.

**Áreas y llamadas que ejercita** (módulos de `src/pruebas/`):

- `arranque`: mensaje inicial, versión de la interfaz, manijas iniciales y
  paquete de arranque.
- `manijas`: `ManijaInfo`, `ManijaDuplicar` con menos derechos (`SinDerechos`),
  `ManijaReemplazar`, `ManijaCerrar` (`ManijaInvalida`), `TipoIncorrecto`,
  propiedades `NOMBRE` e `ID`.
- `tiempo`: `RelojMonotonico`, `RelojPared`, página de tiempo (coherencia con
  la llamada y costo por lectura), `Dormir` con plazos de 1, 5, 20 y 100 ms
  midiendo cuánto se pasa, plazo vencido, `TemporizadorCrear/Armar/Cancelar`,
  holgura y puerto.
- `memoria`: `MemoriaCrear/Leer/Escribir/Tamano/Redimensionar`,
  `EspacioMapear/Proteger`, ejecución de una página mapeada, W^X rechazado al
  mapear y al proteger, fallos de página por demanda, `MemoriaOperar` y
  `EspacioOperar` (todas las operaciones), `EspacioConsultar`, `MemoriaClonar`
  (copia al escribir y rebanada), `MemoriaCache` (normal sobre RAM; las
  demás políticas sobre RAM, rechazadas, E-019), paginador de usuario
  (lectura servida desde otro hilo, escrito, sucias, invalidar), memoria
  compartida y copia al escribir entre dos procesos, `ProcesoLeerMemoria` y
  `ProcesoEscribirMemoria`, presión de memoria con límite blando y límite duro
  del grupo.
- `tareas`: hilos y unión, `HiloPrioridad` leída de vuelta, nice -10 contra
  +10 en una CPU, `HiloAfinidad` con un hilo por CPU (comparando `HiloInfo` con
  `RDTSCP`), `HiloCeder`, contabilidad de tiempo (tiempo en CPU, con usuario, núcleo,
  cambios de contexto y forma de leer el reloj, E-020), proceso hijo con código de
  salida, `ProcesoTerminar`, `HiloSuspender` con lectura y escritura de
  registros, límites de procesos e hilos y cuota de CPU de un grupo,
  `GrupoTerminar`.
- `sincronizacion`: `FutexEsperar/Despertar` (latencia), `ValorDistinto` y
  `PlazoVencido`, `FutexMover`, `FutexCompartido` entre dos procesos, `Mutex`,
  `Condvar` y `Semaforo` de la biblioteca con varios hilos.
- `comunicacion`: canales (bytes, mensaje del tamaño máximo, `ParCerrado`,
  ida y vuelta), manijas duplicadas y movidas con derechos reducidos, tipo
  esperado y envío de todo o nada, `CanalLlamar`, puertos con paquetes de
  usuario y esperas asíncronas en los modos `UNA_VEZ`, `NIVEL`, `BORDE` y
  `ACTIVIDAD`, cancelación, eventos, pares de eventos, `ObjetoEsperarVarios`.
- `cargador dinámico`: `ProcesoCargar` del cargador dinámico en un proceso
  vacío (y el rechazo de un programa con intérprete), `ProcesoDarManija` (y el
  rechazo sin `TRANSFERIR`), y `prueba-dinamica.elf` arrancado con
  `biblioteca::lanzar` (que carga el intérprete que pide) junto con
  `libprueba.so` y un canal de informe:
  muestra cada comprobación que el programa hizo desde adentro, exige que
  todas digan `bien`, código de salida 0 y los finalizadores en orden
  (`fin programa` y después `fin biblioteca`). Ver `prueba-dinamica`.
- `estadísticas del núcleo`: deriva un recurso `Estadisticas`, recorre el
  árbol completo y muestra una parte; compara sus valores con
  `MedicionesSistema`, `MedicionesCpu` y `HiloInfo`/`ProcesoInfo` (hilo actual
  y uno nuevo); dos lecturas separadas dan valores nuevos; ruta inexistente o
  mal formada, recurso de otra parte, manija que no es recurso y búfer chico
  dan su error. Se corre después de `mediciones`. Ver `estadisticas`.
- `avisos`: manejador con pila alterna, envío a un hilo y a un proceso,
  máscaras, pendientes y `AvisoTomar`, entrega a un hilo que corre,
  `Interrumpido` en cada tipo de espera, `AvisoVolver` con `rax` cambiado,
  temporizador con aviso, `RangoReparo`, quitar el manejador.
- `excepciones`: un hijo que divide entre cero y accede a la dirección 0, con
  el padre mostrando vector, dirección y registros y continuando en otra
  instrucción; terminar al hijo desde el canal; canal de grupo, de hilo y de
  depurador (oportunidad 1 al depurador, luego el canal del proceso, y
  oportunidad 2 otra vez al depurador, E-021). Al final de todo, `fallo_no_atendido`
  provoca el fallo de un hijo que nadie atiende para ver la pantalla de fallo
  del núcleo.
- `huesped`: proceso con `PROCESO_CON_HUESPED`, hilo anfitrión que entra con
  `HuespedEntrar`, huésped que ejecuta y hace `syscall`, excepciones #UD y #PF
  del huésped, `HuespedExpulsar` desde otro hilo, tiempo en modo huésped.
  Después lanza una copia de `inicio` (`prueba-huesped.elf` en el paquete) con
  `lanzar_con` y huésped en 252..248; esa copia corre `huesped/adentro.rs` y manda
  cada resultado por un canal: carga, manijas compartidas, futex y donación
  entre procesos, fin de un proceso, `hilo::crear_en`, `RangoReparo` sobre la
  zona huésped, copia al escribir (cadena, procesos hijos, escritores a la vez),
  expulsión, estado vectorial entre CPU, límites, y seguir sin el primer
  proceso. Si no contesta en 60 s se da por fallada y se termina su grupo.
- `plataforma`: `AcpiTabla` (cabeceras y sumas), `AcpiEvaluar` de `\_S5`,
  `\_S3` y otros objetos, `EnergiaInfo`, `EnergiaFrecuencia` (cambia y
  restaura), `RelojParedAjustar` sin corrección, eventos de energía.
- `efi`: variables de UEFI con un recurso `VariablesEfi` derivado:
  `EfiVariablesInfo`, enumeración completa, lectura de cinco variables
  globales, la variable propia `NuvarokPrueba` escrita, leída, agrandada y
  borrada (siempre, aunque falle algo en medio), los errores de la interfaz y
  el estado vectorial intacto a través del firmware. Detalle en la
  declaración `efi`.
- `politica_energia`: rechazos de `lanzar` y `ProcesoCargar` (ELF inválido
  con la copia de un canal, que sigue siendo del llamador; largo y
  desplazamiento fuera de la memoria; largo 0; nombre vacío); lanza
  `politica-energia.elf` del paquete con `biblioteca::lanzar` en el grupo
  raíz, entregándole su canal de control (`papel::CANAL`) y recursos
  derivados de `Energia` y `Acpi` (`papel::RECURSO`), y lo ejercita por su canal: configuración inicial igual a
  `Config::POR_OMISION` y política del núcleo igual a la que pidió; cada
  perfil (ahorro, rendimiento, fijo, equilibrado) leído de vuelta en
  `EnergiaInfo` y un perfil inválido rechazado; cada clave fijada, leída y
  restaurada, y valores y claves inválidos rechazados; acción por
  inactividad `bloquear` con 150 ms de plazo (aviso a tiempo y una sola vez);
  inhibición de la inactividad (sin aviso mientras vive, aviso al soltarla);
  `bloquear` pedido, `ninguna` y una acción inválida con apagar y suspender
  inhibidos, y el aviso de cambio de perfil; un segundo cliente
  (`CONECTAR`) que se cuenta y se quita al cerrarse. Termina con la
  configuración por omisión y deja el servicio corriendo: desde ahí atiende
  los botones de energía. Devuelve la conexión de control, que `main` guarda
  para la sección `hibernar`. Las únicas acciones que pide o configura son
  `bloquear` y `ninguna`. La prueba de claves también fija `ASPM` en
  rendimiento y la vuelve a firmware.
- `hibernacion` (sección «energía: enlaces PCIe (ASPM) e hibernación (sin
  hibernar)», después de `politica_energia`): con recursos `Energia` y
  `Hibernacion` derivados del raíz, `EnergiaAspm` para consultar cada enlace,
  aplicar «rendimiento» y «ahorro» devolviendo cada vez lo del firmware
  (todo queda como al empezar) y sus rechazos; los rechazos de las llamadas
  de hibernación; y una instantánea preparada con un hijo en bucle que
  queda suspendido, su encabezado, índice y dos páginas de datos leídos y
  comprobados con `comun::hibernacion`, y la cancelación con el hijo
  corriendo otra vez; y la cancelación automática del núcleo, dos veces:
  cerrando el único recurso con que se preparó la imagen, y con un hijo de
  código de máquina (`programas::preparar_hibernacion`, con el recurso y la
  manija del proceso de `inicio` dados con `ProcesoDarManija` y la petición
  en una página de datos, `programas::hibernacion_hijo`) que prepara sin
  congelar a `inicio` y sale sin terminar; en las dos, el hijo en bucle debe
  volver a correr en menos de 3 s, y si no, la prueba cancela ella misma y
  falla. Nunca pide `ENTRAR` ni `APAGAR` y no escribe en ningún
  disco. Detalle en las declaraciones [aspm](aspm.md) e
  [hibernacion](hibernacion.md).
- `mediciones`: `MedicionesSistema`, `MedicionesCpu` de cada CPU, contadores
  de rendimiento (instrucciones y ciclos de un bucle conocido), trazas
  (activar, leer cada CPU, desactivar), `DepuradorProbar` (int3, punto de
  ejecución y de escritura del núcleo con sus disparos exactos, byte
  original restaurado, al menos 10 pasos con TF y el mismo resultado con y
  sin puntos; muestra el modo del depurador y si hay serie; declaración
  `depurador`), `RegistroLeer` separando cada entrada
  con su formato y mostrando las últimas,
  `AzarObtener` y `AzarAgregar`.
- `virtualizacion`: máquina virtual y procesador virtual que ejecuta `hlt`,
  esperando el código de salida de `hlt` (0x78, igual en AMD y en Intel); si la
  plataforma responde `NoSoportado`, se muestra como tal.
- `fat`: el sistema de archivos [fat](fat.md) sobre un disco en memoria. Las
  imágenes `fat12.img`, `fat16.img` y `fat32.img` que `construir.sh` genera
  con mtools llegan en el paquete de arranque; cada una se copia del objeto de
  memoria de solo lectura a memoria propia y se monta como `DiscoMemoria`.
  Por imagen: montar, leer lo conocido, listar, crear y escribir, renombrar y
  mover, borrar y volver a montar (detalle en la declaración de `fat`). Nunca
  toca un disco ni un aparato de almacenamiento.
- `ext4` (después de `fat`, agregado el 2026-12-20): el sistema de archivos
  [ext4](ext4.md) sobre discos en memoria. `construir.sh` genera con e2fsprogs
  `ext4.img` (ext4 como lo deja `mkfs.ext4` hoy), `ext3.img` (mapa de bloques
  clásico, nodos de 128 bytes), `ext4j.img` (diario con transacciones
  pendientes), `ext4l.img` (datos en línea), `ext4f.img` (`fast_commit`, con
  un commit rápido que arma la prueba en el área del diario), `ext4x.img` y
  `diario.img` (diario en otro aparato, que la prueba entrega o no); cada una se copia del objeto de memoria de solo lectura a
  memoria propia y se monta como `DiscoMemoria`. Lee lo conocido, escribe,
  crea, renombra, borra, crece y trunca, desmonta y vuelve a montar, y cuenta
  los bloques de cada dueño contra los mapas de bits después de cada fase;
  además corta la escritura en decenas de puntos (un aparato que deja de
  aceptar escrituras) y comprueba que el diario deja el volumen consistente,
  y daña a mano superbloque, nodos y bloques para ver el error completo.
  También prueba los datos en línea (leer, escribir, expandir, directorios
  con posiciones estables), la compactación de un directorio con índice, los
  bloques reservados con distintas credenciales, la tabla de nodos de un grupo
  sin iniciar, el commit rápido pendiente (válido y dañado, con cortes de luz)
  y el diario en otro aparato (entregado, no entregado y equivocado). Nunca
  toca un disco ni el servicio `disco`.
- `btrfs` (después de `fat`, agregado el 2026-12-20): el sistema de archivos
  [btrfs](btrfs.md) sobre discos en memoria. `BTRFS.IMG` trae doce
  imágenes hechas por `construir.sh` con mkfs.btrfs (ocho volúmenes, dos de
  ellos de varios aparatos). Las de un aparato se arman en memoria propia y
  se montan como `DiscoMemoria`; las de varios, sobre un disco en memoria
  disperso de la prueba. Se prueba:
  - leer lo conocido;
  - escribir, crear, renombrar, borrar, crecer y truncar;
  - subvolúmenes e instantáneas, y el `..` de un subvolumen anidado que
    falta en ellas;
  - huérfanos;
  - volver a montar;
  - copias DUP y superbloque dañados;
  - las tres compresiones con sus sumas, al leer y al escribir;
  - solo lectura;
  - cortes de luz en medio de una confirmación y con registro de árbol, de
    archivos y de directorios;
  - RAID5 y RAID6 sin aparatos y con una franja dañada;
  - caché de espacio libre v1 (también al montar), balance y cuotas;
  - cuotas simples y límites de cuotas;
  - convertir perfiles, agregar, quitar y achicar aparatos (el aparato que
    se agrega es un disco en memoria vacío de la prueba).
  (Ampliado dos veces el 2026-12-21.)

  El detalle está en la declaración de `btrfs`. Nunca toca un disco, un
  aparato de almacenamiento ni el servicio `disco`.
- `archivos` (después de `fat`, agregado el 2026-12-20): la interfaz
  `comun::archivos` (ver [comun](comun.md)): reglas de permisos y credenciales,
  nombres, errores y capacidades con valores conocidos, y cada operación del
  rasgo `SistemaArchivos` usada como `dyn` sobre un volumen de prueba hecho de
  memoria (no es un formato). No toca ningún disco ni el servicio `disco`.
- `servicio_archivos` (después de `archivos`, agregado el 2026-12-20): el
  servicio [archivos](archivos.md). Lanza `archivos.elf` del paquete de
  arranque con su canal, el recurso de energía y el grupo raíz, y lo ejercita
  por el canal: la conexión inicial (credencial del dueño de la máquina),
  energía, la raíz en memoria con rutas con `.` y `..`, enlaces simbólicos
  (relativos, absolutos, ciclos y límite), enlaces duros y archivos abiertos,
  un montaje temporal, montajes enlazados y apilados, desmontar ocupado y
  diferido, las imágenes `fat12.img`, `fat16.img` y `fat32.img` del paquete
  (copiadas a memoria propia, cada una con su número de serie) montadas por
  el servicio con sus archivos conocidos y con cambios que sobreviven a
  desmontar y volver a montar; `ext4.img`, una imagen de `btrfs.img` (`zstd`) y
  `ntfs.img` por el mismo camino, la reserva de ext4 según la credencial, el
  doble montaje rechazado, los motivos completos de solo lectura y de rechazo y
  el renombrar atómico de FAT (todo sobre discos en memoria, nunca `disco`).
  Los archivos del paquete se buscan en minúsculas ([E-075](../errores/E-075.md)),
  permisos con varias credenciales (lo que debe negarse se niega), conexiones
  con otra credencial y espacios de nombres, las cachés con sus contadores
  (la segunda lectura no va al formato, lectura anticipada, tope de
  páginas), la escritura diferida (llega a la imagen pasado el plazo, con
  `VACIAR`, al desmontar y por exceso de sucio), datos grandes por memoria
  compartida, mapear un archivo y revocar conexiones (quién puede, las
  creadas desde la revocada, archivos abiertos y mapeos cerrados, el texto
  del error). Termina el servicio al final. Todos los
  volúmenes son imágenes en memoria: nunca toca el servicio `disco` ni un
  aparato de almacenamiento.
- `ntfs` (después de `archivos`, agregado el 2026-12-20): el sistema de
  archivos [ntfs](ntfs.md) sobre discos en memoria. `ntfs.img`, que
  `construir.sh` arma con `herramientas/crear-imagen-ntfs` (la misma pieza,
  su formateador y su escritor; no es un NTFS hecho por Windows), llega en el
  paquete de arranque y se copia a memoria propia. Dieciséis pruebas: montar,
  revisar con `comprobar`, leer lo conocido, listar (de a 1, 7 y 64 entradas),
  buscar sin distinguir mayúsculas, atributos y enlaces, flujos con nombre,
  crear/crecer/truncar/renombrar/borrar, desmontar y volver a montar, un
  directorio de 700 entradas en desorden, montaje de solo lectura (el disco
  queda byte por byte igual), formatear cuatro geometrías y cargarlas,
  archivos comprimidos con LZNT1 (leer, y escribir, crecer y truncar contra
  un modelo en memoria, remontando entre una cosa y otra), nombres cortos DOS
  (crear, buscar por el corto, enlazar, renombrar, borrar, treinta nombres
  parecidos, volumen sin nombres cortos) y enlaces de directorios, el diario
  `$LogFile` (se arma a mano en el volumen un diario de apagado brusco con una
  transacción confirmada que se rehace y otra sin confirmar que se deshace;
  se monta de solo lectura y con escritura, se revisa y se remonta; un diario
  con una operación desconocida y otro con las páginas de reinicio rotas dejan
  el volumen de solo lectura con el motivo y el disco sin cambios) y los
  volúmenes sucios (sanos: se montan con escritura; dañados: solo lectura),
  hibernados, sin firma, de tamaño imposible o con el registro de la raíz
  roto. Es también donde viven las comprobaciones que antes corría la
  herramienta (la herramienta ya no corre ninguna). Nunca toca un disco ni un
  aparato de almacenamiento.
- `formatear_ext4` y `gpt` (`pruebas/almacen.rs`, después de `ntfs`, agregado
  el 2026-12-22): `ext4::formatear` y `disco::gpt::TablaGpt` sobre discos en
  memoria dispersos. Ver [ext4](ext4.md) y [disco](disco.md). No toca ningún
  disco. El mismo archivo tiene la sección del montaje `DISCO`, que va
  después de `capas`: lanza su propio `archivos.elf`, formatea la zona de capas
  de la USB de pruebas, la monta, escribe, desmonta, vuelve a montar y relee
  ([archivos](archivos.md)). Solo escribe en esa zona.
- `servicio_usuarios` (después de `servicio_archivos`, agregado el 2026-12-20):
  el servicio [usuarios](usuarios.md). Primero comprueba BLAKE2b y Argon2id con
  los vectores de los RFC. Lanza su propio `archivos.elf` (raíz en memoria) y
  `usuarios.elf` con su canal y una conexión del dueño con `archivos`, y los
  ejercita por sus canales: arranque sin base, primera contraseña del dueño,
  política, altas de usuarios y grupos, entrar con contraseña buena y mala,
  bloqueo con espera, cuentas bloqueadas y vencidas, cambio de contraseña,
  archivos creados por cada usuario con su dueño y accesos negados o
  permitidos por permiso y por grupo, cambiar de usuario, derechos con
  nombre, testigos, salir, baja, lo guardado y un segundo arranque sobre la
  misma base. Todo en memoria: nunca toca el servicio `disco`. Las primitivas
  se comprueban con los vectores copiados de RFC 7693 y RFC 9106 (con los
  valores intermedios y 4 carriles en 4 hilos). El bloqueo se ejercita por
  origen (un origen espera y otro entra sin esperar, la espera se duplica hasta
  un tope, un nombre inventado se castiga igual), la revocación (salir, cerrar
  la conexión, baja, bloqueo y cambio de contraseña cerrando sesiones dejan
  la conexión con `archivos` en `Revocada`) y que la política sobrevive a
  reiniciar el servicio.
- `escritorio` (después de `servicio_usuarios`): el [escritorio](escritorio.md)
  y [dibujo](dibujo.md) sin tomar la pantalla: mosaico, daño, rejilla, píxeles,
  atajos, opciones, ventanas y el tiempo de componer un cuadro de 1920×1080.
- `aplicaciones` (después de `servicio_usuarios`, agregado el 2026-12-22): la
  lógica de [aplicaciones](aplicaciones.md) sin ventanas: texto del editor,
  buscar, orden de la lista, rutas y claves protegidas. No toca nada.
- `terminal` (después de `servicio_usuarios`): las distribuciones de
  [teclado](teclado.md), `entorno::Terminal::leer_linea` por un canal, y lo que
  [interprete](interprete.md) e [instalador](instalador.md) deciden sin
  servicios. No toca ningún disco.
- `errores` (después de `mediciones`): deriva un recurso `ErroresHardware`;
  lee `ErroresContadores` (exige ECC en rango, al menos una CPU configurada y
  un sondeo hecho) y muestra ECC, canales con sus cuentas por DIMM, bancos y
  totales de AER; lee `ErroresAer` de cada puerto raíz (puentes clase 0604
  de `AparatoEnumerar`) y, si el núcleo lo atiende con interrupción, exige
  el comando de raíz con los 3 bits; suscribe un puerto a `ErroresSuscribir`
  y a `AparatoEventos` y exige que no llegue nada que no sea un aviso de
  error bien formado; `SinDerechos` con un recurso `Reloj` y `NoEncontrado`
  con una dirección sin aparato. Solo lee.
- `administrador`: lanza `administrador.elf` del paquete de arranque con
  `biblioteca::lanzar` (recurso de aparatos y canal `aparatos`), suscribe un
  puerto propio con `AparatoEventos` (sin avisos si nada cambia), pide la
  lista al servicio y la compara con `AparatoEnumerar` (nombres y rutas
  únicos, padres presentes; una línea de detalle por aparato con nombre,
  ruta, dirección, ids, grupo y estado), comprueba nombres estables (otra
  lectura por otra conexión y el cálculo propio con `rutas`/`nombres`), se
  suscribe al servicio y comprueba su política (almacenamiento: figura en la
  lista, libre y sin negarse; puente del anfitrión: negado por el núcleo;
  nombre inexistente: `NoEncontrado`). El servicio queda corriendo para las
  secciones siguientes.
- `catalogo` (después de `administrador`): lanza el [catálogo](catalogo.md) con
  `ARRANQUE.PAQ` y le pregunta por cada aparato. Después de `disco` y de `usb` le da una
  conexión con cada uno, y entonces pide el módulo de cada aparato y corre «red por la
  Ethernet de la máquina».
- `manejadores` (después de `catalogo`): pide la lista al administrador
  y, con `anfitrion::planificar`, reparte los manejadores (`disco`, `usb`,
  `red`, `sonido`) en procesos: los que manejan aparatos de un mismo grupo de
  aislamiento (AHCI, xHCI, Ethernet, HD Audio, según la tabla y el catálogo; ver
  [anfitrion](anfitrion.md)) corren juntos en un `anfitrion.elf`; los demás,
  como programa propio. Muestra por manejador sus aparatos con grupo y el
  reparto resultante. No lanza nada todavía: cada sección de un manejador le
  pide a este reparto su canal de servicio (`Manejadores::tomar`), que lanza
  entonces el programa propio o el anfitrión con todos los de su conjunto, y
  entrega el canal ya guardado si el manejador ya corre en un anfitrión
  lanzado antes. Cada sección conserva así su lugar en el orden de las
  pruebas y ejercita su manejador por su canal de servicio, igual que cuando
  corría solo. En la máquina de César sale un anfitrión con `disco`, `usb` y
  `red` (grupo 8, lanzado en la sección `disco`) y `sonido` aparte. A cada
  programa que lanza (propio o anfitrión) le entrega un recurso de energía
  derivado del raíz (`papel::RECURSO`, nombre `energia`): con él el
  manejador, o el anfitrión por todos los suyos, se suscribe a los eventos de
  energía (`biblioteca::energia`) para volver a tomar su aparato al reanudar
  ([E-048](../errores/E-048.md)). `Manejadores::lanzado_de(nombre)` da el
  proceso que de verdad corre un manejador y `con_quien_corre(nombre)` los
  manejadores que comparten ese proceso. `lanzar_con_aparato` lanza los que solo corren
  con un aparato suyo (`buses`), al arrancar y cuando aparece uno. Al que es cliente de otro
  manejador (`usb`, `wifi` e `impresion`, de `red`) le da la conexión: directa si corre como programa
  propio, o `cliente-<nombre>` si va en un anfitrión sin el otro. Si aún no hay servidor
  y luego arranca, `ya_corre` se la une entonces.
- `disco`: pide su canal a `manejadores` (programa propio `disco.elf` o dentro
  del anfitrión; la conexión con el administrador la abre `inicio` con
  `conectar_canal`, de donde el servicio toma los controladores; la del
  catálogo, de donde salen sus módulos) y abre
  por el servicio una conexión **de solo lectura**: todas las pruebas usan
  esa. Comprueba que el administrador entregó los controladores AHCI y NVMe;
  lista los discos; muestra el IDENTIFY de cada uno (de uno que no es ATA, su
  `DETALLE`) (modelo, serie, firmware,
  capacidad, sector lógico y físico, NCQ, TRIM, velocidad del enlace, modo de
  interrupción) y lo compara con su propia interpretación de los 512 bytes;
  muestra las particiones de la GPT con sus comprobaciones (en el área
  usable, sin pisarse); lee sectores (extremos del disco, repetidos, por
  mensajes y por partición, comparando contra la lectura del disco entero),
  lee 8 MiB directo a memoria del cliente y mide la velocidad; monta la
  partición EFI con `fat` sobre `disco::Bloques` y lista su raíz; comprueba
  que escribir, vaciar y conectar con escritura por la conexión de solo
  lectura dan `SinDerechos`; muestra las cuentas y los registros de error
  de cada disco; y comprueba que el servicio está suscrito a los eventos de
  energía (`ENERGIA`: `suscrito` = 1 y ningún fallo al reanudar; solo lee su
  informe). La sección no escribe ni vacía ningún disco.
  Devuelve las conexiones con el servicio (`disco::Servicio`: la de todos los
  derechos y la de solo lectura); el servicio queda corriendo, en su proceso o
  en el `anfitrion` (lo guarda `manejadores`, `Manejadores::lanzado_de`); de la
  conexión con todos los derechos salen las que se les dan a `hibernar` y a `sistema`.
- `hibernar` (justo después de `disco`): lanza `hibernar.elf` del paquete de
  arranque con `biblioteca::lanzar` (canal `hibernar`, un recurso
  `Hibernacion` derivado y una conexión con escritura con el disco) y le pasa
  el proceso que corre el servicio de disco a `NO_CONGELAR` (dos veces: debe
  quedar uno): el suyo si va como programa propio, o el `anfitrion` si el
  disco comparte grupo de aislamiento (entonces `usb` y `red`, que van en ese
  mismo proceso, tampoco se congelan). `BUSCAR`
  dice si hay partición de hibernación de Nuvarok y sus datos, o que no hay.
  Sin partición, `HIBERNAR` debe responder `NoEncontrado` sin tocar nada:
  mismas cuentas de sectores escritos en los discos antes y después, ninguna
  instantánea en el núcleo y ningún intento en el `ESTADO` del servicio; con
  partición **no se pide** (la máquina se apagaría). Comprueba el `ESTADO` y
  le da a `politica-energia` una conexión con `hibernar` (`HIBERNADOR`) sin
  cambiar su `ESTADO_SUSPENSION` (sigue en 3). El servicio queda corriendo.
  Detalle en la declaración [hibernar](hibernar.md).
- `red`: pide su canal a `manejadores` (programa propio `red.elf` o dentro del
  anfitrión, con una conexión al administrador de aparatos y otra al catálogo),
  muestra las interfaces y después registra una interfaz externa simulada y hace de la red
  de enfrente por su canal de tramas: DHCP completo, ARP, ping en los dos
  sentidos, sockets UDP, dirección fija, caída y regreso del enlace, retiro
  (detalle en la declaración [red](red.md)); prueba el **bucle local** (UDP,
  datagramas fragmentados, ping), el **TCP por el bucle** (6 MiB y 2 MiB con
  el contenido comprobado, cierre ordenado, rechazo, plazo de aceptar, cierre
  a medias, RST, opciones, varias conexiones), el **TCP contra el par
  simulado** (opciones del SYN, retransmisión, MTU por ICMP, RST de RFC 5961,
  reintento del SYN, cierre), el **SYN flood con cookies**, la **fragmentación
  y el reensamblado** de IPv4 y, con enlace y dirección en la Ethernet real,
  una **consulta DNS** al servidor que dio el DHCP y una **conexión TCP a su
  puerto 53** (sin enlace o sin servidor DNS se muestra como no soportado;
  [I-032](../investigacion/externa/I-032.md)); prueba la **detección de
  pérdida y la negociación de TCP** (sonda de cola, RACK, ECN, MTU sin ICMP) y
  el **IPv6** completo ([I-038](../investigacion/externa/I-038.md)): `::1`, una
  interfaz externa que hace de router, de vecinos, de servidor DNS y de servidor
  DHCPv6 (DAD, MLDv2, SLAAC, vecinos, ping, fragmentos y extensiones, UDP y TCP,
  DNS con caché compartida, dirección fija, enlace que cae y vuelve, DHCPv6 con
  confirmación rápida, prefijo delegado, dominios y `RELEASE` con reintentos, lista de
  búsqueda de dominios con DNSSL y DHCP, el **reenvío** de IPv4 y de IPv6 entre dos
  interfaces simuladas y el **secreto** de las direcciones estables de IPv6; el
  reenvío y el secreto se piden con la conexión con la que arrancó el servicio) y,
  con enlace en la Ethernet, SLAAC y ping a la puerta de enlace IPv6 de la red
  real (sin enlace o sin router que anuncie IPv6, se muestra como no
  soportado; el `DETALLE` del bucle se comprueba por [E-085](../errores/E-085.md) y
  [E-127](../errores/E-127.md)); comprueba que el servicio está
  suscrito a los eventos de energía (`ENERGIA`, `suscrito` = 1) y muestra sus
  contadores, sin dormir la máquina. Ninguna trama simulada sale a la red
  real. El servicio queda corriendo.
- `depuracion_red` (va justo después de `red`): el transporte del depurador
  en modo usuario y el programa que lo expone por UDP, **sin detener nunca la
  máquina** (ningún pedido pone puntos, pide Ctrl-C, `c` ni `s`). Conecta el
  transporte con un recurso `Depuracion` derivado del raíz y comprueba los
  rechazos (modo 7: `ArgumentoInvalido`; recurso de estadísticas:
  `SinDerechos`; segundo transporte: `YaExiste`) y el tipo del objeto; el
  candado de la red: sin la opción de arranque `depuracion_red=<clave>`,
  `DepuracionConectar` con `modo_depurador::RED` da `NoEncontrado` y no deja
  nada conectado (uno normal entra enseguida); con ella entrega una clave de
  16 a 64 bytes (que no se muestra) y mientras está conectado otro da
  `YaExiste`; sin lugar para la clave, `NoEncontrado` sin la opción y
  `ArgumentoInvalido` con ella; por el
  transporte, con la máquina en marcha, pide `qOffsets` (base del núcleo en
  la mitad alta), `g` (registros de la CPU que atiende: `rip` y `rsp` del
  núcleo, `cs` de anillo 0, los generales «no disponibles»), `m` en ese `rip`
  dos veces (los mismos bytes: el código es de solo lectura), `m` en una
  dirección de usuario (error `E…`), `?` (`T00…`) y `qfThreadInfo`, y exige
  en cada respuesta el acuse `+` y la suma correcta; suelta el transporte y
  lo vuelve a conectar dos veces; comprueba SHA-256 (FIPS 180-2: «abc», el
  vacío, el de 448 bits y un millón de «a» en trozos de 997) y HMAC-SHA-256
  (RFC 4231, casos 1, 2 y 6), la comparación en tiempo constante y la
  ventana contra repeticiones; prueba en el mismo proceso el protocolo de
  paquetes numerados y autenticados sobre UDP con pérdidas, repeticiones y
  desorden simulados (todo llega, en orden, todo queda con acuse, ningún
  datagrama propio se rechaza por la etiqueta y las repeticiones del medio sí
  se rechazan) y sus rechazos: formato (corto, magia, versión 1, largo), otra
  clave, un bit cambiado en tipo, sesión, secuencia, acuse, contador, carga y
  etiqueta, el mismo datagrama otra vez, un datagrama devuelto a quien lo
  mandó, uno de una sesión anterior, datos con la clave del saludo, un
  contador fuera de la ventana, un saludo con otra clave, la respuesta a otro
  saludo y un `HOLA` tomado por `HOLA_OK`; y lanza `depuracion-red.elf` con
  una conexión con `red` pedida al servicio (`Prueba::conectar_canal`, sirve
  esté `red` solo o dentro del `anfitrion`), el recurso `Depuracion` y un
  canal `estado`, y espera su aviso (hasta 5 s). **Sin la opción
  `depuracion_red`**: el aviso es `NoEncontrado` con puerto 0, el puerto UDP
  20054 se puede abrir (y se cierra enseguida) y el transporte se puede
  conectar (y se suelta): el depurador no quedó expuesto. **Con la
  opción**: aviso de listo; el transporte y el puerto UDP 20054 quedaron
  suyos (otro `DepuracionConectar` da `YaExiste`; `ABRIR_UDP` de ese puerto,
  `PuertoOcupado`) y el proceso sigue vivo; el programa queda corriendo
  (declaración [depuracion-red](depuracion-red.md)).
- `aparatos`: enumera el bus PCI mostrando dirección, identificadores, clase,
  grupo y BAR de cada uno; abre solo un aparato de red o multimedia libre y
  aislado (pidiéndolo al administrador si está corriendo, si no a
  `AparatoObtener`), lee su configuración, reescribe su registro de orden con el mismo valor teniendo `CONFIGURACION` levantada, mapea un BAR de memoria en
  solo lectura, crea y vincula una interrupción y fija páginas en un dominio
  DMA; al soltarlo, comprueba los avisos `ENTREGADO` y `SOLTADO` del núcleo
  (generaciones seguidas, proceso del servicio) y del administrador (con el
  nombre) y que la lista del servicio lo muestra libre;
  `PantallaObtener` mapeada en solo lectura; y, lo último de todo,
  `PuertosEs` con el puerto 0x80.
- `video`: casi al final (ver «Orden de las últimas secciones»). Pide su canal
  a `manejadores`, que además de los aparatos le entrega lo suyo: los recursos
  `pantalla` y `memoria-fisica` y el microcódigo `gpu-*.bin` del paquete de
  arranque. Comprueba que el informe del servicio no traiga fallos, la energía,
  los conectores con su EDID y sus modos (los datos del monitor,
  [video-edid](video-edid.md)) y el modo actual; toma la pantalla y dibuja un
  patrón, prueba cursor, segundo plano, 1280×720 y vuelta, cambio en vsync con
  su período, gama, las operaciones 2D leyendo los píxeles, un trabajo y un
  triángulo de un cliente, el audio de la salida y los eventos, y pide a cada
  parte sus comprobaciones. Pase lo que pase suelta la pantalla y, si el
  servicio no responde, devuelve la consola al núcleo con `PantallaCambiar`.
  Al final, sin dueña, corre las comprobaciones del motor de pantalla (la
  imagen se apaga unos segundos), comprueba que el audio de la salida quedó
  encendido y deja el servicio corriendo hasta el final.
  Detalle en la declaración [video](video.md).
- `sonido`: después de `aparatos`, pide su canal a `manejadores` (programa
  propio `sonido.elf`, con una conexión nueva con el administrador,
  `papel::CANAL` `aparatos`, y su canal `sonido`; o dentro del anfitrión);
  va después de la sección de video, que enciende el audio de la HDMI. Pide
  `REVISAR`, muestra su informe completo, lista salidas y entradas, comprueba
  que está suscrito a los eventos de energía, prueba volumen y silencio, da un
  tono de un segundo en cada salida conectada y en cada HDMI/DP, hace sonar dos
  flujos a la vez mezclados y captura 0,3 s de una entrada midiendo sus niveles
  sin guardar nada. Detalle en la declaración [sonido](sonido.md).
- `bluetooth`: después de los manejadores, lanza `bluetooth.elf` con su canal,
  una conexión con el administrador, otra con el catálogo y el recurso de
  energía, y no le pide nada: arranca aunque no haya adaptador. Su conexión pasa
  a `sistema`. Detalle en la declaración [bluetooth](bluetooth.md).
- `usb`: pide su canal a `manejadores` (programa propio `usb.elf`, o dentro del
  anfitrión: en la máquina de César ya corre desde la sección `disco`, porque
  comparte grupo de aislamiento con el SATA y la Ethernet). Su conexión con el
  servicio `red` (donde se registran las interfaces RNDIS del celular) la da el
  anfitrión, con un par de canales que `red` atiende como una conexión más, si
  `usb` y `red` corren en el mismo proceso; si `usb` corre como programa
  propio, `inicio` la abre con `conectar_canal` de la sección `red` y se la pasa
  en su mensaje inicial con el nombre `red` (`Manejadores::tomar_con_servicio`).
  Si la sección `red` no dejó su servicio corriendo, `usb` arranca sin esa
  conexión y sus interfaces RNDIS se listan pero no se registran. Pide el árbol hasta que deja de cambiar
  (hasta 12 s) y lo muestra con sangría (controladores, concentradores y
  aparatos con ids, clase, velocidad, versión, puerto raíz, ruta, producto,
  interfaces y manejador); lee el registro del servicio y falla, con todas las
  líneas `ERROR`, si el servicio anotó alguna; pregunta `ENERGIA` y comprueba
  que el servicio está suscrito a los eventos de energía (`suscrito` = 1) y sin
  reanudaciones fallidas (solo lee, no duerme ni hiberna); se suscribe a las teclas, el
  ratón y las conexiones y durante 10 s, con un aviso en pantalla, muestra
  cada tecla, movimiento y conexión que llega. Va después de `aparatos` (y de
  la comprobación de sus avisos); si `usb` corre en un anfitrión, sus
  controladores xHCI ya se pidieron antes y esa comprobación cuenta sus avisos
  del núcleo (por eso lee hasta 32 avisos, no 16). El
  servicio queda corriendo hasta el final. Nunca toca un disco.
- `entrada`: justo después de `usb`, lanza el servicio [entrada](entrada.md)
  (programa propio `entrada.elf` o dentro de un anfitrión), con una conexión al
  administrador, el catálogo y una conexión con `usb`; pide su `INFORME` y su
  `LISTAR`. Queda corriendo y `sistema` recibe una conexión con él (`entrada`).
  En el arranque normal se lanza en el mismo orden.
- `wifi`: lanza [wifi](wifi.md) con su conexión con `red`, aunque no haya tarjeta; lista
  las tarjetas con su detalle, guarda y olvida una red de mentira, comprueba tres rechazos
  y, con tarjeta, busca redes. No se conecta a ninguna. Al entrar al sistema, `sistema`
  recibe una conexión (`recibe::WIFI`).
- `rndis`: justo después de `usb`, la red por el celular Samsung
  (`04e8:6864`, «conexión compartida por USB»), que es el internet de César
  (detalle en las declaraciones [usb](usb.md) y [red](red.md)). Mira el árbol
  del servicio `usb`: si el celular **no está conectado**, o está con la
  conexión compartida apagada (otro producto de Samsung), es «no soportado» con
  esa explicación y termina; si está como `04e8:6864` y ningún manejador atiende
  su función RNDIS, falla diciéndolo, con el registro del servicio `usb`. Con
  RNDIS atendido: (1) espera hasta 15 s la interfaz externa `rndis` en el
  servicio `red` y muestra nombre, MAC, MTU, enlace (espera hasta 10 s),
  diario del manejador y contadores; (2) pide DHCP por `red` (`dhcp`), espera
  hasta 30 s y muestra dirección, máscara, puerta de enlace, DNS, servidor y
  arrendamiento; (3) hasta 4 pings a la puerta; (4) muestra las rutas, exige que
  la de omisión sea la del celular si la Ethernet no tiene cable y consulta
  `example.com` al DNS que dio el celular (hasta 20 s, [E-212](../errores/E-212.md)); (5) pide `http://example.com/` por
  TCP y exige un 200; (6) baja hasta 2 MB (como mucho 6 s) de un servidor de
  pruebas y dice los Mbit/s; (7) si el celular anuncia router y prefijo de
  IPv6, comprueba la dirección, hace ping a la puerta y, con dirección global,
  consulta AAAA y HTTP (sin IPv6, «no soportado»); (8) muestra el detalle del
  manejador RNDIS (contadores y mensajes con sus códigos) y lo que `red` dice de
  la interfaz, y falla si el manejador no está en marcha. Lo que sale por la red
  del celular no lleva ningún dato de la máquina.

**Cifrado** (`pruebas/cifrado.rs`). Los vectores publicados de
[cripto](cripto.md) con y sin las instrucciones del procesador y su velocidad;
[cifrado](cifrado.md) con dos volúmenes hechos por cryptsetup, con discos en
memoria (claves, copias de la cabecera dañadas, sectores de 4096, un FAT
encima) y en la zona de cifrado de la partición de pruebas de la USB, donde
comprueba que el texto no queda en claro.

**Lo que no hace, a propósito.** No escribe ni vacía ningún disco (el servicio
`disco` se usa solo con una conexión de solo lectura), no toca el USB de
arranque (solo lo muestra) ni abre por su cuenta el controlador SATA (lo hace
el servicio), no escribe la configuración de ningún
- `seguridad` (después de `fat`): estado de las protecciones con un recurso
  `Seguridad` derivado del raíz (`SeguridadInfo`: protector compilado,
  canario elegido al azar, canario al pie, pila sombra del núcleo y de
  usuario encendidas si la CPU la declara); `SinDerechos` con un recurso de
  otro tipo y su evento; lectura ordenada del anillo; suscripción con un
  puerto y paquete del evento de prueba; RWX negado con su evento `W_X`;
  canario en el marco de una función protegida del núcleo; canarios al pie
  de todas las pilas; pila sombra del núcleo; pila sombra de usuario del
  hilo propio (`HiloPilaSombra`); un hijo que pisa su dirección de retorno y
  debe recibir #CP (vector 21, código 1) como excepción de usuario, que el
  padre continúa hasta la salida con 0 (sin pila sombra de usuario, sale con
  7 y se cuenta como no soportada); un volcado de prueba leído con
  `comun::volcado`, y el resumen del volcado del arranque anterior si llegó
  con `VOLCADO_PREVIO` (causa, CPU, registros, hilos y las últimas líneas
  del registro). La sección `arranque` también lo menciona en el mensaje inicial.
- `ancla_base` (después de `seguridad`): levanta para sí cada protección de la
  base, comprueba que se puede y que al bajarla ya no, y prueba las secuencias
  de la consola ([nucleo-ancla](nucleo-ancla.md)).
- `ancla` (después de `seguridad`): el servicio `ancla` con `archivos.elf` y
  `usuarios.elf` propios y con `usb` (dos discos en memoria, uno de arranque), `disco` (uno interno)
  y `configuracion` simulados por hilos: identidades, super sudo, negativas,
  espera por claves malas, vencimiento y revocación, discos USB e internos,
  particiones EFI, un disco que se desconecta, montajes y registro (declaración `ancla`).
- `firmas` (después de `terminal`, agregado el 2026-12-22): las firmas y
  cifrados de [cripto](cripto.md) (RSA, Ed25519, ECDSA y ECDH, X25519,
  AES-GCM, ChaCha20-Poly1305, HKDF) y lo que lee [paquetes](paquetes.md)
  (OpenPGP, zstd, xz, gzip, tar, cpio, ar y rutas que quieren salirse), con
  vectores publicados o generados con claves desechables. Todo en memoria.
- `linux` (después de `firmas`, agregado el 2026-12-22): lanza `archivos.elf` y
  `usuarios.elf` propios, escribe en su memoria una distribución mínima
  (`/linux/prueba/` y `prueba.conf`) con [prueba-linux](prueba-linux.md), y
  lanza `linux.elf` como lo hace `sistema`, con una configuración vacía en un
  hilo y red y sonido sin nadie al otro lado. Cada prueba se pide por
  `entorno::linux` con una terminal que recoge lo que escribe y 40 s de plazo;
  además una orden que no existe, un ELF roto y un guion sin intérprete. Si
  `linux.elf` deja de contestar no se intentan las demás. No toca ningún disco.
- `sistema` (la última antes del fallo no atendido): arma las conexiones que
  recibirá `sistema.elf`, lo lanza en modo de prueba (levanta sus servicios en
  memoria) y comprueba que cada mensaje de `entorno` va y vuelve igual. No toma
  la consola ni lee ningún disco.
- `video`, parte de pantalla (la corre el servicio de video a pedido): cuentas
  de plazos contra lo leído de la gráfica en marcha, conectores y EDID, cuadros y
  aviso de blanqueo; después cambia la superficie, pone un segundo plano, un
  cursor y una curva de color y pasa por hasta tres modos, y comprueba cada cosa
  con la suma de la imagen que sale. La imagen se apaga unos segundos en cada
  cambio de modo y al final vuelve la del firmware. Detalle en la declaración
  [video-pantalla](video-pantalla.md).
- `video`, parte de dibujo ([video-dibujo](video-dibujo.md), investigación
  [I-054](../investigacion/externa/I-054.md)): el servicio corre
  `dibujo::probar` y la sección muestra una línea por prueba. Compara píxeles
  conocidos (triángulo, recorte, color interpolado, textura bilineal y con alfa,
  mezclas y profundidad), manda trabajos de clientes de gráficos, cómputo y
  copias en su propio espacio, comprueba que se rechazan las órdenes
  privilegiadas, y que un cliente que escribe en memoria ajena falla con su
  informe sin cambiarla ni afectar a otro cliente. Todo ocurre en memoria propia
  de la prueba; no cambia lo que se ve en pantalla.
- `raid`: la pieza [raid](raid.md) sobre discos en memoria que fallan a pedido
  (sectores ilegibles, escrituras rechazadas, corte de luz) y, en partes de 2
  MiB de la zona `Uso::Raid` de la USB, un RAID1 y un RAID5 que se detienen y
  se vuelven a armar.
- `máquinas virtuales` (después de `hora`): con un recurso `Virtualizacion`
  derivado del raíz, arma máquinas completas de la pieza
  [maquinas](maquinas.md) y corre invitados propios que ejercitan desde dentro
  cada aparato (serie, PIC, IOAPIC, APIC, PIT, HPET, RTC, 8042, ACPI), cada
  forma de instrucción sobre MMIO, dos procesadores, pausa, reinicio y triple
  fallo, cada una en un hilo con plazo y con el volcado de la máquina si no
  termina; sin SVM ni VT-x se muestran como no soportadas.
- Después del resumen, solo con la opción de arranque
  `probar_fallo=canario` o `probar_fallo=pila_sombra`, espera 10 s y pide al
  núcleo que se detenga a propósito (`fallo_a_proposito`), para ver la
  pantalla de fallos y el volcado en el arranque siguiente.
- **capas** (`pruebas/capas.rs`): lanza `CAPAS.ELF` y arma en su zona de la
  USB de pruebas FAT sobre cifrado sobre volumen sobre RAID1; comprueba bases
  pisadas y de solo lectura, nodos en uso, orden de cierre, volver a armar y
  releer, clave incorrecta y apagado.
- `maquinas_virtio` (sección «aparatos virtuales: PCI y virtio», llamada desde
  `maquinas`): un conductor de prueba hace de invitado sobre memoria, bus,
  buzón de MSI y línea INTx de prueba y ejercita el puente PCI y cada aparato
  virtio, y los ataques de un invitado hostil, sin procesador virtual; y dos
  invitados reales que usan virtio-blk y virtio-net por PCI con MSI-X. No toca
  ningún disco. Ver `virtio`.

**Sincronización de la hora por red** ([hora](hora.md)): lanza `hora.elf` con
los canales `hora` y `red` y los recursos de reloj y energía, lo pone a observar
y lo prueba contra servidores NTP simulados sobre el bucle local (selección, KoD,
marca ajena); lo deja corregir 50 ms durante 2,5 s y devuelve el reloj con
`RelojParedFijar` (la única vez que `inicio` toca la hora); mide contra
servidores públicos si hay salida y cierra el servicio.

**Lo que no hace, a propósito.** No toca el controlador del disco SATA ni el
USB de arranque (solo los muestra), no escribe la configuración de ningún
aparato, no les da acceso de maestro de bus ni los reinicia, no deja
variables de UEFI nuevas (la única que escribe la borra), no llama a
`Apagar`, `Reiniciar` ni `Suspender`, no deja cambiada la hora de pared y no usa
`MaquinaTrampa` (la interfaz no define los tipos de trampa) ni
`MemoriaFisica`. Al servicio `politica-energia` nunca le pide ni le
configura `apagar`, `reiniciar` ni `suspender`, ni le pone `ESTADO_SUSPENSION`
en 4. Al servicio `hibernar` nunca le pide `HIBERNAR` si hay partición de
hibernación, y nunca crea particiones ni toca una tabla de particiones. La interfaz de energía no trae temperatura, así que no se
mide.
- `respaldo` (memoria de respaldo e intercambio): va después de la USB y de la zona de pruebas. Lanza el servicio [respaldo](respaldo.md), le excluye el anfitrión o `usb`, `disco` y `administrador`, y expulsa la memoria de un proceso testigo (contenido conocido que tiene que volver igual) con la memoria comprimida, un aparato en memoria y la zona `Uso::Respaldo` de la USB. Al terminar quita todos los almacenes y termina el testigo y el servicio.

**Volúmenes lógicos** (`volumenes.rs`, pieza [volumenes](volumenes.md)): en
discos en memoria, cada operación con su contenido comprobado, cortes en cada
escritura, físico faltante y metadatos dañados; en la zona `Volumenes` de la
partición de pruebas de la USB borra el principio de sus dos partes y arma un
grupo con FAT e instantánea, lo cierra y lo vuelve a abrir.

### Manejadores que no corren siempre
`en_caliente`: un hilo lanza los de `Cuando` distinto de `Siempre` que tengan un aparato, al
encender y cuando aparezca uno. Los `ConAparatoOPedido` (`impresion`, `camara` y `buses`) se lanzan además con
el primer pedido: `a_pedido` entrega a `sistema` un extremo de canal antes de que el servicio
exista, un hilo espera a que llegue algo y, al lanzarlo, le pasa el otro extremo con
`CONECTAR`. Si no se puede lanzar, el que pidió ve la conexión cerrada. `sistema` recibe así
también su conexión con `buses` (`recibe::BUSES`), haya arrancado ya o no.

`sistema` no recibe los archivos de controladores ni los de las pruebas: un mensaje lleva
128 manijas.
`integracion` solo se ofrece dentro de una máquina virtual y arranca con el primer pedido.

## Se toca libremente

- El texto de las líneas, los tiempos de espera y los tamaños de las pruebas.
- Agregar pruebas nuevas en un módulo de `src/pruebas/` con `informe.probar`.
- El orden de las secciones en `main.rs`, salvo que `aparatos` va último antes
  del fallo final (ver abajo) y `arranque` va antes de tomar las manijas.

## No tocar sin revisar

- `ensamblador.rs` (codificación): ver la zona protegida; toda instrucción
  nueva se verifica byte a byte contra el manual del procesador.
- `hijos.rs#Pagina`: la disposición se comparte con los programas de los hijos
  por `offset_of!`; cualquier cambio de campos pide revisar `programas.rs`.
- `pruebas/avisos.rs#inicio_leer_reparado`: el rango y el reparo.
- `pruebas/aparatos.rs#elegir`: la regla que protege el almacenamiento.
- `entrar.rs#conexiones`: la conexión con `disco` que recibe `sistema` puede
  escribir; `sistema` solo se la pasa al ancla.
- `pruebas/disco.rs`: toda petición va por la conexión de solo lectura; una
  prueba que escriba va en la zona de pruebas.
- `pruebas/hibernar.rs`: `HIBERNAR` solo se pide cuando `BUSCAR` dijo que no
  hay partición; con partición, pedirlo apaga la máquina y escribe en el
  disco.

## Dónde tener más cuidado
- **Recursos de un solo dueño** (el transporte del depurador, un puerto
  UDP, un aparato): para saber si un programa lanzado ya los tomó se espera
  su aviso (canal `estado` de `depuracion-red`); intentar tomarlos antes
  compite con él y se los puede robar ([E-041](../errores/E-041.md)).
- **Cada prueba mide lo que promete la declaración de la pieza**, no una
  idea propia de cómo debería ser: la de rutas exigía métricas distintas
  que `red` no promete ([E-053](../errores/E-053.md)).
- **Un trozo de los datos de prueba se toma solo dentro de su largo**:
  `lineas()` de la prueba de NTFS mide 24 000 bytes; lo que pida más se arma
  repitiéndolas ([E-087](../errores/E-087.md)).
- **Las pruebas de `servicio_archivos` comparten el espacio principal**: un
  nombre que una prueba espera que «no exista» se elige distinto de todo lo que
  otra deja (`/propio` es un enlace a sí mismo de la de enlaces simbólicos,
  [E-117](../errores/E-117.md)).
- **Las pruebas que montan y desmontan se corren con `probar_limpio`**: si
  fallan a medias desmontan lo que dejaron, porque las imágenes copiadas llevan
  el mismo identificador de volumen y el servicio rechaza montarlo dos veces;
  un montaje que queda hace fallar a las siguientes con «ocupado»
  ([E-118](../errores/E-118.md)). Las que dejan montajes a propósito no la usan.
- **Lo que la prueba lee del texto guardado por `usuarios` lo parte con el
  lector del formato** (`formato::campos`), no por cada «:», que también
  aparece escapado dentro de un campo ([E-119](../errores/E-119.md)).
- **Los nombres derivados que una prueba espera** (nombres cortos de NTFS) se
  calculan con la regla de la declaración de la pieza ([E-115](../errores/E-115.md)).
- **Una prueba que usa un formato sin el árbol de nombres hace lo que este
  haría**: tras `desenlazar` (o lo que deje un nodo sin enlaces), `liberar`
  si mide el espacio devuelto; si no, el huérfano conserva sus datos
  ([E-111](../errores/E-111.md)).
- **Lo que la prueba final del servicio `archivos` cuenta** (fallos de
  vaciado esperados) se pone al día cada vez que una prueba nueva provoca uno
  a propósito ([E-089](../errores/E-089.md)).
- **Lo que una prueba espera de una imagen hecha con una herramienta de
  afuera** (e2fsprogs) se comprueba antes en la imagen: `debugfs
  journal_write` no cambia el tamaño de los archivos y `mke2fs -d` no deja en
  línea un directorio que no cabe en `i_block` ([E-095](../errores/E-095.md),
  [E-097](../errores/E-097.md)).
- **El «antes» de una comparación se mide justo antes de la acción que se
  compara**: la prueba de la reserva de ext4 por el servicio lo medía antes de
  liberar el archivo de la credencial común ([E-100](../errores/E-100.md)).
- **Esperar `CORRIENDO` de un hilo recién arrancado** vale desde que el
  núcleo la pone al arrancarlo ([E-051](../errores/E-051.md)).
- **Lo que se consulta de un socket de `red` se pide por la conexión que lo
  abrió**: las conexiones TCP que se abren en otro hilo (porque `CONECTAR_TCP`
  espera a ESTABLECIDA mientras la prueba hace de par) usan
  `tcp::conectar_aparte`, que devuelve también su dueño, y `ESTADO_TCP` va por él
  ([E-126](../errores/E-126.md)).
- **Lo que la prueba de red manda como válido se contrasta con las reglas de la
  pieza y de su RFC**: una redirección de IPv6 a otro router lleva su dirección de
  enlace local ([E-128](../errores/E-128.md)); el orden de RFC 6724 se calcula regla
  por regla con los datos de la prueba ([E-131](../errores/E-131.md)); un nombre con
  varias direcciones de una familia alterna las familias al conectar
  ([E-130](../errores/E-130.md)).
- **Las pruebas de red comparten un solo servicio**: lo que dejó una prueba (un
  servidor DNS anunciado, una ruta, un vecino) sigue ahí en la siguiente. Una
  prueba que comprueba de dónde vino un dato usa un valor que solo esa fuente
  entrega ([E-132](../errores/E-132.md)). La que enseña algo que dura (el MTU de un
  camino, una redirección) usa un destino propio; antes de comprobar que no hubo
  respuesta se vacía la cola del par, y lo que no debe salir se busca por su destino
  ([E-140](../errores/E-140.md)). El par simulado confirma solo lo que vio llegar
  ([E-144](../errores/E-144.md)).
- **Una prueba de TCP que duerme con datos sin confirmar** abre la conexión con un RTT
  simulado mucho mayor que sus esperas, o la sonda de cola sale en medio
  ([E-141](../errores/E-141.md)).
- **Cada intercambio de DHCPv6 lleva su transacción**: el `REQUEST` no repite la del
  `SOLICIT` ([E-142](../errores/E-142.md)).
- **Lo que una prueba borra por el camino** no puede estar en lo que espera al final
  ([E-134](../errores/E-134.md)).
- **Un espacio de nombres copia comparte los volúmenes** y separa los montajes: su
  independencia se mira dentro de un montaje propio ([E-135](../errores/E-135.md)).

- **`politica_energia` va después de `plataforma`**: la prueba de frecuencia
  de `plataforma` cambia y restaura la política del núcleo antes de que el
  servicio la tome; desde que el servicio corre, la política la pide él.
  Los archivos del paquete se quedan en el `Inicio` todo el programa: los
  usan, por nombre, `cargador dinámico`, `politica_energia`, `fat`, `ext4`,
  `ntfs`, `servicio_archivos` (`archivos.elf` y las tres imágenes FAT),
  `administrador`, `disco`, `hibernar`, `sonido`, `red`, `usb`, `anfitrion` y
  `depuracion_red`;
  ninguna sección los toma.
- **`servicio_usuarios` va justo después de `servicio_archivos`**: levanta
  sus propios `archivos` y `usuarios`, no pide ningún aparato y termina los
  dos procesos al acabar. Tarda varios segundos: deriva contraseñas con
  Argon2id (la primera, con los 19 MiB de verdad) y espera de verdad las
  esperas del bloqueo (con una política corta que la propia sección fija).
- **`configuracion` va después de `servicio_usuarios`**: lanza sus propios
  `archivos`, `usuarios` y `configuracion` y un `ancla` de mentira en un hilo,
  todo en memoria; termina los procesos y el hilo al acabar.
- **`servicio_archivos` va justo después de `archivos`** y antes del
  administrador: no pide ningún aparato. Tarda unos segundos por los plazos
  de la escritura diferida (los mide de verdad, con un plazo corto que la
  propia sección configura y restaura). Las imágenes FAT del paquete son de
  solo lectura: la sección las copia a una memoria propia antes de montarlas
  (una imagen sin derecho de escribir se monta de solo lectura) y la
  imagen que se mira para ver cuándo llegó lo escrito es esa copia.
- **`hibernar` va después de `disco`** (escribe por él) y necesita la
  conexión de `politica_energia` y el reparto de manejadores (para saber qué
  proceso corre el disco: el `anfitrion`, en la máquina de César, con `usb` y
  `red` dentro, [E-047](../errores/E-047.md)); si el disco no corre, su
  sección dice por qué y no lanza el servicio.
- **`sonido` va después de `aparatos`**: pide sus controladores al
  administrador y la prueba de aparatos puede haber entregado y devuelto uno
  de la misma clase; el servicio queda corriendo.
- **`red` va después de `administrador` y antes de `aparatos`**: pide su
  Ethernet al administrador, y la prueba de aparatos salta los aparatos que ya
  están entregados.
- **`usb` va justo después de `aparatos`.** Cada controlador que el servicio
  USB pide al administrador es un aviso `ENTREGADO` del núcleo; la prueba de
  avisos de `aparatos` espera consecutivos y solo los suyos. Si `usb` comparte
  anfitrión con `disco` o `red`, arranca en el lugar de la primera de esas
  secciones y sus avisos llegan antes: la prueba de avisos acepta hasta 32.
- **`hibernacion` congela y descongela todos los procesos menos `inicio`**,
  incluido el servicio `politica-energia` (que da su conformidad al aviso de
  suspensión al leer sus eventos). Una falla entre preparar y cancelar
  igual cancela: si la cancelación fallara, los procesos quedarían
  congelados y el informe lo dice.
- **`manejadores` va después de `administrador` y antes de `disco`**: el reparto
  necesita la lista del administrador, y cada sección pide su canal a él.
  Un manejador de otra máquina que comparta grupo con otro de otra sección
  (por ejemplo `sonido` con `disco`) arrancaría junto con el primero, antes de
  `aparatos`, y su aparato ya no estaría libre para esa prueba.
- **`red` se lanza antes que `usb` y queda corriendo**: `usb` recibe de él una
  conexión (canal `red`) para registrar las interfaces RNDIS: del anfitrión,
  si comparten proceso, o de `inicio`, que la abre en la sección `red` y la
  pasa en el mensaje inicial de `usb` si corre como programa propio. La
  sección `red` conserva su servicio y su conexión hasta el final
  precisamente para eso y para la sección `rndis`.
- **`rndis` va después de `usb`** y lee de él el árbol y el registro, y de
  `red` las interfaces. Lo que depende del celular (que esté conectado, que
  tenga activo el uso de internet por USB y que su red dé DHCP) no lo
  controla este programa: la sección dice qué pasó, y si algo falla, deja
  debajo el registro del servicio `usb` y el diario de la interfaz.
- **`aparatos` va al final, solo seguido de `sonido`, `usb`, `rndis` y del fallo no atendido.** Habilitar un puerto de entrada y salida mal
  concedido produce una excepción del procesador que mata el proceso; si
  pasara antes, las demás pruebas no correrían.
- **El resumen va al final de todo (E-016).** La consola no tiene retroceso:
  lo que sale después del resumen lo empuja fuera de la pantalla. Por eso el
  fallo no atendido, cuya pantalla de fallo ocupa muchas líneas, va antes, y
  la línea por segundo se reescribe en el mismo renglón con `\r`.
- **`PantallaObtener` suelta la pantalla al terminar** (cierra la manija y
  desmapea): mientras el programa la tiene, la consola no dibuja (E-014).
- **`RegistroLeer` entrega entradas con cabecera binaria**: se separan con su
  formato antes de mostrar el texto (E-015).
- **Un hilo auxiliar que falla al prepararse lo anota** (paso y error) y la
  prueba lo muestra; nunca termina en silencio dejando a la prueba esperando
  (E-017).
- **Cada prueba se escribe contra la declaración de la pieza que ejercita**
  (E-019): si la declaración rechaza algo, la prueba comprueba el rechazo; si
  fija un orden, la prueba sigue ese orden (E-021).
- **Los hijos no tienen memoria dinámica ni biblioteca**: son código de
  máquina. Un hijo que haga más que lo ya hecho debe armarse con el
  ensamblador, no con funciones de Rust.
- **Nada de coma flotante** (el objetivo no la tiene por hardware) ni
  desbordes aritméticos (la compilación de producción los comprueba): se usan
  operaciones saturantes.
- **La construcción de usuario** produce un ejecutable independiente de la
  posición con el modelo de código por defecto del objetivo
  `x86_64-unknown-none` (el mismo con que vienen compilados `core` y `alloc`;
  otro modelo choca con ellos en la optimización entre crates, ver
  [E-005](../errores/E-005.md)). Al ser PIE todo el código usa direcciones
  relativas a RIP, y el enlazador rechazaría cualquier reubicación absoluta de
  32 bits. `build.rs` pasa las opciones de enlace (`-pie`, sin cargador
  dinámico, páginas de 4 KiB, segmentos separados).
- **Valores que el programa supone del núcleo** y que una prueba fallida
  señala si no se cumplen: `Dormir` devuelve bien al llegar el plazo; la
  escritura sobre una página limpia de un paginador no bloquea al escritor;
  `ConsultarSucias` produce paquetes de sucias; los límites de hilos de un
  grupo se cuentan al crear el hilo; `RangoReparo` deja `rax = -DireccionInvalida`;
  la intercepción de `hlt` sale con el código 0x78; `PuertosEs`
  habilita de verdad `in` y `out`; `procesador_virtual_crear` recibe la
  dirección de invitado en la que empieza a correr.

## Pruebas

Este programa es la prueba: se corre arrancando desde USB en la máquina real
([D-012](../decisiones/D-012.md), [D-035](../decisiones/D-035.md)). No tiene
pruebas automáticas propias; cada línea del informe es una comprobación que
termina en `bien` o en el error exacto. El resumen final cuenta las bien, las
que fallaron y las no soportadas, y nombra cada una de las dos últimas.
