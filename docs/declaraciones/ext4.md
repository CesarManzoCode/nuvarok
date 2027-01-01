---
id: ext4
tipo: declaracion
capa: pieza
codigo: usuario/ext4
depende_de: [comun]
decisiones: [D-011, D-012, D-017, D-021, D-029, D-030, D-031, D-035, D-039, D-045]
errores: [E-076, E-095, E-096, E-097, E-098, E-099, E-276, E-279, E-282, E-284, E-290, E-294, E-295, E-296, E-297, E-298, E-299, E-300, E-301, E-306]
zonas_protegidas:
  - ruta: usuario/ext4/src/diario.rs#reproducir_diario
    huella: ""
    motivo: "Reproduce las transacciones pendientes del diario: decide dónde acaba el diario, qué bloques revocan otros y qué se escribe en el volumen. Se comprueba todo antes de escribir; aflojar una suma, o seguir en el mismo registro cuando `puede_seguir` dice que no, puede escribir basura encima de metadatos buenos."
  - ruta: usuario/ext4/src/diario.rs#confirmar_diario
    huella: ""
    motivo: "Escribe una transacción en el diario con el orden que da la garantía (datos, descriptor y bloques, vaciar, confirmación, vaciar, y solo entonces el lugar definitivo). Cambiar el orden o quitar un vaciar hace que un corte de luz deje el volumen a medias."
  - ruta: usuario/ext4/src/asignacion.rs#asignar_bloques
    huella: ""
    motivo: "Elige bloques libres y nunca reutiliza uno liberado en la transacción abierta ni uno que cae sobre estructuras fijas (superbloque, descriptores, mapas, tabla de nodos). Un error aquí reparte un mismo bloque entre dos dueños."
  - ruta: usuario/ext4/src/indice.rs#dx_insertar
    huella: ""
    motivo: "Inserta en un directorio con índice por hash, dividiendo hojas, nodos y la raíz. Lo leen el núcleo de Linux y e2fsck: una clave fuera de orden o un límite mal puesto hace que otros sistemas no encuentren archivos."
  - ruta: usuario/ext4/src/rapido.rs#reproducir_rapido
    huella: ""
    motivo: "Aplica un commit rápido pendiente: cambia mapas de extents, libera y marca bloques y nodos y agrega o quita nombres. Aflojar la validación (cabeza, cola, suma, secuencia) o el orden con el que se confirma y se invalida el área puede aplicar a medias, dos veces o sobre datos que ya no son los del volumen."
  - ruta: usuario/ext4/src/indice.rs#dx_compactar
    huella: ""
    motivo: "Rearma el índice de un directorio vaciado reusando sus bloques y liberando los que sobran. Un límite mal puesto o una hoja que se pierde hace que otros sistemas no encuentren archivos o que se libere un bloque en uso."
---

# ext4

Sistema de archivos ext2, ext3 y ext4 en modo usuario (`usuario/ext4`, crate
`ext4`), escrito el 2026-12-20. Es una de las piezas que van encima de la base
([D-030](../decisiones/D-030.md)) y la segunda que implementa el rasgo
`SistemaArchivos` de [comun](comun.md), después de [fat](fat.md). Lo aprendido
del formato y de cómo lo hacen los grandes está en
[I-033](../investigacion/externa/I-033.md); se toman principios generales, sin
copiar código de nadie ([D-011](../decisiones/D-011.md),
[D-045](../decisiones/D-045.md)). No tiene nada propio de Linux más allá del
formato del disco, que es lo que César quiere poder leer
([D-021](../decisiones/D-021.md), [D-031](../decisiones/D-031.md)); en Nuvarok
el formato es solo una pieza más ([D-029](../decisiones/D-029.md)).

## Qué hace y qué promete

Código en Rust `#![no_std]` con `alloc`, sin dependencias fuera de `comun` y sin
`unsafe` salvo la instrucción `crc32` del procesador (`crc.rs`). No llama al núcleo: corre en cualquier programa de usuario que le
dé un aparato de bloques (`comun::bloques::AparatoBloques`). **Solo
trabaja sobre el aparato que le entregan**; las pruebas usan discos en
memoria.

### Lo que expone
- `ext4::reconocer(&mut aparato) -> bool` y `ext4::montar(aparato, opciones)
  -> Result<Volumen<B>, ErrorArchivos>`, según el contrato de
  `comun::archivos`. `Volumen<B>` implementa `SistemaArchivos`.
