---
id: btrfs
tipo: declaracion
capa: pieza
codigo: usuario/btrfs
depende_de: [comun, cripto, compresion]
decisiones: [D-011, D-012, D-017, D-021, D-029, D-030, D-031, D-035, D-045]
errores: [E-065, E-066, E-067, E-068, E-077, E-110, E-111, E-112, E-113]
zonas_protegidas:
  - ruta: usuario/btrfs/src/transaccion.rs#confirmar_adentro
    huella: ""
    motivo: "El orden de la confirmación (árboles, vaciar, superbloque, vaciar) es lo único que hace que un corte de luz deje la generación anterior entera o la nueva entera. Cambiar el orden o escribir el superbloque antes de que los árboles estén en el medio deja volúmenes que no montan."
  - ruta: usuario/btrfs/src/arbol.rs#verificar_bloque
    huella: ""
    motivo: "Decide si un bloque de árbol leído es bueno: suma, dirección, fsid, nivel, generación esperada e ítems empaquetados dentro del bloque. Aflojar una regla deja que un bloque dañado guíe lecturas y escrituras fuera de lugar."
  - ruta: usuario/btrfs/src/referencias.rs#aplicar_una
    huella: ""
    motivo: "Lleva la cuenta de referencias de cada extensión. Una cuenta de más deja espacio perdido; una de menos libera bloques que otro árbol todavía usa y el volumen queda dañado para todos los sistemas que lo monten."
  - ruta: usuario/btrfs/src/espacio.rs#asignar
    huella: ""
    motivo: "Nunca entrega un rango fijado (liberado en la transacción abierta): la generación anterior lo sigue usando hasta que el superbloque nuevo esté escrito. Entregarlo rompe la garantía ante cortes de luz."
  - ruta: usuario/btrfs/src/lib.rs#montar_interno
    huella: ""
    motivo: "Decide qué se monta, qué se monta de solo lectura y por qué, y qué se rechaza, con uno o varios aparatos. Cada regla protege a un volumen que esta pieza no sabe escribir sin dañar."
  - ruta: usuario/btrfs/src/lib.rs#escribir_logico
    huella: ""
    motivo: "En RAID5/6 escribe la franja de datos y vuelve a calcular la paridad de su fila con las demás franjas. Una paridad que no corresponde a los datos rearma basura cuando falta un aparato."
  - ruta: usuario/btrfs/src/registro.rs#escribir_registro
    huella: ""
    motivo: "El registro va con el superbloque vigente (misma generación) después de vaciar, y sus bloques quedan fijados hasta confirmar. Si sus bloques o los datos que nombra se pisan antes, reproducirlo daña el volumen."
  - ruta: usuario/btrfs/src/cuotas.rs#con_vista_confirmada
    huella: ""
    motivo: "Las raíces de antes de cada extensión se calculan en lo último confirmado, que sigue intacto porque lo liberado no se reusa hasta confirmar. Si `f` escribiera algo o se leyera otra cosa, las cuotas quedarían mal para siempre sin marca de inconsistentes."
  - ruta: usuario/btrfs/src/espacio.rs#cargar_libres_guardados
    huella: ""
    motivo: "Decide si el espacio libre guardado (árbol de espacio libre o caché v1) se cree al montar. Si se acepta uno que no cuadra con el grupo, se entrega como libre espacio en uso y se pisan datos vivos."
  - ruta: usuario/btrfs/src/aparatos.rs#quitar_aparato
    huella: ""
    motivo: "Solo saca un aparato cuando ningún chunk tiene franjas en él y el superbloque nuevo ya no lo nombra; si algo quedara en él, el volumen pierde datos al quitarlo."
---

# btrfs

Sistema de archivos Btrfs en modo usuario (`usuario/btrfs`, crate `btrfs`),
escrito el 2026-12-20 y completado el 2026-12-21 (compresión al escribir,
registro de árbol, RAID5/6, balance, cuotas al día, caché v1 y el `..`
exacto de los lugares vacíos; después, límites de cuotas, cuotas simples,
sincronizar directorios, el mapa de espacio libre tomado del volumen al
montar, conversión de perfiles, achicar y agregar y quitar aparatos). Es una de las piezas que van encima de la base
([D-030](../decisiones/D-030.md)); lee y escribe volúmenes Btrfs como los
deja cualquier otro sistema, con su formato tal cual. Lo aprendido del
formato está en [I-034](../investigacion/externa/I-034.md); se toman
principios generales, sin copiar código de nadie
([D-011](../decisiones/D-011.md), [D-045](../decisiones/D-045.md)). No tiene
nada propio de Linux ([D-021](../decisiones/D-021.md),
[D-031](../decisiones/D-031.md)): implementa la interfaz general
`comun::archivos` (ver [comun](comun.md)).

## Qué hace y qué promete

Código en Rust `#![no_std]` con `alloc`, sin `unsafe` y sin dependencias fuera
de `comun`, incluidos los descompresores y las sumas. No llama al núcleo:
corre en cualquier programa de usuario que le dé un `AparatoBloques` con
bloques de a lo sumo 4096 bytes.

### Lo que expone
- `reconocer(&mut aparato) -> bool`: firma `_BHRfS_M` y suma del superbloque
  principal, sin escribir.
- `montar(aparato, opciones) -> Result<Volumen<B>, ErrorArchivos>` y
  `montar_explicado`, que si falla devuelve también el motivo completo y el
  aparato (`FalloMontaje`, con los demás aparatos en `otros`).
