---
id: fat
tipo: declaracion
capa: pieza
codigo: usuario/fat
depende_de: [comun]
decisiones: [D-011, D-012, D-021, D-029, D-030, D-031, D-035, D-045]
errores: [E-076, E-463]
zonas_protegidas:
  - ruta: usuario/fat/src/volumen.rs#Geometria::leer
    huella: ""
    motivo: "Decide si un volumen es FAT y de qué variante, y valida cada número del sector de arranque antes de leer nada más. Aflojar una regla deja que una cuenta mal hecha lea o escriba fuera del volumen."
  - ruta: usuario/fat/src/lib.rs#apuntar_fat
    huella: ""
    motivo: "Escribe una entrada de la FAT: en FAT12 comparte bytes con la vecina y en FAT32 conserva los 4 bits altos. Un error aquí corrompe cadenas ajenas sin que nada lo diga hasta mucho después."
  - ruta: usuario/fat/src/nombres.rs#POSICIONES_LARGAS
    huella: ""
    motivo: "Dónde van las 13 unidades UTF-16 dentro de una entrada de nombre largo; las lee y las escribe cualquier otro sistema que monte el volumen."
---

# fat

Sistema de archivos FAT (FAT12, FAT16 y FAT32, con nombres largos) en modo
usuario (`usuario/fat`, crate `fat`), escrito el 2026-12-19. Es una de las
piezas que van encima de la base ([D-030](../decisiones/D-030.md)): en los
kernels monolíticos el sistema de archivos vive dentro del kernel; en Nuvarok
es una pieza de modo usuario ([D-029](../decisiones/D-029.md), tabla «Lo que
en Nuvarok va en modo usuario» de
[I-006](../investigacion/externa/I-006.md)). Lo aprendido del formato y de
cómo lo hacen los grandes está en
[I-021](../investigacion/externa/I-021.md); se toman principios generales, sin
copiar código de nadie ([D-011](../decisiones/D-011.md),
[D-045](../decisiones/D-045.md)). No tiene nada propio de Linux
([D-021](../decisiones/D-021.md), [D-031](../decisiones/D-031.md)).

## Qué hace y qué promete

Código en Rust `#![no_std]` con `alloc`, sin `unsafe` y sin dependencias fuera
de `comun`. No llama al núcleo: corre en cualquier programa de usuario que le
dé un aparato de bloques.

### Aparato de bloques (`comun::bloques`)
La interfaz general sobre la que trabaja, definida en `comun` para que la
implementen la pieza [disco](disco.md) (`disco::Bloques`) y cualquier otro aparato:
`AparatoBloques` con `tamano_bloque`, `cantidad_bloques`, `leer`, `escribir`,
`vaciar` y `solo_lectura`, y su contrato (bloques enteros, potencia de dos de
al menos 512, rangos comprobados sin tocar nada, `vaciar` vuelve con todo en
el medio permanente). `comprobar_pedido` aplica el contrato para cualquier
implementación. `DiscoMemoria<B>` la implementa sobre bytes en memoria
(`Vec<u8>`, `&mut [u8]`…), de lectura y escritura o de solo lectura, y cuenta
los bloques leídos y escritos. La declaración de esa parte está en
[comun](comun.md).

### Montaje (`volumen.rs`)
`Fat::montar(aparato)` lee el bloque 0 y valida, antes de leer nada más:
salto inicial, firma `0x55AA`, bytes por sector (512 a 4096, igual al tamaño
de bloque del aparato), sectores por clúster (potencia de dos), sectores
reservados y copias de FAT distintos de cero, total de sectores dentro del
aparato, área de datos con al menos un clúster, FAT con entrada para cada
clúster, y en FAT32 versión 0.0, clúster raíz dentro del volumen y FAT activa
existente. Cada rechazo es `ErrorFat::Formato` con la regla en palabras.

La variante sale así: sector de arranque sin tamaño de FAT de 16 bits (forma
FAT32) es FAT32; si no, menos de 4085 clústeres es FAT12 y si no FAT16 (más
de 65524 con forma FAT12/16 es un error). Lee FSInfo (FAT32) si sus tres
firmas son correctas: los libres que dice solo se informan
(`libres_segun_fsinfo`), el próximo libre se usa como punto de partida. La
etiqueta es la del directorio raíz o, si no hay, la del sector de arranque.
Montar no escribe nada.