- `ext4::montar_con_diario(aparato, aparato_del_diario, opciones)`: igual,
  para un volumen cuyo diario está en otro aparato (`mke2fs -J device=…`). El
  aparato del diario es un `AparatoBloques + 'static`. Sin él, `montar` monta
  de solo lectura y dice por qué.
- `Volumen::desmontar(self) -> (B, Result<(), ErrorArchivos>)` (deja el
  volumen limpio y devuelve el aparato aunque falle), `desmontar_con_diario`
  (devuelve también el aparato del diario, si había) y `Volumen::en_aparato`.
- `poner_credencial(Option<Credencial>)` (método de `SistemaArchivos`, ya no uno
  propio; ver [comun](comun.md)) y `bloques_reservados()`: quién pide las
  operaciones, para los bloques reservados (ver «Escritura y orden»). Lo llama el
  servicio [archivos](archivos.md) antes de cada operación que modifica y al
  llevar lo diferido; sin credencial, la reserva se respeta.
- `montar_explicado(aparato, opciones) -> Result<Volumen<B>, FalloMontaje>`:
  como `montar`, y si no puede da también el motivo completo (`FalloMontaje {
  error, motivo }`: el detalle del daño o la característica que no sabe leer;
  el servicio lo entrega a quien montó, D-035).
- `solo_lectura()`, `motivo_solo_lectura()` (por qué un volumen que se pidió
  con escritura montó de solo lectura), `avisos()` (lo que hizo al montar:
  transacciones reproducidas, huérfanos recogidos…) y `detalle_dano()` (el
  detalle completo del último `Corrupto`: qué estructura, en qué bloque, qué
  se esperaba y qué se encontró).
- Atributos extendidos: `listar_atributos_extendidos`,
  `leer_atributo_extendido`, `poner_atributo_extendido`,
  `quitar_atributo_extendido`, `separar_nombre`, `Atributo`. El rasgo
  `SistemaArchivos` los da con `listar_extendidos`, `leer_extendido` y
  `fijar_extendido`.
- Diagnóstico y pruebas: `diagnosticar(nodo)` (`DiagnosticoNodo`: extents,
  profundidad, tramos, índice, datos en línea, enlace rápido, bloques,
  primer bloque), `ubicacion_del_nodo`, `bloque_fisico(nodo, bloque_lógico)`,
  `aparato()`, `tiene_diario()`,
  `tiene_sumas()`, `transacciones_confirmadas()` y `comprobar()`
  (`Comprobacion`): cuenta los bloques de cada dueño contra los mapas de bits
  y los contadores de grupo, para que una prueba demuestre que no se perdió
  ni se compartió ningún bloque. No es un `fsck`.

### Formatear (`formatear.rs`, 2026-12-22)
`formatear(aparato, &OpcionesFormato { etiqueta, uuid, ahora_s }) ->
Result<B, ErrorFormato<B>>` borra el aparato y crea un ext4 vacío; si falla
devuelve el aparato, el error y en qué paso fue. Sirve de `MINIMO_FORMATO`
(8 MiB) a muchos TiB, con sectores de 512 a 4096 bytes.
- Bloques de 1024 bytes bajo 64 MiB y de 4096 desde ahí; un nodo cada 4 KiB
  bajo 512 MiB, cada 16 KiB hasta 4 TiB y cada 32 KiB más allá; nodos de 256
  bytes; `64bit` solo si hacen falta más de 2^32 bloques.
- Como `mkfs.ext4` menos el redimensionado: `has_journal`, `ext_attr`,
  `dir_index`, `filetype`, `extent`, `flex_bg` (16 grupos), `sparse_super`,
  `large_file`, `huge_file`, `dir_nlink`, `extra_isize`, `metadata_csum`; sin
  `resize_inode` ni `orphan_file`; 5 % reservado. Raíz 0:0 `0755` y
  `lost+found` de 16 KiB.
- Diario en el nodo 8, con sumas v3 y el tamaño de la tabla de `mke2fs`
  (1024 a 131072 bloques), a mitad del volumen, en hasta cuatro tramos.
- **Tarda segundos en una USB lenta**: pone en ceros el primer MiB (firmas
  viejas), escribe en trozos de hasta 1 MiB, solo escribe la tabla de nodos del
  primer grupo (los demás quedan `INODE_UNINIT`, y `BLOCK_UNINIT` los que solo
  tienen lo suyo) y del diario su primer MiB.
- El superbloque primario va **al final**, detrás de una barrera: un formateo
  cortado no se reconoce.

### Formato leído y escrito
- **Superbloque y grupos**: descriptores de 32 y 64 bytes, `flex_bg`,
  `meta_bg`, grupos `INODE_UNINIT`/`BLOCK_UNINIT`, mapas de bits con las
  sumas, nodos de cualquier tamaño (128 en ext3, 256 hoy), tiempos finos y de
  creación, `huge_file`, `large_file`, `dir_nlink`.