- `montar_aparatos(principal, otros, opciones)`: un volumen de varios
  aparatos. Manda el superbloque de generación más alta; los aparatos de otro
  volumen, atrasados o repetidos quedan aparte con su aviso.
- `Volumen<B>` implementa `SistemaArchivos` entero, con el contrato de
  `comun::archivos`. `en_aparato(self)` confirma lo que falta y devuelve el
  aparato principal; `en_aparatos(self)` los devuelve todos (el principal,
  los demás por número de aparato y al final los que no se usaron);
  `abandonar(self)` los devuelve sin confirmar, como un corte de luz.
- Lo propio de Btrfs, fuera del rasgo:
  - Subvolúmenes: `crear_subvolumen`, `crear_instantanea(origen, dir, nombre,
    solo_lectura)`, `borrar_subvolumen` y `subvolumenes()`.
  - Atributos extendidos: `atributos_extendidos`, `leer_`, `poner_` y
    `quitar_atributo_extendido`.
  - `banderas_nodo` y `poner_banderas_nodo(nodo, poner, quitar)` (comprimir,
    no comprimir, sin hora de acceso, inmutable, solo agregar).
  - Compresión: `poner_compresion(Option<Compresion>)`, la opción del
    volumen (`Zlib`, `Lzo`, `Zstd`), y la propiedad `btrfs.compression` de
    cada nodo como atributo extendido.
  - `sincronizar_nodo(nodo)`: lo que en Linux es `fsync`, con registro de
    árbol, para archivos y directorios.
  - `balancear() -> InformeBalance`, `reubicar_grupo(inicio)` y
    `grupos_de_bloques()`.
  - Perfiles y aparatos (`FalloBalance` con el motivo completo si falla):
    `convertir_perfiles(datos, metadatos, sistema)` con `Perfil` (`Single`,
    `Dup`, `Raid0`, `Raid1`, `Raid1c3`, `Raid1c4`, `Raid10`, `Raid5`,
    `Raid6`); `cambiar_tamano_aparato(id, bytes)`;
    `agregar_aparato(aparato) -> id` (o `AparatoRechazado` con el aparato);
    `quitar_aparato(id) -> (aparato, InformeBalance)`; y `aparatos()`
    (`InfoAparato`: número, bytes que usa el volumen, bytes en chunks, si
    está).
  - Cuotas: `cuotas()` (id con el nivel arriba, referido, exclusivo),
    `cuotas_al_dia()`, `recontar_cuotas()`, `cuotas_son_simples()`,
    `limite_cuota(grupo)`, `poner_limite_cuota(grupo, max_referido,
    max_exclusivo)`, `crear_grupo_cuota`, `quitar_grupo_cuota`,
    `relacionar_cuotas(hijo, padre)` y `separar_cuotas`. Pasar un límite es
    `ErrorArchivos::CuotaExcedida { grupo }`.
  - `activar_cache_espacio_v1()`: lo que en Linux es `space_cache=v1`.
  - `comprobar() -> Revision`: recorre todo y compara referencias, uso de
    grupos, bytes usados, el árbol de espacio libre o la caché v1, y los
    chunks del árbol de chunks con el arreglo del superbloque (cada chunk
    del sistema está ahí y nada más) y con las extensiones del árbol de
    aparatos (una por franja, ninguna de más) ([E-112](../errores/E-112.md)).
  - Estado: `generacion`, `confirmaciones`, `motivo_solo_lectura`,
    `ultimo_dano`, `avisos`, `grupos`, `tipo_suma`, `tamano_nodo`,
    `tamano_sector`, `caracteristicas` (las incompatibles, con lo que ya
    agrega la transacción abierta: las que llevará el próximo superbloque;
    [E-110](../errores/E-110.md)), `ubicacion`, `raiz_arbol`,
    `posiciones_fisicas`, `posiciones_en_aparatos`, `aparatos_presentes` y
    `extensiones_de(nodo)`.
  - `aparato()` y `aparato_mut()` (el principal).
- Los módulos `formato`, `sumas`, `zlib`, `lzo`, `zstd`, `comprimir` y
  `balance`, públicos para quien los necesite (la prueba de `inicio` usa
  `TipoSuma`).

### Formato que entiende
- **Superbloque y copias** (64 KiB, 64 MiB, 256 GiB).
  - Se usa el principal si su suma, firma y posición son buenas.
  - Si no, la copia buena de generación más alta, y se monta de solo lectura
    diciendo por qué.
  - Al confirmar se escribe en todas las copias que caben en cada aparato,
    cada uno con su propio ítem de aparato, con la ranura de respaldo de
    raíces rotando.
- **Sumas**: crc32c, xxhash64, sha256 (la de [cripto](cripto.md)) y blake2b-256, en metadatos y en datos
  (árbol de sumas). Archivos con `NODATASUM` no las llevan. Desde el
  2026-12-23 (escrito, sin probar en la máquina real) crc32c usa la
  instrucción `crc32` (SSE4.2, sobre registros generales) si CPUID la anuncia,
  y la tabla si no; las lecturas de sectores enteros van derecho al destino.
- **Árboles B con copia al escribir**.
  - Hojas y nodos se verifican al leer.
  - Al cambiar un árbol se copia el camino desde la raíz. Los bloques ya
    copiados en la transacción abierta se cambian en su lugar.
  - Las hojas se dividen equilibradas y se juntan al vaciarse; los nodos se
    dividen al llenarse y la raíz se achica cuando le queda un hijo.
