---
id: ntfs
tipo: declaracion
capa: pieza
codigo: usuario/ntfs
depende_de: [comun]
decisiones: [D-011, D-012, D-021, D-029, D-030, D-031, D-035, D-038, D-045]
errores: [E-070, E-071, E-072, E-077, E-115, E-116, E-137]
zonas_protegidas:
  - ruta: usuario/ntfs/src/volumen.rs#Geometria::leer
    huella: ""
    motivo: "Decide si un aparato es NTFS y valida cada número del sector de arranque (sector, clúster, total, LCN de $MFT y $MFTMirr, tamaños de registro y de bloque de índice) antes de leer nada más. Aflojar una regla deja que una cuenta mal hecha lea o escriba fuera del volumen."
  - ruta: usuario/ntfs/src/registro.rs#quitar_fixups
    huella: ""
    motivo: "Comprueba y quita las marcas de actualización de cada sector de un registro de la MFT o de un bloque de índice. Es lo que descubre una escritura cortada a medias; si acepta de más, la pieza lee como buena una estructura rota."
  - ruta: usuario/ntfs/src/volumen.rs#Volumen::preparar
    huella: ""
    motivo: "Decide si se puede escribir y en qué orden: banderas pendientes de Windows e hibernación (solo lectura sin tocar), reproducción del diario $LogFile sobre una simulación, revisión del volumen sucio o reproducido, y solo entonces confirmación en el aparato y diario vacío. Si deja pasar un volumen que Windows dejó a medias o confirma antes de revisar, escribir encima lo daña."
  - ruta: usuario/ntfs/src/diario.rs#Volumen::reproducir_diario
    huella: ""
    motivo: "Rehace y deshace las operaciones del diario $LogFile de un apagado brusco. Cualquier operación que aplique mal escribe estructuras del volumen (registros de la MFT, índices, mapas de bits); por eso corre sobre una simulación y se revisa antes de confirmar, y ante cualquier duda cancela. Nunca se probó con un diario hecho por Windows."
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
  `cambiar_atributos_windows()` (solo lectura, oculto, sistema, archivo),
  `crear_comprimido()`, `nombres_ntfs()` (todos los `$FILE_NAME` de un nodo
  con su espacio de nombres, los cortos incluidos), `nombres_cortos()` y
  `fijar_nombres_cortos()` (si se generan nombres DOS al crear),
  `diario_pendiente()`, `tam_diario()` y `escribir_diario()` (esta última
  solo para quien fabrica un volumen apagado a medias, como las pruebas de
  `inicio`).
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

### Montaje, diario y volúmenes que no se escriben
Montar con escritura marca el volumen sucio en `$Volume` y se deja limpio al
desmontar con `en_aparato`. El montaje (`Volumen::preparar`) sigue este orden:
1. **Pendientes de Windows e hibernación:** si `$Volume` tiene alguna bandera
   fuera de «sucio» y «modificado por chkdsk» (redimensionar el diario,
   actualizar al montar, reparar identificadores), o `hiberfil.sys` de la raíz
   empieza con `hibr`/`HIBR` (inicio rápido o hibernación), el volumen se monta
   **de solo lectura, diciendo el motivo (`motivo_solo_lectura`), sin tocar
   nada**.
2. **Diario `$LogFile`:** se leen sus páginas de reinicio. Vacío (todo `0xFF`,
   o `CHKD`) o marcado limpio: nada que hacer. Ilegible: solo lectura con el
   porqué. Con trabajo sin confirmar: se reproduce **sobre una simulación del
   aparato** (`diario.rs`: análisis, rehacer, deshacer; el algoritmo y el
   formato están en [I-035](../investigacion/externa/I-035.md)). Si algo no se
   entiende (operación desconocida o de reparación de sector, tabla repartida
   en varios registros, estructura rota) se descarta la simulación, el volumen
   queda de solo lectura con el detalle completo y el aparato sin tocar.
3. **Revisión:** un volumen que quedó sucio o cuyo diario se acaba de
   reproducir se revisa con `comprobar` antes de escribirle; si encuentra
   problemas, se descarta lo reproducido y queda de solo lectura con el primero
   de los problemas.
4. **Confirmación:** lo reproducido se escribe en el aparato, se lleva al
   medio, `$LogFile` se deja todo `0xFF` y se lleva al medio otra vez (si se
   corta en medio, el siguiente montaje lo rehace). Después se marca sucio.