- **Mapa de bloques**: extents de varios niveles (leer, insertar, dividir
  nodos, crecer la raíz, truncar, preasignar) y mapa clásico con simple, doble
  y triple indirecto. Archivos con huecos (leen ceros y no ocupan bloques).
  Al terminar de truncar, si lo que queda del mapa cabe en el nodo (hasta
  cuatro extents), el árbol **baja a la raíz** y sus bloques internos se
  liberan y se revocan: lo achicado ocupa lo mismo que lo que nunca creció
  ([E-098](../errores/E-098.md)).
- **Directorios**: lineales y con índice por hash (`legacy`, `half_md4`,
  `tea`, con y sin signo), leer y escribir. Al crecer un directorio lineal de
  un bloque se convierte en índice; las hojas, los nodos internos y la raíz se
  dividen cuando hace falta. Con `metadata_csum` cada bloque lleva su suma.
  Cuando se vacía una hoja de un directorio con índice y las hojas vacías ya
  son la mitad de los bloques, el índice se **compacta**: se juntan las
  entradas vivas en hojas llenas hasta tres cuartos, se arma de nuevo el
  árbol sobre los mismos bloques y se liberan los que sobran (solo si así
  queda en la mitad o menos). Un directorio que queda sin entradas vuelve a
  ser lineal, de un bloque. El orden es el del hash, que no cambia, así que
  las posiciones de lectura siguen valiendo. Solo se compacta si el índice nuevo
  cabe en el umbral de la transacción; si no, se vuelve a mirar más adelante.
  Lo que sobra se libera en la misma operación, en una tanda de 1024 bloques; si
  queda más, el directorio (con su tamaño ya reducido) queda de huérfano en esa
  transacción y el resto se libera por tandas al terminar la operación
  (`cola_pendiente`, `soltar_cola`): `dir_liberar_cola` nunca confirma.
- **`metadata_csum` y `gdt_csum`**: se comprueban al leer y se recalculan al
  escribir en superbloque, descriptores, mapas, nodos, extents, directorios,
  índice, atributos, archivo de huérfanos y diario. Una suma que no cuadra da
  `Corrupto` y deja el detalle ([D-035](../decisiones/D-035.md)); nunca se
  «arregla» ni se escribe encima de un dato dañado.
- **Enlaces simbólicos** rápidos (en el propio nodo) y lentos (en un bloque).
- **Datos en línea** (`inline_data`), de archivos y de directorios, leer y
  escribir. Un archivo guarda los primeros 60 bytes en `i_block` y el resto en
  el valor del atributo `system.data`, que tiene que quedar dentro del nodo
  (va primero en el área de atributos del nodo); un directorio guarda en
  `i_block` el nodo padre y una primera área de entradas de 56 bytes, y en
  `system.data` una segunda área. La capacidad es 60 más lo que sobra en el
  nodo después de los demás atributos (unos 128 bytes con nodos de 256). Los
  archivos y directorios **nuevos nacen en línea** si el volumen lo tiene y el
  nodo trae área de atributos; escribir, achicar, estirar y agregar o quitar
  entradas se quedan en el nodo mientras quepan, y si no, el contenido pasa a
  bloques de una vez (no vuelve al nodo al achicar). Las posiciones de un
  directorio en línea son las de su futuro bloque 0 («Posiciones de
  directorio»).
- **Atributos extendidos** en el nodo y en un bloque aparte (con conteo de
  referencias).
- **Huérfanos**: lista clásica (`s_last_orphan` y `i_dtime`) y archivo de
  huérfanos (`orphan_file`). Un nodo desenlazado que se conserva hasta
  `liberar` queda anotado en el disco; al montar con escritura se recogen los
  que dejó un cierre sin terminar: uno sin enlaces se libera entero, aunque su
  tamaño ya sea cero, y a uno con enlaces (archivo o directorio) se le libera
  todo lo que el mapa tiene más allá de su tamaño. Los truncamientos grandes se hacen por
  tandas protegidas por la lista: en un archivo con extents, de 16384 bloques o
  hasta que la transacción llega a su umbral; con el mapa clásico y en los
  directorios, de 1024 bloques.