- **Chunks y aparatos**.
  - Se leen y se escriben `single`, `DUP`, RAID0, RAID1, RAID1C3, RAID1C4,
    RAID10, RAID5 y RAID6, en uno o varios aparatos.
  - RAID5/6: cada fila de franjas tiene las de datos en orden y después P (y
    Q); la fila `f` empieza en el aparato `f % n`. P es el o exclusivo; Q,
    la suma con potencias de 2 en el cuerpo de 256 elementos (0x11d). Al
    leer, la copia 0 es la franja (rearmada si su aparato falta), la 1 la
    rearmada con P y la 2 la rearmada con Q, así una suma mala prueba la
    siguiente. Al escribir se lee el resto de la fila y se reescribe la
    paridad. La aritmética de P y Q es la de [comun](comun.md) (`paridad`).
  - Un volumen al que le falta un aparato se monta de solo lectura si todo
    se puede leer con las copias y la paridad que quedan, diciendo cuáles
    faltan; si no, se rechaza con el chunk que no se puede leer.
  - Los chunks nuevos tienen el perfil de destino si se está convirtiendo, si
    no el del grupo más nuevo de ese tipo, en los aparatos con más lugar (sin
    pasar del límite de un aparato que se achica o se quita). Su objetivo es
    el 10 % del volumen, con un tope de 1 GiB para datos, 256 MiB para
    metadatos y 8 MiB para sistema (solo guarda el árbol de chunks); cada
    franja es lo más grande que cabe en cada aparato elegido (dos veces en
    DUP) hasta ese objetivo ([E-113](../errores/E-113.md)). Un chunk de
    sistema nuevo entra también en el arreglo del superbloque. Las copias
    del superbloque que caen en un chunk RAID5/6 dejan fuera la fila entera.
  - Crear chunks es todo o nada: primero se ubican en memoria todos los que
    hacen falta (chunk, grupo, lugar físico, arreglo del superbloque y
    características) y después se escriben sus ítems en los árboles de
    chunks y de aparatos; si algo falla, todo vuelve a como estaba antes. Si
    al sistema y a los metadatos les falta lugar a la vez, se crean juntos,
    y cada uno toma bloques del otro ([E-112](../errores/E-112.md)).
- **Árbol raíz y árboles de archivos**.
  - Subvolúmenes e instantáneas (`ROOT_ITEM`, `ROOT_REF`/`ROOT_BACKREF`,
    árbol de UUID).
  - Subvolumen predeterminado.
  - Un subvolumen anidado dentro de una instantánea se ve como un directorio
    vacío. Cada uno de esos lugares es un subvolumen virtual propio (número
    con el bit 63), así su `..` es el directorio exacto donde está, aunque el
    mismo subvolumen falte en varias instantáneas; `ubicacion` da el
    subvolumen que falta.
- **Árbol de extensiones con referencias**.
  - Ítems normales y flacos (`SKINNY_METADATA`).
  - Referencias en línea y con clave propia, de árbol y de datos, normales y
    compartidas (`FULL_BACKREF`).
  - Las referencias de la transacción se acumulan y se aplican al confirmar.
- **Extensiones de archivo**: en línea, normales, preasignadas, compartidas
  (instantáneas y enlaces de extensión) y huecos, implícitos con `NO_HOLES`
  o explícitos.
- **Compresión**.
  - Se lee zlib, lzo (por sectores, con su formato de segmentos) y zstd
    (marcos completos, Huffman y FSE).
  - Al escribir se comprime según, en orden: sin sumas, sin copia o con la
    bandera de no comprimir, nunca; la propiedad `btrfs.compression` del
    nodo (`zlib`, `lzo`, `zstd`, con o sin `:nivel`); la bandera de
    comprimir, con el algoritmo del volumen o zlib; la opción del volumen.
  - Codificadores propios: zlib con Huffman fijo, LZO1X con el marco de
    Btrfs (largo total y un largo por segmento, sin cruzar sectores) y zstd
    de un segmento con literales crudos y tablas FSE predefinidas. Todos
    buscan coincidencias con cadenas de hash.
  - Cada extensión comprimida mide hasta 128 KiB sin comprimir. Lo
    comprimido se comprueba descomprimiéndolo con el decodificador propio
    antes de escribirlo, y solo se usa si ocupa menos; si no, va sin
    comprimir. Las sumas son de los bytes comprimidos.
  - La primera extensión lzo o zstd enciende su característica incompatible
    en el superbloque que se confirma y en el del registro de árbol, y
    `caracteristicas` la informa desde que se escribe
    ([E-110](../errores/E-110.md)).
  - Una escritura sobre una extensión comprimida la reemplaza solo en el
    rango escrito.
- **Directorios**: `DIR_ITEM` por hash y `DIR_INDEX` por orden.
  - Las posiciones de `leer_directorio` son 0 para `.`, 1 para `..` y
    después los índices.
  - Los enlaces duros usan `INODE_REF`, o `INODE_EXTREF` cuando no caben.
  - Simbólicos en línea y atributos extendidos.
