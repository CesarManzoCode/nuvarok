---
id: btrfs
tipo: declaracion
capa: pieza
codigo: usuario/btrfs
depende_de: [comun]
decisiones: [D-011, D-012, D-017, D-021, D-029, D-030, D-031, D-035, D-045]
errores: [E-065, E-066, E-067]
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
  - ruta: usuario/btrfs/src/lib.rs#montar_explicado
    huella: ""
    motivo: "Decide qué se monta, qué se monta de solo lectura y por qué, y qué se rechaza. Cada regla protege a un volumen que esta pieza no sabe escribir sin dañar."
---

# btrfs

Sistema de archivos Btrfs en modo usuario (`usuario/btrfs`, crate `btrfs`),
escrito el 2026-12-20. Es una de las piezas que van encima de la base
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
  aparato (`FalloMontaje`).
- `Volumen<B>` implementa `SistemaArchivos` entero, con el contrato de
  `comun::archivos`. `en_aparato(self)` confirma lo que falta y devuelve el
  aparato.
- Lo propio de Btrfs, fuera del rasgo:
  - Subvolúmenes: `crear_subvolumen`, `crear_instantanea(origen, dir, nombre,
    solo_lectura)`, `borrar_subvolumen` y `subvolumenes()`.
  - Atributos extendidos: `atributos_extendidos`, `leer_`, `poner_` y
    `quitar_atributo_extendido`.
  - `banderas_nodo`.
  - `comprobar() -> Revision`: recorre todo y compara referencias, uso de
    grupos, bytes usados y árbol de espacio libre.
  - Estado: `generacion`, `confirmaciones`, `motivo_solo_lectura`,
    `ultimo_dano`, `avisos`, `grupos`, `tipo_suma`, `tamano_nodo`,
    `tamano_sector`, `caracteristicas`, `ubicacion`, `raiz_arbol` y
    `posiciones_fisicas`.
  - `aparato()` y `aparato_mut()`.
- Los módulos `formato`, `sumas`, `zlib`, `lzo` y `zstd`, públicos para
  quien los necesite (la prueba de `inicio` usa `TipoSuma`).

### Formato que entiende
- **Superbloque y copias** (64 KiB, 64 MiB, 256 GiB).
  - Se usa el principal si su suma, firma y posición son buenas.
  - Si no, la copia buena de generación más alta, y se monta de solo lectura
    diciendo por qué.
  - Al confirmar se escribe en todas las copias que caben en el aparato, con
    la ranura de respaldo de raíces rotando.
- **Sumas**: crc32c, xxhash64, sha256 y blake2b-256, en metadatos y en datos
  (árbol de sumas). Archivos con `NODATASUM` no las llevan.
- **Árboles B con copia al escribir**.
  - Hojas y nodos se verifican al leer.
  - Al cambiar un árbol se copia el camino desde la raíz. Los bloques ya
    copiados en la transacción abierta se cambian en su lugar.
  - Las hojas se dividen equilibradas y se juntan al vaciarse; los nodos se
    dividen al llenarse y la raíz se achica cuando le queda un hijo.
- **Chunks y aparatos**.
  - Se leen `single`, `DUP`, RAID0, RAID1, RAID1C3, RAID1C4 y RAID10; se
    escriben `single` y `DUP`. RAID5/6 se reconoce y no se lee.
  - Un volumen de varios aparatos se monta de solo lectura, desde este
    aparato, diciendo por qué. Si algo que hace falta vive en otro aparato,
    se rechaza al montar (o la lectura da `Corrupto` con el detalle).
  - Los chunks nuevos son `single` o `DUP`, según el perfil que ya tenga el
    volumen para ese tipo, del 10 % del aparato como mucho, con un tope de
    1 GiB para datos, 256 MiB para metadatos y 32 MiB para sistema. Un chunk
    de sistema nuevo entra también en el arreglo del superbloque.
- **Árbol raíz y árboles de archivos**.
  - Subvolúmenes e instantáneas (`ROOT_ITEM`, `ROOT_REF`/`ROOT_BACKREF`,
    árbol de UUID).
  - Subvolumen predeterminado.
  - Un subvolumen anidado dentro de una instantánea se ve como un directorio
    vacío.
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
  - Se escribe siempre sin comprimir: una escritura sobre una extensión
    comprimida la reemplaza solo en el rango escrito.
- **Directorios**: `DIR_ITEM` por hash y `DIR_INDEX` por orden.
  - Las posiciones de `leer_directorio` son 0 para `.`, 1 para `..` y
    después los índices.
  - Los enlaces duros usan `INODE_REF`, o `INODE_EXTREF` cuando no caben.
  - Simbólicos en línea y atributos extendidos.