- **Commits rápidos (`fast_commit`) pendientes**: el área del final del
  diario (`s_num_fc_blks` bloques, 256 si vale cero) se lee al montar si el
  volumen pide recuperar y el diario trae la característica. Se aplican los
  commits completos (cabeza, etiquetas, cola con suma crc32c) cuya secuencia es
  la que sigue a la última transacción del registro normal: nodos (`INODE`),
  rangos de extents (`ADD_RANGE`, `DEL_RANGE`) y nombres (`CREAT`, `LINK`,
  `UNLINK`). Lo que viene después de un commit incompleto o con la suma o la
  secuencia mal no se aplica y no es un error: es lo que Linux hace. Detalle y
  orden en `rapido.rs`. Mientras se reproduce, los bloques que nombran los
  `ADD_RANGE` no se asignan para nada más, y los que la reproducción libera sí
  se pueden usar: solo reciben metadatos, que van al diario en la misma
  transacción (escrito el 2026-12-23, sin probar en la máquina real).
- **Diario jbd2**: superbloque v1 y v2, descriptores con etiquetas de las
  tres disposiciones (v1, v2 y v3, 32 y 64 bits), revocaciones, confirmaciones,
  escape de la firma, suma v2 y v3; recuperación en un solo
  recorrido, leído en trozos de hasta 256 bloques: se comprueba todo y después se
  aplica solo la última versión de cada bloque. Escritura por transacciones.
  El diario puede estar en el propio volumen (nodo 8 u otro) o **en otro
  aparato**: se comprueba que el aparato sea de diario, que su UUID sea el que
  el volumen guarda y que el volumen figure entre sus usuarios; los bloques
  del registro son los del aparato, y se vacían los dos aparatos en el orden
  de siempre.

### Escritura y orden
- Los **metadatos** pasan por la transacción en curso (`sucios`); los **datos**
  van directo al aparato antes de confirmar (modo ordenado). Ninguna escritura
  directa cambia bytes que el archivo muestra con los metadatos confirmados,
  salvo la que pidió el programa: **achicar no escribe datos** (solo cambia el
  tamaño y libera); los bytes que quedan en el último bloque después del fin
  los pone en ceros quien **agranda** (`ceros_tras_el_fin`, antes de escribir
  más allá del fin o de `truncar` hacia arriba), y como esa escritura cae
  después del fin vigente, un corte de luz no deja nada a la vista
  ([E-096](../errores/E-096.md)). Sin diario (ext2),
  los datos se vacían y después los metadatos se escriben por número de bloque,
  sin garantía ante un corte (como el ext2 de siempre; lo repara `e2fsck`), y
  las capacidades `REGISTRO` y `RENOMBRAR_ATOMICO` no se declaran.
- `asegurar(nodo)` solo confirma si ese nodo cambió en la transacción en curso
  ([E-279](../errores/E-279.md)): toda operación tiene que escribir los nodos que toca.
- Una transacción confirma así: datos a su lugar y bloques al diario, `vaciar`, confirmación,
  `vaciar`, lugar definitivo sin prisa (`escribir_despues`), y el diario se marca
  vacío cuando todo está en su lugar (punto de control, con `asentar`), al llenarse
  o al desmontar; al pasar la mitad y los tres cuartos lo avisa (`asentar_pronto`), para que al llenarse quede poco. `vaciar()` del rasgo es una barrera: confirma y vacía el aparato;
  lo que falte poner en su lugar lo tiene el diario
  ([E-276](../errores/E-276.md)).
- Cada operación del rasgo es **atómica**: se toma una instantánea del estado
  en memoria (contadores, superbloque, huérfanos) y un mapa de deshacer, y si
  algo falla a medias todo vuelve a como estaba. Las operaciones largas
  (truncar mucho, escribir mucho) confirman por tandas en lugares seguros
  (`paso_intermedio`), siempre con el nodo protegido por la lista de huérfanos.
- Un bloque **liberado en la transacción abierta no se reutiliza** hasta que se
  confirma (salvo en la reproducción de un commit rápido, que no escribe datos);
  los de metadatos liberados (directorios y enlaces lentos incluidos)
  se **revocan** para que una reproducción posterior no los pise.
- Al montar con escritura y diario, se marca `needs_recovery` antes de la primera
  escritura y se desmarca al desmontar limpio, después del punto de control; el
  estado «válido» del superbloque se quita al montar y se pone al desmontar.
- Al montar con escritura y diario pendiente, los bloques van a su lugar sin prisa
  y lo nuevo se escribe **a continuación en el mismo registro**, que los conserva
  hasta el punto de control: montar no espera a que lleguen al medio
  ([E-282](../errores/E-282.md)). Si el registro da la vuelta, le falta formato,
  permite confirmar sin barrera o trae área de commits rápidos (`puede_seguir`),
  se ponen todos, se vacía el aparato y el registro empieza de nuevo.
