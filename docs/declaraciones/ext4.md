---
id: ext4
tipo: declaracion
capa: pieza
codigo: usuario/ext4
depende_de: [comun]
decisiones: [D-011, D-012, D-017, D-021, D-029, D-030, D-031, D-035, D-039, D-045]
errores: []
zonas_protegidas:
  - ruta: usuario/ext4/src/diario.rs#reproducir_diario
    huella: ""
    motivo: "Reproduce las transacciones pendientes del diario: decide dónde acaba el diario, qué bloques revocan otros y qué se escribe en el volumen. Se comprueba todo antes de escribir; aflojar una suma o el orden de las pasadas puede escribir basura encima de metadatos buenos."
  - ruta: usuario/ext4/src/diario.rs#confirmar_diario
    huella: ""
    motivo: "Escribe una transacción en el diario con el orden que da la garantía (datos, descriptor y bloques, vaciar, confirmación, vaciar, y solo entonces el lugar definitivo). Cambiar el orden o quitar un vaciar hace que un corte de luz deje el volumen a medias."
  - ruta: usuario/ext4/src/asignacion.rs#asignar_bloques
    huella: ""
    motivo: "Elige bloques libres y nunca reutiliza uno liberado en la transacción abierta ni uno que cae sobre estructuras fijas (superbloque, descriptores, mapas, tabla de nodos). Un error aquí reparte un mismo bloque entre dos dueños."
  - ruta: usuario/ext4/src/indice.rs#dx_insertar
    huella: ""
    motivo: "Inserta en un directorio con índice por hash, dividiendo hojas, nodos y la raíz. Lo leen el núcleo de Linux y e2fsck: una clave fuera de orden o un límite mal puesto hace que otros sistemas no encuentren archivos."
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

Código en Rust `#![no_std]` con `alloc`, sin `unsafe` y sin dependencias fuera
de `comun`. No llama al núcleo: corre en cualquier programa de usuario que le
dé un aparato de bloques (`comun::bloques::AparatoBloques`). **Solo
trabaja sobre el aparato que le entregan**; las pruebas usan discos en
memoria.

### Lo que expone
- `ext4::reconocer(&mut aparato) -> bool` y `ext4::montar(aparato, opciones)
  -> Result<Volumen<B>, ErrorArchivos>`, según el contrato de
  `comun::archivos`. `Volumen<B>` implementa `SistemaArchivos`.
- `Volumen::desmontar(self) -> (B, Result<(), ErrorArchivos>)` (deja el
  volumen limpio y devuelve el aparato aunque falle) y `Volumen::en_aparato`.
- `solo_lectura()`, `motivo_solo_lectura()` (por qué un volumen que se pidió
  con escritura montó de solo lectura), `avisos()` (lo que hizo al montar:
  transacciones reproducidas, huérfanos recogidos…) y `detalle_dano()` (el
  detalle completo del último `Corrupto`: qué estructura, en qué bloque, qué
  se esperaba y qué se encontró).
- Atributos extendidos: `listar_atributos_extendidos`,
  `leer_atributo_extendido`, `poner_atributo_extendido`,
  `quitar_atributo_extendido`, `separar_nombre`, `Atributo`. El rasgo
  `SistemaArchivos` aún no los lleva; los usa quien necesite ACL o etiquetas.
- Diagnóstico y pruebas: `diagnosticar(nodo)` (`DiagnosticoNodo`: extents,
  profundidad, tramos, índice, datos en línea, enlace rápido, bloques,
  primer bloque), `ubicacion_del_nodo`, `aparato()`, `tiene_diario()`,
  `tiene_sumas()`, `transacciones_confirmadas()` y `comprobar()`
  (`Comprobacion`): cuenta los bloques de cada dueño contra los mapas de bits
  y los contadores de grupo, para que una prueba demuestre que no se perdió
  ni se compartió ningún bloque. No es un `fsck`.