- **Espacio libre**.
  - Árbol de espacio libre (extensiones y mapas de bits) al leer; al escribir
    se reescribe como extensiones el grupo que cambió.
  - Al montar con escritura, el espacio libre en memoria de cada grupo se
    toma del árbol de espacio libre o de la caché v1 (esta, solo si
    `cache_generation` es la del volumen y la caché del grupo vale) si
    cuadra: rangos dentro del grupo y, sin las copias del superbloque, tantos
    bytes libres como el largo menos lo usado menos esas copias. Si no
    cuadra se descarta con un aviso, se arma del árbol de extensiones (solo
    las de ese grupo) y se reescribe en la próxima confirmación. `grupos()`
    dice de dónde salió cada uno (`origen_libre`).
  - Árbol de grupos de bloques (`BLOCK_GROUP_TREE`) o grupos en el árbol de
    extensiones.
  - Caché v1 (sin árbol de espacio libre): se lleva si el superbloque dice
    que está en uso (`cache_generation` distinta de 0 y de «ninguna») o si se
    activó. Al confirmar, cada grupo que cambió reescribe en su lugar su
    archivo de caché (en el árbol raíz, sin sumas ni copia, 16 páginas por
    cada 256 MiB): sumas por página, generación y entradas de 17 bytes que no
    cruzan páginas. El nodo, la cabecera `(-11, 0, grupo)` y el contenido
    llevan la generación nueva, y `cache_generation` también. Si no alcanza,
    queda sin entradas (sin caché). Sin caché en uso se deja `cache_generation`
    como estaba, así otro sistema la descarta por vieja.
- **Cuotas por grupos (qgroups)**: al día en cada confirmación.
  - Las extensiones que la transacción tocó (las que cambiaron de
    referencias, más el subárbol del original al hacer una instantánea y el
    que queda compartido al soltar un subvolumen) se evalúan dos veces:
    a qué subvolúmenes pertenecían en lo último confirmado y a cuáles
    pertenecen ahora, subiendo por las referencias inversas. La diferencia
    se suma al referido y al exclusivo de cada grupo, también a los de nivel
    mayor por sus relaciones.
  - Cada subvolumen nuevo recibe su grupo de nivel 0 con sus límites en 0.
  - El estado lleva la generación de cada confirmación. Si está marcado
    inconsistente, con un recuento a medias o con otra generación, o se pide
    `recontar_cuotas`, se cuenta de cero recorriendo el árbol de extensiones
    y se quita la marca.
  - Límites (`MAX_RFER` y `MAX_EXCL`): lo que agrega espacio a un
    subvolumen (datos que se asignan al escribir, y un bloque de árbol por
    cada escribir, crear, enlazar, renombrar o poner atributo) se reserva en
    su grupo de nivel 0 y en los que lo contienen. Si con lo reservado en la
    transacción alguno pasaría de su límite, la operación falla con
    `CuotaExcedida` y el grupo, sin dejar rastro (una escritura larga
    devuelve lo que alcanzó a escribir). Lo reservado se suelta al confirmar.
    Quitar nunca falla por cuota.
  - Grupos y relaciones: crear y quitar grupos (no el de un subvolumen que
    existe ni uno con miembros) y relacionar o separar. Con las cuotas de
    siempre, un cambio de relaciones hace contar de cero en la confirmación.
  - Cuotas simples (squota): cada extensión cuenta para su dueño si es de la
    generación de activación o posterior. Las extensiones de datos nuevas
    llevan su dueño en una referencia en línea `OWNER_REF`; el de un bloque
    de árbol es el de su cabecera. Al crearse o quitarse el ítem de una
    extensión se suma o se resta a su dueño (referido y exclusivo iguales);
    los grupos de nivel mayor son la suma de sus miembros de nivel 0, y se
    vuelven a sumar en cada confirmación. El balance conserva dueño y
    generación de lo que mueve. `recontar_cuotas` las cuenta de cero desde
    los dueños, y la revisión las compara.

### Transacciones
- Cada operación que cambia algo es una unidad.
  - Antes de empezar guarda un punto con los bloques sucios, las referencias
    acumuladas, los mapas de espacio y los contadores.
  - Si falla en medio, vuelve a ese punto: el volumen queda como antes,
    según el contrato.
- La transacción se confirma:
  - al juntar 2048 bloques sucios;
  - en `vaciar`;
  - en `en_aparato`;
  - antes y después de una instantánea, para que la copia y el original no
    compartan bloques sucios.
- Orden de la confirmación:
  1. Con cuotas, las raíces de antes de lo tocado; se copia la raíz del
     árbol raíz.
  2. Se aplican las referencias acumuladas, se escriben los grupos, el
     espacio libre (árbol o caché v1) y las raíces, hasta que nada cambie.
     Con cuotas, se escriben sus cuentas y se vuelve a estabilizar (con
     cuotas simples, hasta que no quede nada por sumar).
  3. Se escriben los bloques sucios con su suma y la bandera `WRITTEN`.
  4. `vaciar` en todos los aparatos.
  5. Superbloque en cada copia de cada aparato, con `log_root` en 0.
  6. `vaciar`.
- Lo liberado en la transacción queda fijado (ni se entrega ni sale como
  libre) hasta que el superbloque nuevo está escrito. Así un corte de luz deja
  la generación anterior entera o la nueva entera.
- Si una confirmación falla, la transacción se descarta, se vuelve a leer lo
  último confirmado y el volumen queda de solo lectura con el motivo.
- Los datos de archivo se escriben al momento, en espacio libre. Solo
  cuentan cuando el superbloque que los referencia está escrito.