### Formateo (`formato.rs`)
`formatear(aparato, etiqueta, serie)` deja el aparato como un FAT32 vacío:
clústeres de 4 KiB, o menores si hacen falta para llegar a los 65 525 que pide
FAT32, dos FAT, FSInfo y copia del sector de arranque en el sector 6. Un tramo
que no alcanza se rechaza sin escribir. El sector de arranque se escribe al
final, después de una barrera. Lo usa el [instalador](instalador.md) para la
partición de arranque. Sin probar en la máquina real.

### Operaciones (`lib.rs`)
Rutas con `/`, con o sin `/` inicial; `.` y `..` como componentes se rechazan
con `NombreInvalido` (resolverlos es del árbol de nombres de encima). Los
nombres se comparan sin distinguir mayúsculas (Unicode simple) y se encuentra
una entrada por su nombre largo o por su nombre corto.

| Operación | Qué hace |
|---|---|
| `listar(ruta)` | Entradas del directorio sin `.`, `..` ni etiqueta: nombre, nombre corto, atributos, tamaño, primer clúster, fechas de creación y modificación. |
| `info`, `existe` | Una entrada (la raíz da un directorio sin nombre). |
| `leer(ruta, desplazamiento, destino)`, `leer_todo` | Bytes del archivo; 0 al final. |
| `crear_archivo`, `crear_directorio` | Entrada nueva; el directorio nace con un clúster en cero con `.` y `..` (`..` = 0 si el padre es la raíz). |
| `escribir(ruta, desplazamiento, datos)` | Escribe y alarga; el hueco entre el final anterior y el desplazamiento queda en ceros. |
| `escribir_todo(ruta, datos)` | Crea o deja el archivo con exactamente esos datos. |
| `truncar(ruta, largo)` | Corta y libera clústeres, o alarga con ceros. |
| `renombrar(origen, destino)` | Renombra o mueve archivo o directorio; destino existente es `YaExiste` salvo que sea la misma entrada (cambio de mayúsculas); un directorio no puede ir dentro de sí (`DentroDeSiMismo`); el `..` del directorio movido apunta al padre nuevo. |
| `borrar(ruta)` | Archivo o directorio vacío (`DirectorioNoVacio` si no); la raíz no. |
| `clusteres_libres`, `bytes_libres` | Se cuentan en la FAT una vez y se llevan al día. |
| `comprobar()` | Recorre todos los directorios y la FAT: archivos, directorios, clústeres en uso, ocupados, libres, malos, perdidos, cruzados, largos incoherentes y cadenas rotas. `Revision::sana()`. |
| `sincronizar()`, `desmontar()` | Escribe FSInfo (FAT32) si algo cambió y pide `vaciar` al aparato; `desmontar` además devuelve el aparato. |
| `poner_reloj(fn() -> Fecha)` | De dónde salen las fechas; sin reloj, 1980-01-01. |

Todo cambio queda escrito en el aparato al volver la operación. Desde el
2026-12-23 (escrito, sin probar en la máquina real) se guarda en memoria para
no releerlo: un tramo de 32 KiB de la FAT activa (lo que cambia una operación se
escribe de una vez por tramo y en cada copia, [E-463](../errores/E-463.md); los cambios se escriben a la
vez en cada copia), hasta 32 cadenas de clústeres ya recorridas (se olvidan al
escribir la FAT) y hasta 32 directorios ya interpretados (se olvidan con
cualquier escritura). Datos y directorios seguidos en el aparato se piden en
un solo pedido, de hasta 128 KiB. Con un aparato de solo lectura toda operación que cambia algo
devuelve `SoloLectura` sin escribir.

### Adaptación a la interfaz de archivos (`archivos.rs`)
Capa encima de la API de rutas, que queda intacta, para el servicio de
árbol de nombres y montajes (la interfaz está en [comun](comun.md),
`comun::archivos`). Cumple el contrato de montaje de esa interfaz con los
nombres `fat::Volumen<B>` (implementa `SistemaArchivos`),
`fat::reconocer(&mut B) -> bool` y
`fat::montar(B, OpcionesMontaje) -> Result<Volumen<B>, ErrorArchivos>`, más
`Volumen::en_aparato(self) -> B` (sincroniza lo mejor que puede y devuelve el
aparato), `Volumen::desmontar(self) -> Result<B, (ErrorArchivos, B)>` (igual,
pero dice si la sincronización falló y devuelve el aparato en los dos casos),
`Volumen::fat()` y `Volumen::comprobar()`.
- **`reconocer`** lee solo el bloque 0 y dice `true` si `Geometria::leer` lo
  acepta; con cualquier duda, `false`. **`montar`** valida igual que
  `Fat::montar`; con `solo_lectura` o con un aparato de solo lectura no
  escribe nada (tampoco FSInfo al desmontar) y toda operación que cambia algo
  da `SoloLectura` después de comprobar el nodo. Instala un reloj propio que
  lee la hora que da `poner_hora` (contador compartido por los volúmenes FAT
  del programa, en UTC, de 1980 a 2107; sin hora, `Fecha::ORIGEN`).