- Un montaje de **solo lectura** con diario pendiente lo reproduce en una
  superposición en memoria (tope de 96 MiB) sin escribir un solo bloque al
  aparato; lo mismo vale para un commit rápido pendiente.
- Con escritura, un **commit rápido** se aplica entero en la transacción del
  volumen y se confirma de una vez, con la secuencia del propio commit rápido.
  El superbloque del diario se retiene (no se escribe al montar) y se reescribe
  **antes del primer bloque** de esa transacción, apuntando a donde empieza y
  con su secuencia; nunca se escribe sobre el registro al que apunta el
  superbloque que está en el disco ([E-099](../errores/E-099.md)). Si la luz se
  corta antes de la confirmación, la exploración no encuentra nada completo y
  el commit rápido sigue valiendo en el próximo montaje; si se corta después,
  la transacción ya lo trae y la secuencia que sigue lo deja sin efecto. Al
  final se invalida el área rápida.
- **Bloques reservados** (`r_blocks_count`): quien no tiene la credencial del
  dueño de la máquina, ni es el usuario `s_def_resuid`, ni es miembro del
  grupo `s_def_resgid`, no puede usar los últimos `r_blocks_count` bloques
  libres: al asignar, si lo libre no pasa de la reserva da `SinEspacio`, y
  `bloques_disponibles` los descuenta. Las operaciones internas del volumen
  (reproducir un commit rápido) pueden usarlos. Sin credencial puesta, la
  reserva se respeta.
- Un grupo `INODE_UNINIT` sin `INODE_ZEROED` tiene su tabla de nodos **puesta
  en ceros directo en el aparato** antes de tomar su primer nodo; si se corta
  la luz a medias el grupo sigue «sin iniciar» en el disco y se repite. En un
  montaje de solo lectura que reproduce en memoria no se escribe nada.
- `poner_hora` se llama antes de las operaciones que modifican. `atime` sigue
  la regla relativa (`relatime`) y se puede apagar con
  `no_actualizar_acceso`.

### Lecturas y memoria (2026-12-23, escrito, sin probar en la máquina real)
- **Datos**: `leer_datos` pide cada tramo contiguo de una sola vez; solo los
  bloques que están en la transacción o en la superposición salen de ahí.
- **Metadatos**: los limpios quedan en `Cache` (hasta 32 MiB). `traer` deja un
  bloque en memoria y `ver` lo muestra sin copiarlo; `meta` lo entrega copiado,
  para modificarlo. Si hay que ir al aparato, en las zonas fijas (descriptores,
  mapas de bits, tablas de nodos) viene la ventana alineada de 32 KiB, y en un
  directorio, los bloques que le siguen en él y en el medio (hasta 32 KiB). Si
  esa lectura falla se lee solo el bloque pedido.
- Un bloque está en `sucios` o en `Cache`, **nunca en los dos**: `poner_meta` lo
  saca de la caché, lo leído por adelantado no entra si ya está en memoria (el
  aparato puede tener una versión vieja) y al confirmar pasa de uno a otra. Toda
  escritura directa al aparato saca de la caché los bloques que pisa.
- **Sumas**: `crc32c` usa la instrucción `crc32` (CPUID una vez) y, sin ella, la
  tabla. `crc_meta` recuerda la última suma calculada de cada bloque limpio con su
  semilla y su largo, y la olvida con el bloque; la comparación se hace siempre.
- Al deshacer una operación fallida, los bloques que había liberado dejan de estar
  por revocar: revocar uno que sigue en uso haría que una reproducción se saltara
  su última versión ([E-284](../errores/E-284.md)).
- **Casi lleno**: los bloques recién liberados cuentan como libres pero no se
  asignan hasta confirmar. Si por eso no se encuentra lugar (`espera_confirmar`),
  `atomico` deshace la operación, confirma y la corre entera otra vez, una sola;
  una escritura que ya llevaba una parte confirma ahí y sigue. `SinEspacio` sale
  si tampoco entonces cabe ([E-290](../errores/E-290.md)). Por eso lo que se pasa
  a `atomico` puede correr dos veces: lee del volumen todo lo que cambia, y
  después de un `paso_intermedio` no pide bloques, salvo escribir, que al
  repetirse pone lo mismo en el mismo lugar.
- Después de un `paso_intermedio`, un fallo vuelve al estado de ese paso (`punto`),
  no al del comienzo de la operación.