### Registro de árbol
- `sincronizar_nodo` escribe, sin confirmar, un registro con el estado
  actual de cada nodo sincronizado en la transacción: sus ítems de nodo,
  nombres, atributos y extensiones, y las sumas de lo escrito en ella; de un
  directorio, además sus entradas `DIR_INDEX` y un rango `DIR_LOG_INDEX` que
  las cubre todas.
- Lo registrado se completa hasta que no falte nada: los directorios nuevos
  (no confirmados) donde un nodo registrado tiene nombre; de cada directorio
  registrado, los nodos con una entrada nueva en él y los que perdieron una
  entrada suya y siguen existiendo (con su nombre de ahora). Los
  árboles se arman enteros de los ítems ordenados, con dueño -6 y la
  generación de la transacción, sin ítems de extensión; sus bloques quedan
  fijados hasta confirmar. Después de `vaciar` se escribe el superbloque
  vigente (misma generación) con `log_root` y su nivel, y se vuelve a
  vaciar. Cada sincronización reescribe el registro entero.
- Se confirma en su lugar si el subvolumen no está en lo último
  confirmado; si en un directorio registrado cambió una entrada de
  subvolumen; si cambiaron los chunks en la transacción; o si un nodo
  sincronizado antes ya no existe.
- Al montar con escritura, antes que nada, el registro se lee entero, se
  reservan sus bloques y las extensiones nuevas que nombra, y se reproduce
  en una sola transacción: primero existen todos los nodos registrados
  (un directorio nuevo puede tener un número mayor que lo que contiene);
  cada nodo queda como en el registro (ítem,
  extensiones, atributos y nombres: los que no están se quitan y los que
  faltan se agregan); en los directorios registrados por entradas
  (registros de Linux), las entradas del registro se agregan y las de los
  rangos `DIR_LOG_INDEX` que no están se quitan; las sumas reemplazan a las
  del rango; los enlaces se vuelven a contar (sin nombres queda huérfano y
  se libera) y el tamaño de cada directorio tocado se recalcula, con sus
  horas como estaban. Después se confirma y queda en `avisos()`.
- De solo lectura no se reproduce: se lee lo último confirmado y se avisa.

### Balance
- Reubicar un grupo: se cierra (no se asigna en él), se crea lugar si hace
  falta, se quita su caché v1, cada extensión de datos se copia una vez con
  sus sumas (leída con verificación) y cada ítem que la nombra, en cualquier
  árbol, pasa a la copia; cada bloque de árbol del grupo se copia al escribir
  desde cada árbol que lo alcanza, de arriba hacia abajo. Se confirma, y con
  el grupo vacío se quitan su ítem, su espacio libre escrito, su chunk
  (también del arreglo del superbloque) y sus extensiones de aparato, y se
  descuentan los bytes de cada aparato. Si después de cuatro vueltas el
  grupo no se vació, se dice qué quedó.
- Los bloques compartidos entre instantáneas dejan de estarlo al
  reubicarse.
- Quitar un grupo pone al día las características RAID5/6 y RAID1C3/4 del
  superbloque: se quitan si ya no queda ningún chunk con ese perfil.

### Perfiles y aparatos
- Convertir: se valida que haya aparatos para cada perfil pedido (y en un
  volumen mixto, el mismo para datos y metadatos); los chunks nuevos de
  cada tipo pedido usan el perfil de destino; los grupos de ese tipo con
  otro perfil se cierran todos y se reubican uno por uno.
- Achicar un aparato: no se crean chunks más allá del tamaño nuevo, se
  reubican los grupos con alguna franja que pase de él y quedan el ítem del
  aparato y el total del superbloque con el tamaño nuevo. Agrandar cambia
  solo esos dos, hasta lo que mide el aparato. Mínimo, 16 MiB.
- Agregar: número siguiente al mayor, uuid nuevo, su ítem en el árbol de
  chunks (con el fsid de los metadatos), total y cantidad de aparatos del
  superbloque al día, y en la confirmación su superbloque. Si algo falla,
  el aparato se devuelve.
- Quitar: se rechaza, diciendo el perfil, si algún grupo quedaría sin los
  aparatos que su perfil necesita (hay que convertir antes). Se reubican
  todos los grupos con franjas en él sin crear chunks en él, se quitan su
  ítem y sus estadísticas, se confirma sin él (si era el principal, pasa a
  serlo el de número más bajo) y se ponen en cero sus copias del
  superbloque. Si la confirmación falla, vuelve a estar en el volumen.

### Nodos
- El `Nodo` de la interfaz es `(índice del subvolumen << 40) | número de nodo`.
  El índice lo reparte el volumen al ver cada subvolumen y la raíz de montaje
  tiene el 1.
- Los enlaces de un directorio se calculan como 2 más sus subdirectorios: en
  Btrfs los directorios guardan 1.
- Un nodo que queda sin nombres mientras se usa queda huérfano con su ítem
  `ORPHAN`. `liberar` lo borra; si nadie lo libera, lo borra el próximo
  montaje de escritura. `enlazar` le puede devolver un nombre antes
  (`REVIVIR_HUERFANOS`).
- Un subvolumen quitado queda con referencias en 0, la bandera de muerto y
  su huérfano en el árbol raíz. Su árbol se suelta entero en `liberar` o al
  montar, pasando a referencia compartida los bloques que comparte con otros.