- **Números de nodo.** FAT no los tiene: se inventan con dos tablas (nodo →
  ruta y ruta → nodo, con el nombre real de cada entrada), la raíz es el nodo
  1 y los demás se numeran desde 2 sin reutilizar nunca un número. Un número
  de algo borrado da `NodoInvalido`. `renombrar` reescribe por prefijo las
  rutas de lo que cuelga de lo movido. Las tablas crecen con los nombres que
  se miran y solo olvidan lo que se borra.
- **Posiciones de directorio.** `0` es `.`, `1` es `..` y la de una entrada
  es `2 +` el número de su ranura corta en el directorio. Una entrada no
  cambia de ranura mientras exista y los directorios no se encogen, así que
  altas y bajas de otras entradas no mueven las posiciones: un recorrido con
  borrados intercalados no repite ni salta nada de lo que ya estaba. Una
  entrada nueva que caiga en una ranura anterior a la posición actual no sale
  en ese recorrido (no existía al empezar); renombrar es borrar e insertar, y
  puede salir otra vez.
- **Capacidades:** `PRESERVA_MAYUSCULAS` y `TIEMPO_CREACION`. Sin
  `MAYUSCULAS` los nombres se comparan sin distinguir mayúsculas; sin
  `PERMISOS`, `DUENOS` ni `BORRAR_ABIERTOS` el árbol de nombres pone dueños y
  permisos del montaje y no desenlaza nodos abiertos (`Ocupado`). Atributos:
  dueño 0, grupo 0, permisos `0o777`, 1 enlace (2 un directorio), acceso y
  cambio de nodo iguales a la modificación (FAT no los guarda), bloques en
  unidades de 512 bytes contando los clústeres de la cadena.
  `cambiar_atributos` aplica tamaño (como `truncar`), modificación y creación
  (no en la raíz, que no tiene entrada); dueño, grupo, permisos, acceso y
  cambio distintos de lo presentado dan `NoSoportado`, y si coinciden se
  ignoran sin error. Se comprueba todo antes de cambiar nada.
- **`crear`** solo archivos y directorios (`NoSoportado` para aparatos,
  tuberías y enchufes); `crear_simbolico` y `enlazar` dan `NoSoportado`;
  `leer_simbolico` da `ArgumentoInvalido`; `liberar` da `ArgumentoInvalido`
  para un nodo vivo y `Ok` para uno que ya no tiene nombre, porque FAT nunca
  deja huérfanos: `desenlazar`, `quitar_directorio` y `renombrar` sobre un
  destino existente borran de verdad y devuelven `enlaces_restantes: 0`, y el
  servicio llama a `liberar` después ([E-088](../errores/E-088.md)).
- **`escribir`** devuelve cuántos bytes escribió: todo, o, si se acaba el
  espacio a mitad, lo que cabe en lo que ya tiene el archivo más los clústeres
  libres (`SinEspacio` si no cabe nada); pasar de 4 GiB menos 1 es
  `ArchivoGrande` sin escribir. Nombres: UTF-8 de hasta 255 unidades UTF-16
  (`NombreLargo`); `info_volumen` informa `nombre_maximo` 765 bytes, bloque =
  clúster, identificador = número de serie en los 4 primeros bytes y etiqueta.
