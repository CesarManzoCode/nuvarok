---
id: ntfs
tipo: declaracion
capa: pieza
codigo: usuario/ntfs
depende_de: [comun]
decisiones: [D-011, D-012, D-021, D-029, D-030, D-031, D-035, D-038, D-045]
errores: [E-070, E-071, E-072]
zonas_protegidas:
  - ruta: usuario/ntfs/src/volumen.rs#Geometria::leer
    huella: ""
    motivo: "Decide si un aparato es NTFS y valida cada número del sector de arranque (sector, clúster, total, LCN de $MFT y $MFTMirr, tamaños de registro y de bloque de índice) antes de leer nada más. Aflojar una regla deja que una cuenta mal hecha lea o escriba fuera del volumen."
  - ruta: usuario/ntfs/src/registro.rs#quitar_fixups
    huella: ""
    motivo: "Comprueba y quita las marcas de actualización de cada sector de un registro de la MFT o de un bloque de índice. Es lo que descubre una escritura cortada a medias; si acepta de más, la pieza lee como buena una estructura rota."
  - ruta: usuario/ntfs/src/volumen.rs#Volumen::revisar_limpieza
    huella: ""
    motivo: "Decide si se puede escribir: volumen sucio, diario $LogFile con operaciones sin confirmar, banderas pendientes de Windows o hibernación. La pieza no reproduce el diario; si esto deja pasar un volumen que Windows dejó a medias, escribir encima lo daña."
  - ruta: usuario/ntfs/src/guardado.rs#guardar
    huella: ""
    motivo: "Escribe un archivo en la MFT: reparte atributos entre el registro base y los de extensión con su $ATTRIBUTE_LIST. Un error aquí deja un archivo que otro NTFS (Windows) no puede leer."
  - ruta: usuario/ntfs/src/arbol.rs#Volumen::indice_quitar
    huella: ""
    motivo: "Quita una entrada de un índice B (directorio, $SDH, $SII, $O, $R): saca el predecesor de una hoja, junta y libera bloques vacíos. Un error deja un directorio fuera de orden o con bloques perdidos sin que nada falle al momento."
---

# ntfs

Sistema de archivos NTFS 3.1 en modo usuario (`usuario/ntfs`, crate `ntfs`),
escrito el 2026-12-20. Es una pieza del sistema que va encima de la base
([D-030](../decisiones/D-030.md)); implementa el rasgo `SistemaArchivos` de
[comun](comun.md) sobre cualquier aparato de bloques. Lo aprendido del formato
está en [I-035](../investigacion/externa/I-035.md); se toman los principios
publicados, sin copiar código de nadie ([D-011](../decisiones/D-011.md),
[D-045](../decisiones/D-045.md)). No tiene nada propio de Linux
([D-021](../decisiones/D-021.md), [D-031](../decisiones/D-031.md)).

## Qué hace y qué promete

Código en Rust `#![no_std]` con `alloc`, sin `unsafe` y sin más dependencia
que `comun`. No llama al núcleo. Lee y escribe volúmenes NTFS completos, y
formatea los suyos.

### Interfaz pública (`lib.rs`)
- `reconocer(&mut aparato) -> bool`: mira el sector de arranque y valida su
  geometría. Solo lee.
- `montar(aparato, opciones) -> Result<Volumen<B>, ErrorArchivos>` y
  `Volumen::montar_detallado`, que ante un volumen dañado devuelve además el
  texto completo (`ErrorMontaje { error, detalle }`): qué estructura, en qué
  lugar, qué se esperaba y qué se encontró ([D-035](../decisiones/D-035.md)).
- `Volumen<B>` implementa `SistemaArchivos` y agrega: `en_aparato()` (desmonta
  y devuelve el aparato), `motivo_solo_lectura()`, `detalle_dano()` (el último
  daño, completo), `geometria()`, `version()`, `etiqueta()`, `numero_serie()`,
  `comprobar()` (revisión de consistencia, ver abajo), los flujos con nombre
  (`flujos`, `crear_flujo`, `leer_flujo`, `escribir_flujo`, `truncar_flujo`,
  `borrar_flujo`), `info_ntfs()` (atributos de Windows, cifrado, comprimido,
  disperso, etiqueta de reanálisis, descriptor de seguridad),
  `cambiar_atributos_windows()` (solo lectura, oculto, sistema, archivo) y
  `crear_comprimido()`.