### Archivos
- Un archivo entero de hasta `min(2048, sector − 1, ítem máximo)` bytes va en
  línea. Al crecer más, lo en línea pasa a un sector propio y lo nuevo se
  escribe aparte.
- Las escrituras se hacen en tramos de 1 MiB, cada uno su propia operación.
  Si se acaba el espacio a mitad, se devuelve lo escrito, según el contrato.
- Truncar pone en ceros la cola del último sector.

### Daño
- Todo daño se dice entero: `ErrorArchivos::Corrupto` con el texto general y
  el número, y `ultimo_dano()` con el bloque, la copia, la suma guardada y la
  calculada, o lo que sea ([D-035](../decisiones/D-035.md)).
- Un bloque malo con otra copia buena (DUP) se lee de la buena y queda en
  `avisos()`.
- Daño en lo que hace falta para escribir (superbloque principal, árbol raíz,
  grupos) deja el volumen de solo lectura con el motivo. Nunca se escribe
  sobre lo dañado.

### Se monta de solo lectura, con el motivo, cuando
- se pidió;
- el aparato es de solo lectura;
- el superbloque principal está dañado y se usa una copia;
- al volumen le falta algún aparato (y lo que queda alcanza para leer);
- tiene características incompatibles o de solo lectura que no sabe
  escribir: zonas o desconocidas;
- tiene referencias del formato viejo;
- tiene árbol de grupos sin árbol de espacio libre;
- falla una confirmación.

Se rechaza, con el motivo, un volumen:
- con características incompatibles que no sabe leer, entre ellas el árbol
  de extensiones v2 y el árbol de franjas RAID;
- con un tipo de suma desconocido;
- con tamaños de sector o de nodo imposibles, o raíces sin alinear;
- al que le faltan aparatos con algo que no se puede leer ni rearmar;
- sobre un aparato de bloques de más de 4096 bytes.

## Lo que no hace
- No deduplica ni reemplaza un aparato por otro en un solo paso (se agrega
  uno y se quita el otro), ni quita un aparato que falta (el volumen al que
  le falta uno es de solo lectura).
- No activa ni desactiva las cuotas: escribe las que el volumen tiene.
- No envía ni recibe subvolúmenes.
- No sirve archivos a otros programas: eso es del servicio `archivos`, que
  lleva la caché de páginas y la escritura diferida. Esta pieza escribe en el
  aparato al confirmar y usa `vaciar` solo como barrera.
- No toca ningún disco por su cuenta: la sección `btrfs` de `inicio` solo usa
  `DiscoMemoria`.

## Se toca libremente
- Los cuerpos de las funciones, mientras cumplan esta hoja.
- Los tamaños de las cachés (bloques limpios, extensiones descomprimidas), el
  umbral de bloques sucios para confirmar, la reserva de nodos de metadatos y
  los tamaños de los chunks nuevos.
- Dónde se busca espacio libre dentro de un grupo.

## No tocar sin revisar
- `transaccion.rs#confirmar_adentro`: el orden árboles, `vaciar`,
  superbloque, `vaciar`.
- `arbol.rs#verificar_bloque`: cada regla protege de seguir un bloque dañado.
- `referencias.rs#aplicar_una`: la cuenta de referencias de las extensiones.
- `espacio.rs#asignar`: nunca entregar lo fijado.
- `lib.rs#montar_interno`: qué se monta, cómo y qué no.
- `lib.rs#escribir_logico`: la paridad de cada fila RAID5/6.
- `registro.rs#escribir_registro`: el registro va después de vaciar, con el
  superbloque vigente, y sus bloques quedan fijados.
- `cuotas.rs#con_vista_confirmada`: las raíces de antes, solo leyendo lo
  confirmado.
- `espacio.rs#cargar_libres_guardados`: el espacio libre guardado solo se
  cree si cuadra con el grupo.
- `aparatos.rs#quitar_aparato`: nada queda en el aparato y el superbloque
  nuevo no lo nombra.

## Dónde tener más cuidado
- **Reentrada al crear chunks** ([E-066](../errores/E-066.md)). Crear un
  chunk cambia los árboles de chunks, de aparatos y de grupos. Por eso nunca
  se hace mientras se copia un camino:
  - los chunks de metadatos y de sistema se crean antes, al empezar cada
    operación (`asegurar_metadatos`), cuando queda menos de dos veces la
    reserva;
  - `asignar` solo crea chunks de datos;
  - durante una confirmación y durante la creación de un chunk no se usa la
    reserva de nodos.
- **Un chunk a medias deja un volumen que no monta**
  ([E-112](../errores/E-112.md)). El del sistema necesita bloques de
  metadatos (árbol de aparatos) y el de metadatos bloques del sistema
  (árbol de chunks). Por eso se ubican todos en memoria antes de escribir
  ítems, y la creación vuelve atrás entera si falla: un `SinEspacio` que se
  tolera nunca deja nada hecho. La revisión compara el árbol de chunks con
  el arreglo del superbloque y el árbol de aparatos, porque en memoria un
  chunk a medias funciona igual.
- **Tamaño de los chunks en aparatos justos** ([E-113](../errores/E-113.md)):
  la franja es lo más grande que cabe, no la mitad de la mitad del
  objetivo; y el chunk del sistema no pasa de 8 MiB. Al convertir, los
  chunks viejos siguen ocupando su lugar hasta que se reubican.