En un montaje pedido de solo lectura con diario sucio, la simulación se queda
como vista permanente (se ve el volumen ya reproducido) y nunca se escribe.
Versiones distintas de 3 se rechazan con `NoSoportado`. Si el aparato es de
solo lectura o se pidió solo lectura no hay motivo que decir.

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
- Nombres nuevos: si el volumen usa nombres cortos (`cortos.rs`; se decide al
  montar: hay algún nombre DOS en la raíz o la raíz no tiene archivos; si la
  raíz no se puede leer no se generan y el montaje sigue: el daño lo dice
  quien toque la raíz y el montaje con escritura la lee antes de aceptar
  escribir, [E-116](../errores/E-116.md); se
  cambia con `fijar_nombres_cortos`), un 8.3 en mayúsculas lleva un solo
  nombre Win32+DOS; un 8.3 con minúsculas, el largo (Win32) y el mismo en
  mayúsculas (DOS); cualquier otro nombre válido en Windows, el largo (Win32)
  y un alias `BASE~N.EXT` (DOS) que no choca con nada del directorio. Los
  nombres POSIX (válidos en Linux, no en Windows) no llevan alias. Sin nombres
  cortos, Win32+DOS si ya es un 8.3 en mayúsculas, Win32 si vale en Windows,
  POSIX si no. Crear, enlazar (cada nombre su alias), renombrar y borrar los
  mantienen en el mismo paso; buscar por el alias da el archivo, el listado no
  lo muestra, no cuenta como enlace y no se puede crear ni renombrar sobre el
  alias de otro. Hasta 255 unidades UTF-16 (`NombreLargo` si pasa). Los bytes
  de nombre son UTF-8; las unidades sueltas (sustitutos mal formados) se
  conservan.
- Tiempos: creación, modificación, cambio y acceso con resolución de 100 ns.
  El acceso se escribe al leer solo si es más viejo que la última
  modificación o que 24 horas (como `relatime`) y siempre que no se monte con
  `no_actualizar_acceso`.
- Tamaño de directorio: lo que ocupa su `$INDEX_ALLOCATION`. Cantidad de
  enlaces de un directorio: NTFS no la guarda; la pieza da lo que pide la
  interfaz (`comun::archivos`): 2 más uno por cada subdirectorio (se cuentan
  las entradas de directorio de su `$I30`, sin las de nombre corto ni las del
  sistema, como `$Extend`, que tampoco salen al leerlo, [E-137](../errores/E-137.md)).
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
- Comprimidos (`comprimidos.rs`): se leen (cada unidad de 16 clústeres vacía,
  sin comprimir o LZNT1), se escriben, crecen y se truncan. Cada unidad que se
  toca se descomprime, se cambia, se comprime otra vez (sin asignar si queda
  toda en ceros, comprimida si gana un clúster, entera si no) y se reparte;
  los clústeres viejos se devuelven. Truncar a cero lo deja residente y sin la
  marca de compresión. También se pueden crear enteros con
  `crear_comprimido`. Cifrados: se reconocen (`info_ntfs().cifrado`) y leer o
  escribir es `NoSoportado`.
- Todo cambio queda escrito en el aparato al volver la operación; la pieza no
  guarda caché de datos ni escribe en diferido (eso es del servicio
  `archivos`). Desde el 2026-12-23 (escrito, sin probar en la máquina real)
  los registros de la MFT y los bloques de índice se traen en tramos de 32 KiB
  (`Dev::adelantar`), que toda escritura por `Dev` invalida, y los clústeres
  libres se cuentan leyendo `$Bitmap` de a 128 KiB: una escritura al aparato
  que no pase por `Dev` dejaría ese tramo viejo. La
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
- No repara volúmenes (`comprobar` solo informa). El diario se reproduce pero
  no se reescribe: queda vacío y el sistema que lo monte después crea uno
  nuevo. No reproduce la reparación de sector defectuoso, las operaciones 0x23
  y 0x24 ni tablas de reinicio repartidas en varios registros (en esos casos el
  volumen queda de solo lectura).
- La cola `~n` cuenta dentro de los 8 caracteres: con una cifra quedan 6 de la
  base (`PARECI~9`) y con dos, 5 (`PAREC~30`) ([E-115](../errores/E-115.md)).
- Los nombres cortos siguen un esquema simple (`~1`, `~2`, … sin pasar a un
  código distinto después de cuatro colisiones como Windows); no mantiene
  `$UsnJrnl` ni `$Quota`, ni `$ObjId` de archivos que tengan (los lee y los
  conserva); no interpreta `$Secure` ni listas de control de acceso; no
  descifra EFS; no soporta NTFS 1.x/2.x ni bloques de índice de otro tamaño
  que potencia de dos de 512 a 65536.
- No encoge la MFT ni los bloques de `$INDEX_ALLOCATION` de un directorio que
  se vacía (se reutilizan; se devuelven al borrar el directorio).
- No es multiproceso: cada operación toma `&mut self`.
- No toca ningún disco por su cuenta: las pruebas de `inicio` usan solo
  `DiscoMemoria`.

## Se toca libremente
- Los cuerpos de las funciones, mientras cumplan esta hoja.
- El tamaño del tramo que se trae por adelantado.
- El tamaño de la reserva por delante al crecer, el umbral de 16 clústeres
  para volver disperso, la cantidad de cursores de directorio, el reparto de
  la zona de la MFT y los tamaños del formateador.
- La política de dónde se asignan los clústeres.

## No tocar sin revisar
- `volumen.rs#Geometria::leer`: cada regla protege a todo lo demás de leer o
  escribir fuera del volumen.