### Formato leído y escrito
- **Superbloque y grupos**: descriptores de 32 y 64 bytes, `flex_bg`,
  `meta_bg`, grupos `INODE_UNINIT`/`BLOCK_UNINIT`, mapas de bits con las
  sumas, nodos de cualquier tamaño (128 en ext3, 256 hoy), tiempos finos y de
  creación, `huge_file`, `large_file`, `dir_nlink`.
- **Mapa de bloques**: extents de varios niveles (leer, insertar, dividir
  nodos, crecer la raíz, truncar, preasignar) y mapa clásico con simple, doble
  y triple indirecto. Archivos con huecos (leen ceros y no ocupan bloques).
- **Directorios**: lineales y con índice por hash (`legacy`, `half_md4`,
  `tea`, con y sin signo), leer y escribir. Al crecer un directorio lineal de
  un bloque se convierte en índice; las hojas, los nodos internos y la raíz se
  dividen cuando hace falta. Con `metadata_csum` cada bloque lleva su suma.
- **`metadata_csum` y `gdt_csum`**: se comprueban al leer y se recalculan al
  escribir en superbloque, descriptores, mapas, nodos, extents, directorios,
  índice, atributos, archivo de huérfanos y diario. Una suma que no cuadra da
  `Corrupto` y deja el detalle ([D-035](../decisiones/D-035.md)); nunca se
  «arregla» ni se escribe encima de un dato dañado.
- **Enlaces simbólicos** rápidos (en el propio nodo) y lentos (en un bloque).
- **Datos en línea**: se leen; cualquier modificación expande el contenido a
  bloques primero.
- **Atributos extendidos** en el nodo y en un bloque aparte (con conteo de
  referencias).
- **Huérfanos**: lista clásica (`s_last_orphan` y `i_dtime`) y archivo de
  huérfanos (`orphan_file`). Un nodo desenlazado que se conserva hasta
  `liberar` queda anotado en el disco; al montar con escritura se recogen los
  que dejó un cierre sin terminar. Los truncamientos grandes se hacen por
  tandas de 1024 bloques protegidas por la lista.
- **Diario jbd2**: superbloque v1 y v2, descriptores con etiquetas de las
  tres disposiciones (v1, v2 y v3, 32 y 64 bits), revocaciones, confirmaciones,
  escape de la firma, suma v2 y v3; recuperación en cuatro pasadas
  (explorar, revocar, comprobar todo, reproducir). Escritura por transacciones.

### Escritura y orden
- Los **metadatos** pasan por la transacción en curso (`sucios`); los **datos**
  van directo al aparato antes de confirmar (modo ordenado). Sin diario (ext2),
  los datos se vacían y después los metadatos se escriben por número de bloque,
  sin garantía ante un corte (como el ext2 de siempre; lo repara `e2fsck`), y
  las capacidades `REGISTRO` y `RENOMBRAR_ATOMICO` no se declaran.
- Una transacción confirma así: bloques al diario, `vaciar`, confirmación,
  `vaciar`, lugar definitivo, y el diario se marca vacío cuando todo está en su
  lugar (punto de control). `vaciar()` del rasgo es una barrera completa:
  confirma, hace el punto de control y vacía el aparato.
- Cada operación del rasgo es **atómica**: se toma una instantánea del estado
  en memoria (contadores, superbloque, huérfanos) y un mapa de deshacer, y si
  algo falla a medias todo vuelve a como estaba. Las operaciones largas
  (truncar mucho, escribir mucho) confirman por tandas en lugares seguros
  (`paso_intermedio`), siempre con el nodo protegido por la lista de huérfanos.
- Un bloque **liberado en la transacción abierta no se reutiliza** hasta que se
  confirma; los de metadatos liberados (directorios y enlaces lentos incluidos)
  se **revocan** para que una reproducción posterior no los pise.