### Posiciones de directorio
Un directorio lineal usa `(bloque lógico << 32) | desplazamiento` y entrega
`.` y `..` como entradas de su bloque 0. Uno con índice entrega primero `.`
(posición 0) y `..` (1) y después usa `2 + ((hash << 32) | menor)`: el orden de
lectura es el del hash, que es el que ve Linux y el que no cambia al crear,
borrar ni compactar. Un directorio **en línea** se lee como su futuro bloque 0:
`.` en 0, `..` en 12 y las dos áreas desde 24; al expandirse a bloques cada
entrada queda en ese mismo desplazamiento, así que una lectura a medias sigue
valiendo. Las posiciones son opacas y valen aunque entre lecturas se creen o
borren entradas. (Una excepción conocida: si un directorio lineal crece y se
convierte en índice entre dos lecturas, la posición vieja deja de valer.)

### Cuándo monta de solo lectura (y lo dice)
Si el volumen usa algo que la pieza no escribe, monta de solo lectura aunque se
pida escritura, y `motivo_solo_lectura()` y `avisos()` dicen por qué:
`ea_inode`, cifrado, `casefold`, compresión, `mmp`, `bigalloc`, cuotas, cuotas por proyecto, bloques compartidos, `verity`,
réplica, instantáneas, la marca de solo lectura, bits de solo lectura
desconocidos, estado «con errores» y un aparato de solo lectura, y un diario en otro aparato que no se entregó al
montar. Una característica incompatible desconocida, o `datos en directorios`,
da `NoSoportado`; también montar como volumen el propio aparato de un diario
(`journal_dev`). Un volumen con el diario en otro aparato que no se entrega
queda de solo lectura con el motivo (y, si necesitaba recuperación, dice que
no se pudo reproducir y que lo que se ve puede estar atrasado); un aparato de
diario que no es el del volumen (otro UUID, el volumen no figura entre sus
usuarios, firma mala) es un error y no se monta.

### Decisiones técnicas de la pieza
(Detalles que César no decidió y que propone la pieza; no son decisiones.)
- **Los metadatos van al diario y los datos no** (modo ordenado): es lo que
  hace Linux por omisión y da la garantía que un programa espera (un archivo
  nunca muestra datos de otro) con una sola escritura de los datos.
- **No se guardan datos en memoria más allá de la transacción**: la caché y la
  escritura diferida son del servicio `archivos`; esta pieza escribe directo y
  usa `vaciar` como barrera, como pide el contrato de `comun::archivos`.
- **El formato no comprueba permisos de usuario**: los comprueba el árbol de
  nombres con las reglas de `comun::archivos`.
- **No hay búsqueda lineal de respaldo** cuando el índice por hash no
  encuentra un nombre: si el índice miente, el volumen está dañado y se dice,
  salvo que la versión del hash sea desconocida (entonces se busca de forma
  lineal).
- **El tamaño máximo de archivo** depende del volumen: mapa clásico, extents o
  `huge_file`; `ArchivoGrande` sin escribir nada si se pasa.

**Tramos** (`tramos.rs`; 2026-12-31, sin probar en la máquina real): soltar (`Perforar`), quitar y abrir un tramo arman de nuevo el árbol de extents en una sola transacción; los datos no se mueven. Si no
cabe en el diario, `NoSoportado` y no cambia nada. Solo en archivos con extents. `A` (sin tiempo de acceso) y `d` se cumplen y se heredan.
Probado fuera de la máquina con imágenes de `mkfs.ext4`, contra un modelo y con `e2fsck -fn`: 36 corridas de 300 pasos al azar, cuatro con el disco lleno, y 328 cortes de luz, uno en cada escritura
posible de la operación con otro archivo reusando lo soltado; siempre quedó lo viejo entero o lo nuevo entero. `datos_desde` se comprobó en cada paso.
Lo que falta: cumplir `i` y `a`.

## Se toca libremente
- Los textos de los avisos y de los detalles de daño (las pruebas solo buscan
  unas palabras: «diario», «reprodujeron», «huérfanos», «suma del nodo»,
  «suma del bloque de directorio», «cuotas»).
- El tope de la superposición de solo lectura, el tamaño de las tandas de
  truncamiento y el tamaño de la caché de bloques.
- `comprobar.rs` y los métodos de diagnóstico (solo los usan las pruebas).

## No tocar sin revisar
- `diario.rs#reproducir_diario`: ver la zona protegida arriba.
- `diario.rs#confirmar_diario`: ídem; el orden de las escrituras y de los `vaciar` es
  la garantía de que un corte de luz deja el volumen consistente.
- `asignacion.rs#asignar_bloques`: ídem.
- `indice.rs#dx_insertar`: ídem.