- **`renombrar`** sigue la interfaz: destino existente se reemplaza (archivo
  por no directorio, directorio solo por uno vacío; `NoEsDirectorio`,
  `EsDirectorio`, `DirectorioNoVacio`), el mismo nombre del mismo nodo no hace
  nada, un cambio solo de mayúsculas se hace en su lugar, y un directorio
  dentro de sí o de un descendiente es `ArgumentoInvalido`. Todo lo que puede
  fallar se comprueba antes de tocar nada. El reemplazo es **atómico**
  (`RENOMBRAR_ATOMICO`, `Fat::reemplazar`): la entrada del destino pasa a tener
  los datos del origen (conserva sus ranuras y el nombre con que estaba) y la
  del origen desaparece. Si las dos entradas cortas están en el mismo sector
  (lo normal al renombrar dentro de un directorio) los dos cambios son **una
  sola escritura de sector**. Si no, se hace en pasos con una barrera
  (`vaciar`) entre ellos y dos marcas en el byte 12 de las entradas (`0x80` en
  el origen, `0x40` en el destino; DOS y Windows solo ponen ahí los bits de
  minúsculas `0x08` y `0x10`) que dicen en qué paso quedó una caída. Al montar
  con escritura, `Fat::abrir_escritura` recorre el volumen, busca las marcas y
  termina el reemplazo (el destino ya tenía los datos del origen) o lo
  deshace (no los tenía), así que nadie ve dos entradas ni ninguna. Solo se
  recorre si el volumen no se cerró sin problemas: FAT16 y FAT32 llevan el bit
  «cerrado sin problemas» de la entrada 1 de la FAT (bit 15 y bit 27), que se
  baja al montar con escritura y se sube en `Fat::cerrar` (desmontar); FAT12 no
  lo tiene y se recorre siempre (son pocos clústeres). Lo único que una caída
  entre los pasos deja es el espacio del destino viejo sin liberar (clústeres
  sin dueño, que `comprobar` cuenta). Las ranuras de nombre largo del origen se
  borran después del cambio: sueltas no se leen como nada. `Volumen::avisos()`
  dice cuántos reemplazos recuperó al montar y `motivo_solo_lectura()` por qué
  un volumen pedido con escritura quedó de solo lectura.
- Los errores de `ErrorFat` pasan a `ErrorArchivos` sin perder detalle: el
  fallo del aparato viaja como `Bloques(…)`, el formato inválido como
  `Corrupto { texto, numero: 0 }` y la cadena rota con su clúster como
  `numero`; el directorio lleno es `SinNodos`.

### Nombres (`nombres.rs`)
- Nombre válido: no vacío, ni `.` ni `..`, sin caracteres de control ni
  `" * / : < > ? \ |`, sin punto ni espacio al final, hasta 255 unidades
  UTF-16.
- Si el nombre ya es 8.3 ASCII válido y base y extensión están cada una toda
  en mayúsculas o toda en minúsculas, se guarda solo la entrada corta con las
  banderas de minúsculas (0x08 base, 0x10 extensión). Si no, entrada corta con
  cola `~n` (n de 1 a 999999, el primero libre en el directorio, base hecha de
  lo que admite un nombre corto, `_` por lo demás) y entradas largas con la
  suma de comprobación de la corta.
- Al leer, una serie de entradas largas solo vale si llega completa, en
  orden, con la misma suma y la suma coincide con la corta; si no, se usa el
  nombre corto. Los bytes altos de los nombres cortos se leen como página de
  códigos 437; el `0x05` inicial es `0xE5`.

### Ubicación de entradas
Una entrada nueva usa la primera serie de ranuras libres seguidas (borradas o
después del fin) que le alcance. Si no hay, un directorio de cadena crece un
clúster en cero (hasta 65536 entradas); la raíz fija de FAT12/16 no crece
(`DirectorioLleno`).

### Asignación
Primer clúster libre desde el último asignado (o el de FSInfo), dando la
vuelta al final. Los clústeres nuevos de una escritura se encadenan y se escriben
juntos, y al final se enganchan al archivo: un corte en medio solo los pierde. Si
no hay espacio para todos, se devuelven y el archivo queda como estaba.

## Lo que no hace
- No sirve archivos a otros programas: no usa canales ni el paginador de
  usuario de [memoria](memoria.md). Eso es del servicio de árbol de nombres y
  montajes que va encima y usa el volumen por `comun::archivos`.
- No guarda dueños, permisos, enlaces duros ni simbólicos, aparatos,
  tuberías ni enchufes, ni conserva nodos borrados mientras siguen abiertos
  (el árbol de nombres decide con las capacidades).
- No lleva fechas de acceso al leer, no interpreta el atributo de solo lectura de una entrada (lo guarda y
  lo devuelve) y no encoge directorios al borrar.
- No toca ningún disco por su cuenta: la sección `fat` de `inicio` solo usa
  `DiscoMemoria`, y la sección `disco` monta la partición EFI con
  `disco::Bloques` de una conexión de solo lectura, que rechaza toda escritura.