- `formatear(aparato, &OpcionesFormato) -> Result<B, ErrorFormato<B>>`:
  deja un volumen NTFS 3.1 válido; si falla, el aparato vuelve en el error.
  Opciones: etiqueta, bytes por clúster (de 512 al máximo de 65536, por
  omisión 4096), bytes por registro (1024 o 4096), hora, número de serie.
  Mínimo 4 MiB.
- Reexporta `comun::archivos` y `AparatoBloques`, `DiscoMemoria` y
  `ErrorBloques` de `comun::bloques`; y `comprimir_lznt1`/`descomprimir_lznt1`.

### Qué entiende del formato
Sector de arranque; `$MFT` y su espejo; registros con marcas de actualización
(*fixups*); atributos residentes y no residentes con su lista de ejecuciones
(*runs*); `$ATTRIBUTE_LIST` y registros de extensión (cargados al abrir el
archivo, guardados al escribirlo); `$STANDARD_INFORMATION` (versión 1.2 y 3.x),
`$FILE_NAME` en los espacios POSIX, Win32, DOS y Win32+DOS; `$DATA` sin nombre
y con nombre; índices `$I30` como árbol B (raíz residente, bloques `INDX`,
`$BITMAP` de bloques, subnodos, división y reunión de nodos); `$Bitmap`;
`$UpCase` (la tabla del volumen, no una propia, decide la comparación de
nombres); `$AttrDef`; `$Secure` (`$SDS`, `$SDH`, `$SII`: se escribe al
formatear y los archivos nuevos heredan el identificador del directorio, pero
no se interpreta); `$Extend` con `$ObjId` y `$Reparse`; archivos dispersos;
archivos comprimidos con LZNT1; cifrados (EFS); puntos de reanálisis.

### Montaje y volúmenes que no se escriben
Montar con escritura marca el volumen sucio en `$Volume` y se deja limpio al
desmontar con `en_aparato`. La pieza **no reproduce `$LogFile`**: no sabe
rehacer ni deshacer operaciones del diario. Por eso monta **de solo lectura,
diciendo el motivo (`motivo_solo_lectura`), sin tocar nada**, cuando:
- `$Volume` está marcado sucio (se cortó sin desmontar, o Windows lo dejó);
- tiene pendiente una operación de Windows (redimensionar el diario,
  actualizar al montar, reparar identificadores);
- `$LogFile` no está vacío (todo `0xFF`) ni con el área de reinicio más
  nueva marcada limpia;
- `hiberfil.sys` de la raíz empieza con `hibr`/`HIBR` (inicio rápido o
  hibernación de Windows);
- el aparato es de solo lectura, o se pidió solo lectura (en estos dos casos
  no hay motivo que decir).
Versiones distintas de 3 se rechazan con `NoSoportado`.

### Operaciones
- `buscar` sin distinguir mayúsculas (primero el nombre exacto, luego por la
  tabla `$UpCase`); atiende `.` y `..`. Los archivos de sistema (registros 0 a
  23 salvo la raíz) no se ven ni se nombran, y los nombres solo-DOS se
  esconden del listado.
- `leer_directorio`: `.` y `..` primero y después las entradas en el orden del
  índice (el de Windows). Las posiciones son opacas: una posición después de
  `..` y las siguientes son identificadores de un cursor que guarda el último
  nombre entregado (hasta 256 cursores recientes) y sigue «con el primero
  mayor que ese», así que sigue valiendo aunque se creen o borren entradas.
  Una posición que ya no se recuerda es `ArgumentoInvalido`.
- `crear` (archivos y directorios), `crear_simbolico` (punto de reanálisis
  simbólico con su entrada en `$Extend\$Reparse`), `enlazar` (hasta 1023
  nombres; con más de los que caben en el registro base pasan a registros de
  extensión), `desenlazar`, `quitar_directorio`, `renombrar` (entre
  directorios se agrega el nombre nuevo antes de quitar el viejo; reemplaza
  archivos y directorios vacíos), `liberar` (borra de verdad un
  nodo sin nombres; al desmontar se liberan los que queden), `truncar`,
  `leer`, `escribir`, `cambiar_atributos` (tiempos y tamaño; permisos, dueño y
  grupo solo si ya valen lo pedido, si no `NoSoportado`).