- **Lo que se informa es el volumen en memoria** ([E-110](../errores/E-110.md)):
  las características incompatibles salen de `incompat_vigentes()` (las
  confirmadas, más las que agrega la transacción, menos las que dejó de
  usar), y todo superbloque que se escribe con árboles que nombran algo
  nuevo (también el del registro) lleva las que eso usa. Solo `generacion`
  es, a propósito y con ese nombre, lo confirmado.
- **La raíz del árbol raíz se copia en cada confirmación**: su generación
  tiene que ser la del superbloque, y otros sistemas lo comprueban.
- **Ítems de hoja empaquetados**: el área de datos de una hoja va pegada al
  final, sin huecos, en el orden de los ítems; otros sistemas rechazan hojas
  con huecos.
- **Referencias en línea ordenadas** por tipo creciente y, dentro del tipo,
  por valor decreciente (hash para datos, raíz o padre para árbol); y el
  ítem no puede pasar de `((nodo − 101) >> 4) − 25` bytes antes de pasar
  referencias a clave propia.
- **Soltar un subvolumen** que comparte bloques con instantáneas: los bloques
  compartidos de generación mayor que la de su última instantánea que eran
  del subvolumen que muere pasan antes a referencia compartida
  (`FULL_BACKREF`) recursivamente; si no, las instantáneas pierden sus
  referencias.
- **Al crecer un archivo en línea** ([E-067](../errores/E-067.md)), lo en
  línea se pasa primero a un sector propio; tratarlo como si empezara en 0
  arma un búfer de ceros del tamaño de todo el hueco.
- **`gen` es palabra reservada** en la edición 2024 de Rust
  ([E-065](../errores/E-065.md)): la generación esperada de un bloque se
  llama `generacion_esperada`, y la de la cabecera de la caché v1,
  `generacion_cab`.
- **Las raíces de antes para las cuotas** se calculan al empezar la
  confirmación, antes de copiar nada más: después el árbol de extensiones ya
  cambió. Lo que se asigna y suelta en la misma transacción nunca estuvo en
  lo confirmado.
- **El registro y los datos que nombra** no están en el árbol de
  extensiones: al reproducir se reservan antes de asignar nada, y la
  reproducción no confirma a mitad (una confirmación pondría `log_root` en
  0 con el registro a medias).
- **Sincronizar con chunks nuevos** confirma: el árbol de chunks confirmado
  no los tiene y el registro no podría ubicar sus datos.
- **Patrones en clausuras con la edición 2024** ([E-068](../errores/E-068.md)):
  en un `find` sobre pares por referencia se escribe `|&(&a, &l)|`, no
  `|(&a, &l)|`.
- **Cuotas simples y dueños**: el dueño de un bloque de árbol se lee de su
  cabecera al crear y al quitar su ítem (siempre el mismo); el de datos va
  en el ítem. Lo que el balance mueve hereda dueño y generación, o las
  cuentas derivarían.
- **Quitar el aparato principal**: el principal pasa a otro antes de
  confirmar; el superbloque nuevo no se escribe en el que se va.
- **Paridad al escribir**: la fila se lee del aparato; los datos se escriben
  al momento y los bloques de árbol al confirmar, uno por uno, así cada
  escritura ve la fila al día.

## Pruebas
Las comprobaciones automáticas están apagadas
([D-038](../decisiones/D-038.md)). La prueba es la sección «sistema de
archivos Btrfs» de [inicio](inicio.md), en la máquina real de César.

`construir.sh` hace con mkfs.btrfs doce imágenes:
- `principal.img`: 128 MiB, metadatos DUP, datos single, crc32c, nodos de
  16 KiB, con un subvolumen `sub`. Trae `leeme.txt` con un atributo
  extendido, `duro.txt` como enlace duro, `enlace` simbólico, `grande.bin`
  de 1,5 MB, `disperso.bin` de 10 MiB con dos marcas, `dir/` con 300
  archivos, `vacio.dat` y `chico.txt` en línea.
- `zstd.img`, `zlib.img` y `lzo.img`: 16 MiB mixtos, comprimidos con cada
  algoritmo y con sumas xxhash64, sha256 y blake2b.
- `raid5-1.img` y `raid5-2.img`: un volumen RAID5 (datos y metadatos) de dos
  aparatos de 125 MiB, vacío (mkfs.btrfs solo llena volúmenes de un
  aparato).
- `raid6-1.img` a `raid6-3.img`: un volumen RAID6 de tres aparatos de
  125 MiB, vacío.
- `libre-v1.img`: 64 MiB sin árbol de espacio libre ni árbol de grupos, con
  lo mismo que las comprimidas.
- `cuotas.img`: 64 MiB con cuotas, con lo mismo que `principal.img`.
- `squota.img`: 128 MiB con cuotas simples, vacío (mkfs.btrfs con
  `--rootdir` y cuotas simples deja las cuentas mal, y su ítem de límites
  de 0/5 con basura, que la prueba limpia).

Todas van juntas en `BTRFS.IMG`, sin sus bloques de 4 KiB en cero (formato
al lado del script). Las de un aparato se arman en memoria propia y se
montan sobre `DiscoMemoria`; las de varios, sobre un disco en memoria
disperso de la prueba (solo guarda los bloques no nulos).

Lo que se prueba:
- reconocer las doce y no reconocer ceros ni una FAT16;
- montar, revisar y ver el grupo de metadatos DUP;
- leer lo conocido:
  - enlace duro (mismo nodo, 2 enlaces) y simbólico;
  - `grande.bin` entero y cruzando extensiones;
  - huecos, marcas y bloques ocupados de `disperso.bin`;
  - el vacío, el en línea y el atributo extendido;