- `registro.rs#quitar_fixups`: la detección de escrituras cortadas.
- `volumen.rs#Volumen::preparar`: qué volúmenes se escriben y en qué orden se
  reproduce, revisa y confirma. Todo lo dudoso es solo lectura.
- `diario.rs#Volumen::reproducir_diario`: la reproducción del diario. Corre
  sobre una simulación del aparato (`Dev::iniciar_simulacion`); nada debe
  escribir al aparato real antes de que `preparar` confirme.
- `guardado.rs#guardar`: el formato en disco de los registros y de la lista
  de atributos; lo lee Windows.
- `arbol.rs#Volumen::indice_quitar`: borrado en el árbol B.

## Dónde tener más cuidado
- **Todo número que viene del disco es hostil.** Las lecturas de enteros
  (`bytes.rs`) devuelven 0 fuera de rango y cada analizador valida largos y
  desplazamientos antes de usarlos; el perfil de release del sistema tiene
  `overflow-checks` y `panic = abort`, así que una suma que se pasa de rango
  abortaría el servicio. Esto vale también para el diario: todo lo que lee de
  `$LogFile` se valida antes de usarse. La sección de `inicio` tiene pruebas
  con volúmenes dañados; la prueba de robustez con imágenes dañadas al azar se
  quitó de la construcción por orden de César y falta volver a hacerla donde
  sí se pueden correr pruebas.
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
  volumen estaba marcado sucio, así que la próxima vez se revisa antes de
  escribirle y, si `comprobar` ve ese registro, queda de solo lectura.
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
- **Escrito pero no ejecutado por quien lo escribió.** La reproducción del
  diario, los nombres cortos y la escritura en comprimidos se compilaron en
  `construir.sh` pero ninguna prueba se corrió al escribirlos (César prohibió
  correr pruebas); solo las comprobará la sección de `inicio` en su máquina.
  La reproducción del diario además nunca se ha visto con un diario hecho por
  Windows (ver «Sin verificar» en [I-035](../investigacion/externa/I-035.md)).
- **El montaje no depende de la salud de la raíz para decidir nada propio**
  (nombres cortos): lo que un montaje de solo lectura no pidió todavía no hace
  fallar el montaje ([E-116](../errores/E-116.md)).
- **Pareja de nombres:** el largo y su corto se guardan seguidos (el largo
  primero); al quitar o renombrar un nombre, la pareja se busca con el
  siguiente si el nombre es el largo y con el anterior si es el corto. Un
  volumen escrito por otro sistema con los nombres de otra manera puede dejar
  un alias sin quitar (`comprobar` lo dice).

## Pruebas
Las comprobaciones automáticas están apagadas
([D-038](../decisiones/D-038.md)) y César prohibió correr pruebas al construir.
Lo único que corre en `construir.sh` es
[crear-imagen-ntfs](crear-imagen-ntfs.md), que **solo genera `NTFS.IMG`**
(formatea 8 MiB en memoria con esta pieza, crea archivos conocidos y escribe
los bytes) y no comprueba nada más. Todas las pruebas están en la sección
«sistema de archivos NTFS» de [inicio](inicio.md), que corre en la máquina
real de César con `NTFS.IMG` del paquete de arranque copiada a memoria propia
y con discos en memoria que la propia prueba formatea (nunca un disco): montar
la imagen; revisar; leer lo conocido; listar (de golpe y pidiendo 1, 7 o 64
entradas por llamada, mismo resultado); buscar sin distinguir mayúsculas y con
Unicode; atributos, tiempos, enlaces y disperso; flujos (crecer, truncar,
crear, borrar); crear, crecer a 300 KB, truncar, hueco, renombrar con otras
mayúsculas, mover, reemplazar, huérfanos, enlaces duros, directorios, nombres
de 255 y 256 unidades; desmontar, montar de nuevo y revisar; 700 entradas en
desorden; montaje de solo lectura (el disco queda byte por byte igual);
formatear cuatro geometrías, cargar, remontar, verificar y borrar todo;
archivos comprimidos (LZNT1 a mano, un archivo de cinco unidades, y escribir
dentro de una unidad, cruzando dos, sobre una de ceros, dejar una unidad en
ceros, crecer, escribir lejos, truncar a la mitad de una unidad, a una frontera
y a casi nada, vaciar y volver a escribir, todo contra un modelo en memoria y
remontando); nombres cortos DOS y enlaces de directorios; el diario `$LogFile`
(un diario de apagado brusco armado a mano con una transacción confirmada y
otra sin confirmar, en solo lectura y con escritura; una operación
desconocida y las páginas de reinicio rotas dejan solo lectura con el motivo
y el disco sin cambios); y los volúmenes sucios (sanos, dañados), hibernados,
sin firma, de tamaño imposible y con el registro de la raíz roto.

**Lo que no tiene prueba:** la reproducción de operaciones sobre índices,
mapas de bits y datos no residentes (la prueba solo usa valores residentes de
la MFT), puntos de reanálisis de unión, archivos cifrados, la prueba de
robustez con imágenes dañadas y con el volumen lleno (se quitaron de la
construcción), y cualquier volumen hecho por Windows.