- Nombres nuevos: espacio Win32+DOS si ya son un 8.3 válido en mayúsculas, si
  no Win32 si valen en Windows, si no POSIX. No se generan nombres cortos
  DOS. Hasta 255 unidades UTF-16 (`NombreLargo` si pasa). Los bytes de nombre
  son UTF-8; las unidades sueltas (sustitutos mal formados) se conservan.
- Tiempos: creación, modificación, cambio y acceso con resolución de 100 ns.
  El acceso se escribe al leer solo si es más viejo que la última
  modificación o que 24 horas (como `relatime`) y siempre que no se monte con
  `no_actualizar_acceso`.
- Tamaño de directorio: lo que ocupa su `$INDEX_ALLOCATION`. Cantidad de
  enlaces de un directorio: 1 (NTFS no cuenta los subdirectorios; la
  interfaz sugiere 2).
- Escritura de datos: residente mientras cabe en el registro, no residente
  después. Al crecer un `$DATA` sin nombre se reserva de más (un cuarto de lo
  que ya cubre, hasta 1 MiB) para no fragmentar. Escribir lejos del final
  deja un hueco que lee ceros: desde 16 clústeres seguidos el archivo pasa a
  disperso (unidades de 16 clústeres sin asignar). Se respeta el tamaño
  inicializado: lo que está después lee ceros y se pone en ceros de verdad
  antes de escribir más allá.
- Flujos con nombre (`nombre:flujo` en Windows): siempre por las funciones
  propias, el rasgo no los conoce.
- Capacidades: `ENLACES_DUROS`, `ENLACES_SIMBOLICOS`, `TIEMPO_CREACION`,
  `TIEMPO_ACCESO`, `TIEMPOS_FINOS`, `BORRAR_ABIERTOS`, `HUECOS`,
  `RENOMBRAR_ATOMICO`, `PRESERVA_MAYUSCULAS`. No tiene `PERMISOS`, `DUENOS`,
  `MAYUSCULAS` (distingue mayúsculas al conservarlas, no al comparar), ni
  aparatos, tuberías ni enchufes: el montaje de encima pone los permisos y
  dueños que quiera (`atributos` da `0o777` en directorios y enlaces,
  `0o666` en archivos, `0o444` si el atributo de Windows dice solo lectura,
  dueño y grupo 0).