- directorios:
  - la raíz de a 3 entradas y `dir/` de a 7;
  - enlaces de la raíz (2 + dir + sub);
  - `..`, el subvolumen y la lista de subvolúmenes;
- crear y escribir:
  - carpeta y 3 MiB en extensiones;
  - sobrescritura sin alinear;
  - archivo en línea que crece y disperso a 50 MB;
  - truncar y crecer, cambiar atributos;
  - simbólico y atributos extendidos;
  - revisión al final;
- renombrar, enlazar y borrar:
  - enlace duro y renombrar dentro, entre directorios y encima de otro
    (el reemplazado queda huérfano y se libera);
  - directorio dentro de sí;
  - quitar directorios, liberar con enlaces;
  - 600 archivos de nombre largo, listados de a 50, con 400 borrados;
  - revisión;
- subvolúmenes:
  - instantánea escribible y de solo lectura de `sub`, independientes del
    original;
  - instantánea de la raíz que comparte `grande.bin` y muestra `sub` vacío;
  - subvolumen nuevo que se quita como directorio vacío;
  - borrar una instantánea;
  - revisión;
- desmontar y volver a montar:
  - todo lo escrito sigue;
  - el huérfano no liberado desaparece;
  - revisión;
- daño:
  - una copia DUP dañada se lee de la otra y avisa;
  - el superbloque principal dañado monta de la copia de 64 MiB, de solo
    lectura con el motivo;
- cada imagen comprimida: leer entero y en medio con su algoritmo y su suma,
  escribir sin comprimir encima, volver a montar y revisar;
- solo lectura pedida: rechaza escribir y no cambia ni un byte;
- volumen que dice tener dos aparatos y trae uno: solo lectura con el
  motivo;
- bloque de árbol dañado sin otra copia: `Corrupto` y el daño dice qué
  bloque y qué suma;
- corte de luz:
  - la misma confirmación se corta en varios puntos de sus escrituras;
  - cada vez monta con la generación anterior entera o la nueva entera;
  - la revisión no encuentra nada.
- compresión al escribir: un archivo por propiedad con zlib, lzo y zstd, uno
  por bandera, uno por la opción del volumen y uno que no se achica; cada
  uno con su algoritmo en sus extensiones, menos de un tercio en disco, las
  características lzo y zstd encendidas, igual tras volver a montar, y una
  escritura en medio de lo comprimido;
- `..` exacto: un subvolumen anidado en `sub` y dos instantáneas de `sub` en
  lugares distintos; el `..` de cada lugar vacío es su propia instantánea,
  también tras volver a montar;
- RAID5 y RAID6: montar todos los aparatos con escritura, escribir 3 MB y
  200 archivos, revisar, volver a montar y leer; leer sin cada aparato (y
  sin cada par en RAID6), de solo lectura con el motivo; dañar la franja de
  datos de `grande.bin` y leerla bien rearmada con la paridad;
- caché v1: activarla, revisar que coincide en cada grupo, escribir y
  borrar, volver a montar con el espacio libre de cada grupo tomado de su
  caché sin avisos, y revisar otra vez;
- balance: reubicar todos los grupos de `principal.img` con una
  instantánea; no queda ningún grupo viejo, los archivos siguen iguales y la
  revisión no encuentra nada, también tras volver a montar;
- cuotas: recontar, escribir en la raíz y en `sub`, instantánea, escribir en
  ella y borrar; lo llevado es igual a contar de cero, está al día y sigue al
  día tras volver a montar; un límite de exclusivo en `sub` frena una
  escritura con `CuotaExcedida`, y sin él se escribe;
- registro de árbol: crear y escribir, cambiar un archivo en línea y
  renombrar otro, sincronizar cada uno sin que se confirme, crear uno sin
  sincronizar y cortar la luz; de solo lectura se ve lo confirmado y avisa;
  con escritura se reproduce: lo sincronizado está, el nombre viejo no, lo no
  sincronizado no, una generación más, y la revisión no encuentra nada;
- cuotas simples y límites: escribir en la raíz, en un subvolumen y una
  instantánea; la revisión cuenta igual de cero, referido igual a
  exclusivo; borrar (desenlazar y liberar el huérfano, como el árbol de
  nombres; [E-111](../errores/E-111.md)) devuelve lo suyo a 0/5; un límite de referido en 0/5 y
  uno de exclusivo en un grupo 1/1 con el subvolumen frenan la escritura;
  separar y quitar el grupo; balance y revisión; volver a montar, recontar
  y revisar;
- sincronizar directorios: una carpeta nueva con un archivo, una
  subcarpeta nueva con lo suyo y un archivo movido desde la raíz; tras el
  corte está todo y el nombre viejo no; después quitar una entrada de la
  raíz y crear otra, sincronizar la raíz, cortar: lo quitado no vuelve y lo
  nuevo está; revisión cada vez;
- perfiles y aparatos (sobre `principal.img` en disco disperso): agregar un
  aparato vacío de 128 MiB, convertir todo a RAID1, revisar y volver a
  montar con los dos; quitar uno en RAID1 se rechaza diciendo el perfil;
  volver a single/DUP, quitar el aparato principal (queda sin superbloque),
  achicar el otro a 100 MiB, revisar y volver a montar con el que queda.