## Dónde tener más cuidado
- **Limitaciones conocidas** (no se esconden: las pruebas y los avisos las
  respetan):
  - Un archivo o directorio que salió de línea no vuelve al nodo aunque
    se achique o se vacíe.
  - `mke2fs -d` deja en línea un directorio solo mientras sus entradas caben
    en `i_block`; nunca usa la segunda área: un directorio en línea con
    segunda área solo lo hace esta pieza ([E-097](../errores/E-097.md)).
  - Si un directorio lineal crece y se convierte en índice entre dos lecturas,
    la posición vieja deja de valer (cambia la forma de codificarla).
  - Un commit rápido solo se aplica si el diario trae el registro normal no
    vacío (`s_start` distinto de cero), igual que `e2fsck`; con el registro
    vacío no se reproduce. Un commit rápido sobre nodos sin extents (mapa
    clásico) no se aplica: en solo lectura se ignora con un aviso y con
    escritura el montaje falla con el detalle.
  - Un diario compartido por varios volúmenes (más de un usuario) no se
    monta.
  - La reserva de bloques depende de que quien monta ponga la credencial; la
    interfaz de `comun::archivos` todavía no pasa una credencial por operación.
  - No hay redimensionado en línea. `formatear` no crea volúmenes con
    `meta_bg`: un aparato cuyos descriptores no quepan en un grupo se rechaza
    con `NoSoportado`.
  - `formatear` pasó sus pruebas en la máquina real el 2026-12-22 y formateó
    la partición de la instalación en la memoria USB, que Linux monta en solo
    lectura; no se ha revisado con `e2fsck`. El
    camino de `64bit` (más de 16 TiB) no lo recorre ninguna prueba.
- **Las pruebas corren solo en la máquina real**, sobre discos en memoria: el
  2026-12-21 pasaron todas. El 2026-12-22 se montó y se usó el primer volumen
  de un aparato real: el de la instalación en la memoria USB. El
  formato se comprobó con volúmenes generados por e2fsprogs y verificados con
  `e2fsck` en el anfitrión.
- El orden de operaciones de `confirmar_diario` y del montaje: tocarlo sin entender el
  diario puede dejar un volumen que Linux rechace.
- **Las transacciones de las imágenes de prueba** las arma `debugfs
  journal_write` y solo traen bloques de datos: el nodo, y con él el tamaño,
  no cambia; lo que se lee es el bloque nuevo hasta el tamaño viejo. Lo que
  una prueba espera de una imagen hecha con e2fsprogs se mira antes en la
  imagen ([E-095](../errores/E-095.md), [E-097](../errores/E-097.md)).
- Lo **retenido en el disco** para protegerse de un corte (el superbloque del
  diario con un commit rápido pendiente) no puede quedar apuntando a bloques
  que otra escritura está cambiando ([E-099](../errores/E-099.md)).

## Pruebas
La sección `formatear_ext4` de [inicio](inicio.md) formatea discos en memoria
de 16 MiB, 300 MiB, 3 GiB y 3 TiB llenos de basura al principio, los monta con
escritura sin avisos, comprueba la raíz y `lost+found`, crea un directorio con
índice y un archivo, vuelve a montar y relee (con `comprobar()` hasta 3 GiB);
formatea encima de un volumen con archivos y comprueba los rechazos. El
montaje `DISCO` formatea además una zona de la USB de pruebas.

Corren en [inicio](inicio.md), sección «sistema de archivos ext4», con
imágenes generadas por `construir.sh` con e2fsprogs (`EXT4.IMG`, `EXT3.IMG`,
`EXT4J.IMG`, `EXT4L.IMG`, `EXT4F.IMG`, `EXT4X.IMG` y `DIARIO.IMG`) y discos en
memoria; nada toca un disco ni el servicio `disco`.
- **ext4**: reconocer y montar (un disco en ceros no se reconoce; formato,
  etiqueta, geometría, capacidades); leer archivos conocidos (incluido el enlace
  duro, un archivo de 1.3 MB y atributos extendidos); enlaces simbólicos
  corto y largo; un archivo con huecos con árbol de extents de dos niveles; un
  directorio con 200 entradas con índice por hash (leído de a 1, 7 y 1000);
  errores de nombres, tipos y nodos; crear, escribir, sobrescribir, escribir
  con hueco, achicar, agrandar y borrar; renombrar (mismo directorio, otro,
  reemplazo, dos nombres del mismo nodo, directorio movido y reemplazado),
  enlaces, simbólicos, aparatos y tuberías; nodos desenlazados todavía
  abiertos; un directorio con 1500 entradas que obliga a dividir hojas e
  índice, con borrado durante la lectura; llenar el volumen; desmontar y
  volver a montar comparando todo (y recogiendo un huérfano abandonado);
  atributos extendidos; y el montaje de solo lectura (`SoloLectura`, nodo
  inválido primero, cero bloques escritos, aparato de solo lectura). Después
  de cada fase, `comprobar()` exige que las cuentas cuadren.