- Enlaces simbólicos: se leen los de reanálisis simbólico y las uniones
  (*junctions*) con el destino de sustitución sin `\??\`, `\` pasa a `/`.
  Al crear, si el destino no empieza con `/` se marca relativo.
- Comprimidos: se leen (cada unidad de 16 clústeres vacía, sin comprimir o
  LZNT1). No se pueden escribir ni cambiar de tamaño (`NoSoportado`); se
  pueden crear enteros con `crear_comprimido`. Cifrados: se reconocen
  (`info_ntfs().cifrado`) y leer o escribir es `NoSoportado`.
- Todo cambio queda escrito en el aparato al volver la operación; la pieza no
  guarda caché ni escribe en diferido (eso es del servicio `archivos`). La
  única excepción: los tamaños y tiempos que NTFS repite en la entrada del
  índice del directorio (`$FILE_NAME`) se actualizan en `vaciar`, `en_aparato`
  y al renombrar, no en cada escritura. `vaciar` hace además `vaciar` del
  aparato como barrera.

### Revisión (`comprobar`, `comprobar.rs`)
Una comprobación parecida a `chkdsk` en solo lectura: mapa de bits de `$MFT`
contra los registros en uso, atributos, clústeres reclamados por dos
atributos o fuera del volumen, `$Bitmap` contra lo reclamado (los marcados que
nadie reclama se cuentan como perdidos), registros de extensión contra la
lista de su base, orden de todos los índices, cada entrada de directorio
contra el `$FILE_NAME` del archivo, y cada nombre contra el índice de su
directorio. Devuelve una `Revision` con los contadores y los problemas, cada
uno con estructura, lugar, esperado y encontrado.

### Formateador (`formatear.rs`)
Escribe: sector de arranque y su copia en el último sector; `$Boot` (8 KiB);
`$MFT` con 64 registros cerca del principio y una zona reservada de un octavo
del volumen para que crezca; `$MFTMirr` a la mitad; `$LogFile` (de 256 KiB a
8 MiB, todo `0xFF`); `$Volume`; `$AttrDef` (los 15 tipos); raíz; `$Bitmap`;
`$BadClus`; `$Secure` con dos descriptores (`0x100` para los archivos de
sistema y `0x101` para la raíz y los archivos nuevos); `$UpCase` generada con
las mayúsculas simples de Unicode; `$Extend` con `$ObjId` y `$Reparse`; los
registros reservados 12 a 15. Usa el mismo código de asignación, registros e
índices que el montaje.

## Lo que no hace
- No reproduce ni repara el diario `$LogFile`, ni repara volúmenes (`comprobar`
  solo informa).
- No genera nombres cortos DOS; no mantiene `$UsnJrnl` ni `$Quota`, ni
  `$ObjId` de archivos que tengan (los lee y los conserva); no interpreta
  `$Secure` ni listas de control de acceso; no descifra EFS; no escribe en
  archivos comprimidos; no soporta NTFS 1.x/2.x ni bloques de índice de otro
  tamaño que potencia de dos de 512 a 65536.
- No encoge la MFT ni los bloques de `$INDEX_ALLOCATION` de un directorio que
  se vacía (se reutilizan; se devuelven al borrar el directorio).
- No es multiproceso: cada operación toma `&mut self`.
- No toca ningún disco por su cuenta: las pruebas de `inicio` usan solo
  `DiscoMemoria`.

## Se toca libremente
- Los cuerpos de las funciones, mientras cumplan esta hoja.
- El tamaño de la reserva por delante al crecer, el umbral de 16 clústeres
  para volver disperso, la cantidad de cursores de directorio, el reparto de
  la zona de la MFT y los tamaños del formateador.
- La política de dónde se asignan los clústeres.

## No tocar sin revisar
- `volumen.rs#Geometria::leer`: cada regla protege a todo lo demás de leer o
  escribir fuera del volumen.
- `registro.rs#quitar_fixups`: la detección de escrituras cortadas.
- `volumen.rs#Volumen::revisar_limpieza`: qué volúmenes se escriben. Hasta
  que haya un `$LogFile` rehecho, todo lo dudoso es solo lectura.
- `guardado.rs#guardar`: el formato en disco de los registros y de la lista
  de atributos; lo lee Windows.
- `arbol.rs#Volumen::indice_quitar`: borrado en el árbol B.

## Dónde tener más cuidado
- **Todo número que viene del disco es hostil.** Las lecturas de enteros
  (`bytes.rs`) devuelven 0 fuera de rango y cada analizador valida largos y
  desplazamientos antes de usarlos; el perfil de release del sistema tiene
  `overflow-checks` y `panic = abort`, así que una suma que se pasa de rango
  abortaría el servicio. La herramienta de imagen corre una prueba de
  robustez (600 imágenes dañadas al azar, montadas y recorridas con y sin
  escritura, con tiempo límite) para eso.
- **Nada se escribe sobre datos dañados.** Toda operación lee y valida la
  estructura antes de cambiarla; ante un daño devuelve `Corrupto` con el
  detalle completo en `detalle_dano()`.
- **Orden de escritura de un archivo nuevo:** primero su registro, después su
  nombre en el índice del directorio; si lo segundo falla, el registro se
  libera. Al renombrar entre directorios se inserta el nombre nuevo antes de
  quitar el viejo.
- **Los nodos huérfanos** (sin nombres, aún abiertos) se guardan en memoria y
  no se liberan hasta `liberar` o hasta `en_aparato`. Un volumen que se corta
  antes los deja como registros en uso sin nombre; `comprobar` los dice y el
  volumen estaba marcado sucio, así que la próxima vez se monta de solo
  lectura.