- **Espacio libre**.
  - Árbol de espacio libre (extensiones y mapas de bits) al leer; al escribir
    se reescribe como extensiones el grupo que cambió.
  - Árbol de grupos de bloques (`BLOCK_GROUP_TREE`) o grupos en el árbol de
    extensiones.
  - La caché v1 no se lee ni se escribe: se arma el mapa desde el árbol de
    extensiones y se deja `cache_generation` como estaba, así otro sistema la
    descarta por vieja.
- **Cuotas**: si el volumen las tiene, al escribir se marcan inconsistentes
  para que las recalcule quien las use.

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
  1. Se copia la raíz del árbol raíz.
  2. Se aplican las referencias acumuladas, se escriben los grupos, el
     espacio libre y las raíces, hasta que nada cambie.
  3. Se escriben los bloques sucios con su suma y la bandera `WRITTEN`.
  4. `vaciar`.
  5. Superbloque en cada copia.
  6. `vaciar`.
- Lo liberado en la transacción queda fijado (ni se entrega ni sale como
  libre) hasta que el superbloque nuevo está escrito. Así un corte de luz deja
  la generación anterior entera o la nueva entera.
- Si una confirmación falla, la transacción se descarta, se vuelve a leer lo
  último confirmado y el volumen queda de solo lectura con el motivo.
- Los datos de archivo se escriben al momento, en espacio libre. Solo
  cuentan cuando el superbloque que los referencia está escrito.

### Nodos
- El `Nodo` de la interfaz es `(índice del subvolumen << 40) | número de nodo`.
  El índice lo reparte el volumen al ver cada subvolumen y la raíz de montaje
  tiene el 1.
- Los enlaces de un directorio se calculan como 2 más sus subdirectorios: en
  Btrfs los directorios guardan 1.
- Un nodo que queda sin nombres mientras se usa queda huérfano con su ítem
  `ORPHAN`. `liberar` lo borra; si nadie lo libera, lo borra el próximo
  montaje de escritura.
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
- el volumen tiene varios aparatos;
- tiene características incompatibles o de solo lectura que no sabe
  escribir: zonas, cuotas simples o desconocidas;
- tiene un registro de árbol sin reproducir;
- tiene referencias del formato viejo;
- tiene árbol de grupos sin árbol de espacio libre;
- falla una confirmación.

Se rechaza, con el motivo, un volumen:
- con características incompatibles que no sabe leer, entre ellas el árbol
  de extensiones v2 y el árbol de franjas RAID;
- con un tipo de suma desconocido;
- con tamaños de sector o de nodo imposibles, o raíces sin alinear;
- con un chunk RAID5/6;
- al que le falta un aparato con algo necesario;
- sobre un aparato de bloques de más de 4096 bytes.

## Lo que no hace
- No comprime al escribir, no deduplica, no balancea ni reubica chunks, no
  agrega ni quita aparatos y no escribe RAID0/1/10/5/6.
- No reproduce el registro de árbol (log): monta lo último confirmado de solo
  lectura.
- No lleva cuotas: las marca inconsistentes.
- No escribe la caché de espacio libre v1.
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
- `lib.rs#montar_explicado`: qué se monta, cómo y qué no.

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
  llama `generacion_esperada`.

## Pruebas
Las comprobaciones automáticas están apagadas
([D-038](../decisiones/D-038.md)). La prueba es la sección «sistema de
archivos Btrfs» de [inicio](inicio.md), en la máquina real de César.

`construir.sh` hace con mkfs.btrfs cuatro volúmenes:
- `principal.img`: 128 MiB, metadatos DUP, datos single, crc32c, nodos de
  16 KiB, con un subvolumen `sub`. Trae `leeme.txt` con un atributo
  extendido, `duro.txt` como enlace duro, `enlace` simbólico, `grande.bin`
  de 1,5 MB, `disperso.bin` de 10 MiB con dos marcas, `dir/` con 300
  archivos, `vacio.dat` y `chico.txt` en línea.
- `zstd.img`, `zlib.img` y `lzo.img`: 16 MiB mixtos, comprimidos con cada
  algoritmo y con sumas xxhash64, sha256 y blake2b.

Los cuatro van juntos en `BTRFS.IMG`, sin sus bloques de 4 KiB en cero
(formato al lado del script). Cada uno se arma en memoria propia y se monta
sobre `DiscoMemoria`.

Lo que se prueba:
- reconocer las cuatro y no reconocer ceros ni una FAT16;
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
- volumen que dice tener dos aparatos: solo lectura con el motivo;
- bloque de árbol dañado sin otra copia: `Corrupto` y el daño dice qué
  bloque y qué suma;
- corte de luz:
  - la misma confirmación se corta en varios puntos de sus escrituras;
  - cada vez monta con la generación anterior entera o la nueva entera;
  - la revisión no encuentra nada.