- **ext3**: nodos de 128 bytes, lectura por directos, simple, doble y triple
  indirecto, truncar liberando los bloques de punteros, escribir otra vez
  por los tres niveles, un directorio de 120 archivos y volver a montar.
- **Diario** (`EXT4J.IMG`, dos transacciones con sumas v3; la segunda revoca
  un bloque de la primera): de solo lectura reproduce en memoria sin escribir y
  el disco queda idéntico; con escritura reproduce al disco, sigue escribiendo
  por el diario, desmonta y el diario queda vacío. Las transacciones solo
  traen el bloque de datos: se espera el bloque nuevo hasta el tamaño viejo.
- **Cortes de luz**: una secuencia de operaciones (crear, escribir,
  renombrar, truncar, borrar, enlaces, directorios) se corta tras 0, k, 2k…
  escrituras, con un aparato que deja de aceptarlas; después se monta de nuevo,
  se reproduce el diario y se exige que las cuentas cuadren, que cada archivo
  sea un estado posible y que un renombrado nunca deje el nombre en los dos
  lugares.
- **Volúmenes dañados**: superbloque con la suma mal (`Corrupto`), una
  característica incompatible desconocida (`NoSoportado`), cuotas (monta de
  solo lectura con el motivo), un nodo y un bloque de directorio con un byte
  cambiado (`Corrupto` con el detalle, y el resto del volumen sigue
  sirviendo) y un volumen más grande que su aparato.
- **Datos en línea** (`EXT4L.IMG`, nodos de 256 bytes): leer archivos de 5 y 100
  bytes dentro del nodo, uno de 500 que ya va a bloques, y directorios de tres
  entradas (en línea) y de ocho y cuarenta (en bloques: así los deja
  `mke2fs`); crear un directorio en línea de ocho entradas (con segunda
  área), leer seis entradas, agregar hasta que sale del nodo y seguir desde la
  posición vieja sin saltar ni repetir; escribir en seis pasos hasta 500 bytes
  (en línea los cuatro primeros), achicar, estirar con `truncar`, escribir con
  atributos extendidos adentro y afuera del nodo; crear directorios en línea,
  llenarlos hasta que salen del nodo, vaciarlos a medias, renombrar un
  archivo y un directorio entre directorios en línea y quitarlos; y
  desmontar y volver a montar comparando todo.
- **Índice compactado** (`EXT4.IMG`, `/docs`): 800 entradas más, vaciar hasta
  12 (el directorio queda en la mitad de bloques o menos, con la lectura
  reanudada desde una posición anterior sin saltar ni repetir), volver a llenar,
  vaciar del todo (queda lineal de un bloque, sin bloque de árbol de extents)
  y volver a usar.
- **Bloques reservados** (`EXT4.IMG` con `resuid` 3000 y `resgid` 4000): sin
  credencial y con una común se llena hasta la reserva y no más; el dueño de la
  máquina, el usuario, el grupo y un miembro del grupo reservados sí escriben.
- **Tabla de nodos sin iniciar** (`EXT4.IMG`): se llena con `0xA5` la tabla de
  los grupos sin iniciar, se crea un directorio con cinco archivos y se
  comprueba que el grupo iniciado quedó en ceros y marcado, y los demás
  intactos.
- **Commit rápido** (`EXT4F.IMG`): la prueba arma en el área rápida un commit
  con nodos, rangos, un archivo y un directorio nuevos, un nombre quitado y un
  enlace duro. De solo lectura se ve aplicado y el disco queda idéntico; con
  escritura se aplica, se invalida el área y persiste; con la suma mal, otra
  secuencia o sin cola no se aplica nada; y un corte de luz en cualquier
  escritura del montaje nunca pierde el commit rápido.
- **Diario externo** (`EXT4X.IMG` y `DIARIO.IMG`): sin el aparato del diario,
  solo lectura con el motivo y el disco intacto; con él, de solo lectura
  reproduce en memoria sin tocar ninguno de los dos aparatos; con escritura
  reproduce, escribe por el otro aparato y deja todo limpio; y un aparato que
  no es el del volumen (otro UUID, sin figurar entre los usuarios, un volumen
  común, ceros) o el diario montado como volumen se rechazan.