- Al montar con escritura y diario, se marca `needs_recovery` antes de la primera
  escritura y se desmarca al desmontar limpio, después del punto de control; el
  estado «válido» del superbloque se quita al montar y se pone al desmontar.
- Un montaje de **solo lectura** con diario pendiente lo reproduce en una
  superposición en memoria (tope de 96 MiB) sin escribir un solo bloque al
  aparato.
- `poner_hora` se llama antes de las operaciones que modifican. `atime` sigue
  la regla relativa (`relatime`) y se puede apagar con
  `no_actualizar_acceso`.

### Posiciones de directorio
`leer_directorio` entrega primero `.` (posición 0) y `..` (1). Un directorio
lineal usa `(bloque lógico << 32) | desplazamiento`, y uno con índice `2 +
((hash << 32) | menor)`: el orden de lectura es el del hash, que es el que ve
Linux y el que no cambia al crear o borrar. Las posiciones son opacas y valen
aunque entre lecturas se creen o borren entradas.

### Cuándo monta de solo lectura (y lo dice)
Si el volumen usa algo que la pieza no escribe, monta de solo lectura aunque se
pida escritura, y `motivo_solo_lectura()` y `avisos()` dicen por qué:
`ea_inode`, cifrado, `casefold`, compresión, `mmp`, diario en aparato aparte,
`bigalloc`, cuotas, cuotas por proyecto, bloques compartidos, `verity`,
réplica, instantáneas, la marca de solo lectura, bits de solo lectura
desconocidos, estado «con errores» y un aparato de solo lectura. Una
característica incompatible desconocida, o `datos en directorios`, da
`NoSoportado`; un diario en aparato externo o con confirmaciones rápidas que
necesita recuperación también.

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
  - Un grupo con `INODE_UNINIT` que no trae `INODE_ZEROED` no se pone en ceros
    al asignar su primer nodo: se limpia la bandera y se escribe el nodo nuevo,
    pero los vecinos de la tabla quedan como estaban (están libres y fuera de
    `itable_unused`, así que nadie los lee). `mkfs.ext4` con la tabla ya en
    ceros no se afecta.
  - Los directorios con datos en línea no tienen posiciones estables al
    expandirse: una lectura a medias que se reanuda después de que el
    directorio dejó de estar en línea puede repetir o saltar entradas.
  - Las reservas para el administrador (`r_blocks_count`) se informan en
    `bloques_disponibles` pero no se aplican al asignar.
  - Con `fast_commit`, un diario sin nada pendiente se monta; con confirmaciones
    rápidas pendientes, no.
  - No hay diario en aparato externo con recuperación pendiente.
  - No se reduce un directorio con índice cuando se vacía (sus bloques quedan
    como hojas con espacio libre) ni se junta un directorio lineal.
  - No hay redimensionado en línea ni creación de volúmenes (`mkfs`).
- **Nada de esto corrió todavía en la máquina real**: las pruebas de la pieza se
  escribieron sin poder ejecutarse en el anfitrión (las reglas del encargo
  prohíben correr pruebas); el primer arranque desde USB las ejecuta. El
  formato se comprobó con volúmenes generados por e2fsprogs y verificados con
  `e2fsck` en el anfitrión.
- El orden de operaciones de `confirmar_diario` y del montaje: tocarlo sin entender el
  diario puede dejar un volumen que Linux rechace.

## Pruebas
Corren en [inicio](inicio.md), sección «sistema de archivos ext4», con
imágenes generadas por `construir.sh` con e2fsprogs (`EXT4.IMG`, `EXT3.IMG`,
`EXT4J.IMG`) y discos en memoria; nada toca un disco ni el servicio `disco`.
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
- **Diario** (`EXT4J.IMG`, tres transacciones con sumas v3 y una revocación):
  de solo lectura reproduce en memoria sin escribir y el disco queda idéntico;
  con escritura reproduce al disco, sigue escribiendo por el diario, desmonta
  y el diario queda vacío.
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