## Se toca libremente
- Los cuerpos de las funciones, mientras cumplan esta hoja.
- El tamaño del tramo de la FAT, cuántas cadenas y directorios se recuerdan,
  lo que se pide de una vez y los búferes de ceros.
- La política de asignación (dónde se empieza a buscar), mientras se mantenga
  el orden «marcar fin, luego enganchar».

## No tocar sin revisar
- `volumen.rs#Geometria::leer`: cada regla de validación protege a todo lo
  demás de leer o escribir fuera del volumen.
- `lib.rs#apuntar_fat`: los bytes compartidos de FAT12 y los 4 bits altos de
  FAT32.
- `nombres.rs#POSICIONES_LARGAS`: el formato de las entradas largas que lee
  cualquier otro sistema.

## Dónde tener más cuidado
- **Orden de escritura.** Al borrar se marca primero la entrada y después se
  liberan los clústeres; al alargar, el clúster nuevo se marca fin de cadena
  antes de engancharlo; al truncar a cero, la entrada queda sin clúster antes
  de liberar. Si algo se corta en medio, quedan clústeres perdidos (que
  `comprobar` cuenta), nunca una entrada que apunta a clústeres libres.
- **Lo recordado.** La FAT solo se cambia por `fat_poner` y se escribe por `asentar_fat`, que ninguna operación deja pendiente, y lo demás solo por
  `escribir_sector`: ahí se olvida lo recordado. Una escritura al aparato por
  otro camino dejaría cadenas o directorios viejos.
- **Cadenas rotas.** Toda cadena se recorre con límite (la cantidad de
  clústeres) y comprobando cada número; un ciclo o un número fuera del volumen
  es `CadenaRota` con el clúster, nunca un bucle sin fin ni un acceso fuera.
- **FAT32 con el reflejo apagado** (bit 7 de las banderas extendidas): se lee
  y se escribe solo la FAT activa. Con el reflejo encendido se escriben todas.
- **`..` de un directorio hijo de la raíz vale 0**, también en FAT32, y así se
  escribe al crear y al mover.
- **El tamaño de bloque del aparato debe ser el de sector del volumen**; un
  disco de 4096 con un volumen de 512 se rechaza al montar.
- **La FAT de FAT12** reparte una entrada en dos bytes que pueden caer en
  sectores distintos: se leen y escriben byte por byte a través de la caché.

## Pruebas
Las comprobaciones automáticas están apagadas
([D-038](../decisiones/D-038.md)). La prueba es la sección «sistema de
archivos FAT» de [inicio](inicio.md), en la máquina real de César: tres
imágenes (FAT12 de 1 MiB con clústeres de 2 KiB, FAT16 de 8 MiB con
clústeres de 1 KiB, FAT32 de 34 MiB con clústeres de 512 bytes) que
`construir.sh` genera con mtools y mete al paquete de arranque como
`fat12.img`, `fat16.img` y `fat32.img`. Cada una se copia a memoria propia y
se monta sobre `DiscoMemoria`. Por cada imagen:
- montar: variante, etiqueta, geometría, libres, FSInfo y volumen sano;
- leer: los archivos conocidos completos y desde la mitad, el vacío, lo que
  no existe y un directorio;
- listar: la raíz y un directorio de nombre largo, y leer por nombre corto;
- crear y escribir: directorio, 40000 bytes, sobrescritura cruzando sectores,
  hueco con ceros, truncar y alargar, 40 nombres largos (el directorio crece),
  nombres cortos sin repetir y búsqueda en mayúsculas con acentos;
- renombrar y mover: cambio de mayúsculas, archivo y directorio a otro
  directorio, destino existente y directorio dentro de sí;
- borrar: directorio no vacío, raíz, archivos, directorio y vacío; la cuenta
  de libres llevada igual a la de la FAT y volumen sano;
- volver a montar: copias de la FAT iguales, lo escrito sobrevive, FSInfo
  igual a la FAT, volumen sano, y montado de solo lectura lee y rechaza
  escribir.

La adaptación a `SistemaArchivos` (`archivos.rs`) no tiene sección propia en
`inicio`: la ejerce la sección del servicio `archivos`, que monta las mismas
tres imágenes FAT sobre discos en memoria y recorre rutas, crea, escribe,
renombra, borra y vuelve a montar por esa interfaz y por el árbol de nombres.