- **Directorios:** NTFS es un árbol B con claves reales en los nodos
  internos. Al quitar de un nodo interno se cambia por el predecesor de su
  hoja; una hoja que queda vacía se libera y su separador baja y se vuelve a
  insertar. Cualquier cambio a eso debe volver a pasar la prueba de 700
  entradas en desorden y `comprobar`.
- **Registros de la MFT:** el número de secuencia sube al liberar un
  registro; las referencias (`referencia`) llevan secuencia y número.
- **Unidad de VCN de un índice:** el clúster si el bloque de índice es de al
  menos un clúster; si no, 512 bytes.
- **Verificado solo contra sí misma.** Mientras no haya un NTFS hecho por
  Windows (o `ntfs-3g`) para comparar, que la pieza lea lo que escribe no
  prueba que Windows lo lea. Los detalles que más riesgo tienen: el orden de
  atributos y el contenido de `$Secure`, `$AttrDef` y `$Extend`, y los
  índices de vista. Comprobarlo con `chkdsk` queda para cuando exista un
  volumen de Windows.

## Pruebas
Las comprobaciones automáticas están apagadas
([D-038](../decisiones/D-038.md)). Hay tres cosas que corren en cada
`construir.sh`, sin tocar ningún disco:
- **`herramientas/crear-imagen-ntfs`** ([crear-imagen-ntfs](crear-imagen-ntfs.md),
  programa de la computadora con Arch): formatea 8 MiB en memoria con esta pieza,
  crea archivos conocidos (`LEEME.TXT`; un directorio de nombre largo con un
  archivo con `ñ` y `ú`, `lineas.txt` de 2000 líneas y un enlace duro;
  `VACIO.DAT`; `DISPERSO.BIN` de 4 MiB con un hueco; `Muchos` con 400
  archivos; un archivo con un flujo con nombre; un enlace simbólico; dos
  archivos que crecen a la vez; y un archivo con 62 nombres que pasa a
  registros de extensión), lo revisa con `comprobar`, lo desmonta, lo monta
  de nuevo, vuelve a leer todo y escribe `NTFS.IMG`. Después corre tres
  volúmenes de 16 MiB con 2400 operaciones al azar cada uno contra un modelo,
  tres volúmenes de 4 MiB llenados hasta `SinEspacio` y hasta agotar los
  registros, la prueba de robustez y la sección de pruebas de `inicio` (el mismo archivo
  `usuario/inicio/src/pruebas/ntfs.rs`, con un `biblioteca` y un `informe`
  mínimos en `herramientas/crear-imagen-ntfs`). Si algo falla, la
  construcción se detiene con el detalle.
- **La sección «sistema de archivos NTFS» de [inicio](inicio.md)**, en la
  máquina real de César con `NTFS.IMG` del paquete de arranque copiada a
  memoria propia: montar la imagen; revisar; leer lo conocido; listar (de
  golpe y pidiendo 1, 7 o 64 entradas por llamada, mismo resultado); buscar
  sin distinguir mayúsculas y con Unicode; atributos, tiempos, enlaces y
  disperso; flujos (crecer, truncar, crear, borrar); crear, crecer a 300 KB,
  truncar, hueco, renombrar con otras mayúsculas, mover, reemplazar, huérfanos,
  enlaces duros, directorios, nombres de 255 y 256 unidades; desmontar, montar
  de nuevo y revisar; 700 entradas en desorden (crear, quitar la mitad,
  renombrar y mover, quitar todo); montaje de solo lectura (el disco queda
  byte por byte igual); formatear cuatro geometrías (clúster de 512 a 16384,
  registro de 1024 y 4096), cargar, remontar, verificar y borrar todo (los
  clústeres libres vuelven, salvo lo que creció la MFT); un archivo
  comprimido de cinco unidades y LZNT1 a mano; y los volúmenes sucio,
  hibernado, sin firma, de tamaño imposible y con el registro de la raíz roto
  (motivo o detalle completo, y el disco sin cambios).
- **Lo que no tiene prueba:** puntos de reanálisis de unión (se leen con el
  mismo código que los simbólicos), archivos cifrados, `$LogFile` con
  operaciones pendientes de Windows, y cualquier volumen hecho por Windows.
