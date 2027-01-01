---
id: archivos
tipo: declaracion
capa: pieza
codigo: usuario/archivos
depende_de: [comun, biblioteca, archivos-cliente, fat, ext4, btrfs, ntfs, udf, iso9660, usb, disco, archivos-remotos]
decisiones: [D-011, D-012, D-017, D-021, D-029, D-030, D-031, D-035, D-045, D-058, D-059]
errores: [E-081, E-076, E-077, E-118, E-100, E-135, E-243, E-244, E-265, E-271, E-274, E-276, E-279, E-283, E-289, E-293, E-306, E-311, E-474, E-481, E-487]
zonas_protegidas:
  - ruta: usuario/archivos/src/nombres.rs#caminar
    huella: ""
    motivo: "La resolución de rutas: pide permiso de buscar en cada directorio recorrido, sigue enlaces simbólicos con su límite y cruza los puntos de montaje en los dos sentidos. Es por donde pasa toda operación con un nombre; una regla de permisos omitida aquí deja a una credencial ver o tocar lo que no es suyo, y un error en el cruce de montajes deja salir de un espacio de nombres o apuntar al volumen equivocado."
  - ruta: usuario/archivos/src/montajes.rs#op_crear_conexion
    huella: ""
    motivo: "Decide qué credencial puede tener una conexión nueva: solo una conexión con todos los permisos elige credencial ajena, una delegada nunca da todos los permisos ni delega, y las demás solo copian la propia; lo que sale de una limitada a un árbol hereda el límite. Aflojarla deja que un usuario común se haga pasar por otro o por el dueño de la máquina."
  - ruta: usuario/archivos/src/montajes.rs#op_revocar
    huella: ""
    motivo: "Decide quién puede revocar una conexión (solo quien la creó o un ascendiente, nunca ella misma ni una hermana) y qué queda cerrado al revocar (archivos abiertos, mapeos y el espacio de nombres, además de las conexiones creadas desde ella). Aflojarla deja que una conexión común anule la de otro usuario; dejar de cerrar algo deja a una conexión revocada con acceso a lo que ya tenía abierto (E-081)."
  - ruta: usuario/archivos/src/servicio.rs#vaciar_volumen_completo
    huella: ""
    motivo: "Lleva al medio todo lo sucio de un volumen (páginas y bloques) y pide la barrera al aparato; es lo que hacen desmontar, suspender y `VACIAR`. Si algo se suelta antes de haberse escrito, se pierde un dato que el programa creyó guardado."
  - ruta: usuario/archivos/src/bloques.rs#vaciar
    huella: ""
    motivo: "La barrera de la caché de bloques: escribe todo lo sucio al aparato y solo entonces pide `vaciar` al aparato; también el orden en que los bloques salen. El formato solo supone orden en las barreras (`vaciar`); un orden distinto puede dejar un volumen incoherente tras un corte de energía."
  - ruta: usuario/archivos/src/mapeos.rs#atender_paginador
    huella: ""
    motivo: "Atiende los paquetes del paginador de los archivos mapeados. El servicio nunca debe leer ni escribir (`Memoria::leer`/`escribir`) una página no presente de un objeto que él mismo pagina: se bloquea esperando un paquete que solo él atiende. Solo lee páginas que el núcleo acaba de decir que están sucias."
---

# archivos

El servicio de **archivos** de Nuvarok (`usuario/archivos`, crate `archivos`,
programa `archivos.elf` del paquete de arranque), escrito el 2026-12-20. Es
una de las piezas de modo usuario que van encima de la base
([D-030](../decisiones/D-030.md), [D-029](../decisiones/D-029.md)): el núcleo
solo reparte procesador, memoria y aparatos; el árbol de nombres, los
montajes, los permisos de archivos y las cachés viven aquí. Lo aprendido de
cómo lo hacen los grandes está en
[I-036](../investigacion/externa/I-036.md): se toman principios generales, sin
copiar código de nadie ([D-011](../decisiones/D-011.md),
[D-045](../decisiones/D-045.md)), y nada propio de Linux entra a la base ni a
las piezas generales ([D-021](../decisiones/D-021.md),
[D-031](../decisiones/D-031.md)).

Habla con cada formato de volumen solo por la interfaz
`comun::archivos::SistemaArchivos` (por número de nodo; ver
[comun](comun.md)) y no sabe cuál hay debajo. Se saben montar [fat](fat.md)
(FAT12, FAT16 y FAT32), [ext4](ext4.md), [btrfs](btrfs.md), [ntfs](ntfs.md) y
el sistema de archivos en memoria propio (ver «Formatos»).

## Qué hace y qué promete

Código en Rust `#![no_std]` con `alloc`, una biblioteca (`archivos`) con el
cliente y el servicio, y un programa (`src/main.rs`) que corre
`archivos::servir`. **No agrega llamadas al núcleo, recursos ni vectores
nuevos**: usa canales, memoria compartida, el paginador de usuario
([memoria](memoria.md)), el grupo (para la presión de memoria) y los eventos
de energía ([biblioteca](biblioteca.md)). **No monta nada por
su cuenta**: los volúmenes se montan desde objetos de memoria o desde un tramo
de un disco, de [usb](usb.md) o de [disco](disco.md), cuyo canal entrega quien
monta; quien integre otro aparato usa `Servicio::montar_aparato`. `discos.rs`
da la forma común de los discos de los dos servicios (`Discos`, `Disco`,
`Bloques`): la usan también `ancla` y `sistema`. `InfoMontaje::disco` dice
sobre qué tramo está cada montaje.

### Arranque (`manejador.rs`, `main.rs`)
`archivos::servir(canal, grupo) -> i64` no vuelve mientras el servicio viva.
`archivos::servir_con(canal, grupo, formatos, preparar)` deja elegir el
registro de formatos y preparar el servicio (por ejemplo, montar un aparato)
antes de atender. El programa recibe en su mensaje inicial:
- con nombre `archivos` (`papel::CANAL`): la primera conexión, que es la **del
  dueño de la máquina** (credencial con todos los permisos); si falta,
  escribe qué faltó y termina con `-(NoEncontrado)`;
- el recurso de energía (`biblioteca::energia::NOMBRE_ENTREGA`), opcional: sin
  él no lleva nada al medio al suspender y lo dice;
- el grupo raíz (`papel::GRUPO_RAIZ`), opcional: sin él no atiende la presión
  de memoria y lo dice.
La raíz del espacio de nombres principal es un sistema en memoria propio.

### Un solo hilo y una cola
Todo el estado cambia en **un solo hilo**: un puerto recibe lo que llega por
todas las conexiones, los eventos de energía, la señal de presión del grupo,
los paquetes del paginador y los avisos de los otros hilos. Una
petición se atiende entera antes de empezar la siguiente, así que ni los
volúmenes ni las cachés llevan candados; si le falta algo del aparato se aplaza y se repite entera, y un `VACIAR`
se contesta después (ver «Escritura diferida»). El hilo `archivos-diferido` solo mira
el instante en que vence lo sucio más viejo (que el principal le publica) y
encola un paquete de usuario cuando llega; nunca toca el estado. Cada montaje
de `DISCO` que se puede escribir tiene además un hilo `archivos-escritor`
(`escritor.rs`, 2026-12-23) con su propia conexión con el disco: recibe
copias de los bloques, los escribe en orden y avisa; y, si el formato es `repetible`, un hilo `archivos-lector`
(`lector.rs`) con la suya: trae lo que se le encarga y avisa. Ninguno toca el estado.

### Árbol de nombres (`nombres.rs`)
- **Espacios de nombres** independientes: el principal (permanente) y los que
  piden las conexiones. Cada uno tiene su raíz, sus montajes y su tabla de
  nodos abiertos.
- **Rutas** con `/` repetidas, `.` y `..` (en la raíz del espacio, `..` es la
  raíz; en la raíz de un montaje, sube al directorio donde está montado),
  relativas a un directorio abierto o a la raíz, y barra final que obliga a
  directorio. Se pide **buscar** (ejecutar) en cada directorio recorrido.
- **Enlaces simbólicos** seguidos en cualquier componente, relativos o
  absolutos, con un límite de 40 en total por ruta (`DemasiadosSimbolicos`);
  el último componente se sigue o no según la operación (`NO_SEGUIR`).
- **Cruce de montajes** al buscar cada nombre y para atrás con `..`; los
  montajes apilados se resuelven por el último.
- **Nodos abiertos con cuenta**: cada apertura suma una referencia al nodo
  (`abrir_nodo`/`cerrar_nodo`). Quitar el último nombre de un nodo abierto lo
  deja huérfano (el nodo sigue vivo hasta el último cierre y entonces el árbol
  llama `liberar`); si el formato no tiene `BORRAR_ABIERTOS` (FAT), el
  desenlace da `Ocupado`.

### Montajes (`montajes.rs`)
`MONTAR` (la respuesta trae en `a` el número de montaje y en el cuerpo un
`ResultadoMontaje`: si quedó de solo lectura, por qué —el texto completo del
formato— y los avisos del formato al montar; `Cliente::montar_memoria_explicado`
lo entrega) toma el punto, el formato (vacío = lo reconoce el servicio con
`reconocer` de cada formato) y las opciones (solo lectura, sin tiempo de
acceso, tamaño de bloque, dueño, grupo y permisos de lo que el formato no
guarda). Orígenes:
- **Memoria**: la imagen de un volumen en un objeto de memoria adjunto. Si el
  objeto no tiene el derecho de escribir (los archivos del paquete de
  arranque), el montaje es de solo lectura; para escribir se copia a una
  memoria propia.
- **Disco** (`DISCO`, 2026-12-22): un tramo de un disco USB o interno
  (`Cliente::montar_disco`: canal con `usb` o con `disco`, origen, tamaño de
  bloque, primer bloque y cantidad). El servicio pide por ese canal **su propia
  conexión**, comprueba que el disco esté listo y que el tramo quepa, y lo monta
  con su caché como cualquier aparato (`tramo.rs`); su identidad es el
  disco y el primer bloque, así que lo mismo no se monta dos veces. Un fallo
  del aparato se escribe en el diario del servicio con todo su detalle. Como
  todo montaje, solo lo puede pedir una conexión con todos los permisos.
- **Disco óptico** (2026-12-27): también por `DISCO`, sin salir en la lista de discos que
  usan los instaladores (`Discos::opticas`). Con `OpcionesMontar::sesion`, desde la
  última sesión. Si lo sacan, el tramo se da por perdido y todo contesta con error. Un
  disco dañado detiene al servicio mientras la unidad reintenta: estos formatos no tienen
  hilo lector.
- **Temporal**: un sistema en memoria nuevo, con un tope de bytes (0 = sin
  tope) y los permisos de su raíz.
- **Enlazado**: un directorio del árbol visto en otro punto, opcionalmente de
  solo lectura; comparte volumen y cachés con el original.
**El mismo volumen no se monta dos veces** (`Ocupado`, con el texto de dónde
está montado): se reconoce por el mismo aparato (`AparatoBloques::identidad`,
que da el servicio `disco`) o por el identificador del volumen que da
`info_volumen` (con formato y tamaño); este se lee montando el aparato de solo
lectura —sin escribir nada— y solo si hay otro volumen del mismo formato montado.
Para ver un volumen en otro punto, el montaje enlazado.
`DESMONTAR` (por punto o por número) exige permiso total; con algo abierto o
con otro montaje encima o dentro da `Ocupado` con el texto de qué lo ocupa;
con `DIFERIDO` suelta el montaje del árbol enseguida y lo termina al cerrarse
lo último (`DESMONTANDO` en `MONTAJES`). Antes de soltar el volumen se lleva
todo lo sucio al medio y se pide la barrera; si falla, el montaje sigue y no se
pierde nada. Un montaje de solo lectura (de la opción o del enlazado) da
`SoloLectura` a lo que cambia algo. `MONTAJES` lista los del espacio de nombres
de la conexión (número, padre, volumen, banderas, abiertos, hijos, formato,
punto y origen).
- `origen::REMOTO` monta un sistema que atiende otro proceso
  ([archivos-remotos](archivos-remotos.md)).

### Permisos y conexiones
- Cada conexión lleva su **`Credencial`** (de `comun::archivos`); el servicio
  usa la de la conexión, nunca una que diga la petición. Aplica las reglas de
  `comun::archivos` (`permite`, `comprobar_quitar_entrada`, `puede_crear_entrada`,
  `propiedad_de_nodo_nuevo`, `comprobar_cambios`…) antes de cada operación: el
  formato no comprueba nada. Lo que niegan los bits es `SinPermiso`; lo reservado
  al dueño o a quien tiene todos los permisos, `NoPermitido`
  ([E-311](../errores/E-311.md)).
- Los formatos sin dueños ni permisos (FAT) muestran los de las opciones del
  montaje (por omisión dueño 0, grupo 0, archivos `0o644`, directorios
  `0o755`); lo que no pueden guardar se rechaza con `NoSoportado`.
- `CREAR_CONEXION` devuelve una conexión nueva por un canal nuevo: con
  todos los permisos se puede elegir **cualquier credencial** y la opción
  `DELEGAR`; una conexión **delegada** solo da credenciales sin todos los
  permisos y sin delegar (es la que usará el servicio de usuarios para dar una
  conexión a cada sesión); cualquier otra solo copia **su propia** credencial,
  sin delegar. Opciones de espacio: el mismo, una **copia** (los mismos
  montajes, que después evolucionan por separado; los volúmenes son los mismos, así que
  lo que se crea en ellos se ve desde los dos, [E-135](../errores/E-135.md)) o uno **nuevo** (solo una
  raíz en memoria cuyo dueño es el usuario de la credencial). Los espacios
  que no son el principal desaparecen, con sus montajes, al cerrarse su última
  conexión. La respuesta de `CREAR_CONEXION` trae en `a` la **clave** de la
  conexión nueva (el cliente la guarda: `Cliente::clave()`).
- **Conexión limitada** (`conexion::LIMITADA`, `Cliente::crear_limitada`,
  [D-058](../decisiones/D-058.md)): una credencial vale solo dentro de un árbol y otra, sin todos los
  permisos, en lo demás. Solo la da una conexión con todos los permisos en todas
  partes. Tiene su copia del espacio de nombres con ese directorio enlazado sobre
  sí mismo: lo que se ve por ese montaje es la zona (`Ctx::para` da la credencial
  que toca), y lo montado más adentro queda fuera. Lo que se cree desde ella puede
  tener cualquier credencial, con el mismo límite y en su mismo espacio. No monta,
  no desmonta ni configura, y enlazar o renombrar entre dentro y fuera es
  `CruceDeVolumenes`.
- `ENLAZAR` pide ser dueño del nodo, o poder leerlo y escribirlo si es un archivo
  sin `FIJAR_USUARIO` ni `FIJAR_GRUPO` (`puede_enlazar`).
- Rechazar un segundo montaje del mismo volumen obliga a quien monta y desmonta
  (las pruebas, por ejemplo) a no dejar montado nada al fallar: una imagen que
  quedó montada hace que otra con el mismo identificador salga «ocupado»
  ([E-118](../errores/E-118.md)).
- `REVOCAR` ([E-081](../errores/E-081.md)) retira una conexión que se creó con
  `CREAR_CONEXION`: la pide quien la creó o un ascendiente suyo (quien creó a
  quien la creó, y así hasta la primera), con la clave que dio `CREAR_CONEXION`;
  una conexión no se revoca a sí misma ni a una hermana, y una descendiente no
  revoca a su ascendiente (`SinPermiso`); una clave que no existe es
  `NoExiste`, y la clave 0 (una conexión que el cliente no creó con
  `crear_conexion`) es `ArgumentoInvalido`. Revocar alcanza a la conexión y a
  **todas las que se crearon desde ella**: desde ese momento *toda* operación
  por ellas (también preguntar la credencial o las estadísticas) responde
  `ErrorArchivos::Revocada`, con el texto completo («abrir: conexión revocada
  por quien la creó…»); sus archivos abiertos y mapeos se cierran y se suelta
  su espacio de nombres (si era el último que lo usaba, desaparece con sus
  montajes). La conexión revocada se queda en el servicio, para contestar con
  claridad, hasta que su cliente cierre el canal; revocar de nuevo no hace
  nada (devuelve 0). De una ya cerrada se recuerda quién la creó mientras quede
  abierta alguna que venga de ella: revocarla revoca a esas, y si no queda
  ninguna devuelve 0 ([E-274](../errores/E-274.md)). La respuesta trae en `a` cuántas conexiones quedaron
  revocadas. El núcleo no interviene: el servicio simplemente deja de obedecer
  a esa conexión.
- Montar, desmontar y `CONFIGURAR` piden todos los permisos.

### Caché de páginas (`paginas.rs`)
Páginas de 4096 bytes por (volumen, nodo, número). Una lectura que cae en
páginas presentes no va al formato. **Lectura anticipada**: con lecturas en
secuencia la ventana crece (se duplica hasta `anticipacion_maxima`, 128 páginas
por omisión, sin pasar de un cuarto de la caché) y con un
salto vuelve a empezar, sin anticipar nada. Lo que se anticipa solo se anota: el
servicio contesta primero y lo trae después, hasta 32 páginas entre tanda y tanda
de peticiones; si falla, nadie lo nota hasta que alguien pida esas páginas. Las escrituras marcan páginas
sucias con su instante; `truncar` suelta las páginas más allá del nuevo final.
`desalojar_exceso` suelta las limpias menos usadas cuando se pasa
`maximo_paginas` (262 144, 1 GiB, por omisión); lo sucio nunca se suelta sin haberse escrito.
Los datos de las dos cachés están en marcos de objetos de memoria propios
(`marcos.rs`), porque el asignador del programa no devuelve al núcleo lo que se
libera; con presión de memoria, los marcos libres sí se le devuelven.

### Caché de bloques (`bloques.rs`)
Cada volumen monta su formato sobre una `CacheBloques` que implementa el
aparato de bloques ([comun](comun.md)): lecturas con acierto sin ir al
aparato, escrituras diferidas y **`vaciar` como barrera** (todo lo sucio menos lo
que va sin prisa, y solo entonces el `vaciar` del aparato). Lo de `escribir_despues`
va sin prisa: ya está en el diario del formato y sale solo cuando el aparato lleva 3 s sin que nadie lo use
(y al menos 15 s después de su plazo), cuando el formato avisa que pronto lo necesitará (`asentar_pronto`) o con
`asentar` ([E-276](../errores/E-276.md)). Todo lo sucio sale por tandas ordenadas y
juntando los bloques contiguos; al faltar lugar sale una tanda, nunca uno suelto
([E-271](../errores/E-271.md)). Un `AparatoMemoria` hace de aparato
sobre un objeto de memoria. Hay un tope por volumen (`maximo_bloques_bytes`, 256 MiB
por omisión), y de lo sucio 64 MiB o la mitad de la caché. Los bloques se guardan en
cuadros de una página; lo leído una sola vez sale antes que lo que se volvió a pedir,
para que los datos de los archivos no echen a los metadatos.

**Escribir sin detenerse** (`escritor.rs`, 2026-12-23, [E-306](../errores/E-306.md)): en un montaje de `DISCO` nada se
escribe en el hilo del servicio. Cada tanda es un **envío** numerado a la cola del escritor, con una copia de los bloques,
que quedan «en vuelo»: siguen en la caché, no se pueden soltar, y lo que se reescriba entre tanto vuelve a quedar sucio y va
en un envío posterior. El escritor los lleva en orden.
- **La barrera de un formato no espera**: es un envío que acaba vaciando el aparato. El orden de la cola es lo que deja
  consistente al volumen tras un corte de luz. Que algo ya está en el medio se pregunta con `marca` y `llego`, o se espera con
  `esperar`. Vale para volúmenes de un solo aparato: entre dos colas no hay orden.
- **Lo que va sin prisa** se deja a medias si llega otro envío, si el servicio está detenido o si alguien lee, y lo que
  faltó vuelve a quedar sucio. `asentar` lo vuelve firme (`afirmar`) antes de contarlo como suyo. Con `asentar_pronto` ya no
  cede ante las lecturas.
- **Turnos**: tras cada escritura, quien esté leyendo tiene un turno igual de largo.
- **Fallos**: tres intentos; después la cola se detiene ahí sin saltarse nada y se reintenta cada 5 s. La barrera siguiente
  lo intenta esperando y, si sigue, el formato recibe el error.
- Con más de 8 MiB en la cola lo de fondo espera; con más de 64 MiB se detiene el servicio hasta que baje a la mitad.

**Leer sin detenerse** (`lector.rs`, 2026-12-23, E-306): con lector, `esperar_lecturas(false)` hace que lo que no está en la
caché dé `ErrorBloques::Pendiente`. `pedir_falta` lo encarga y `recoger_lecturas` dice qué llegó; lo que se escribió mientras
tanto no se pisa con lo leído. En un disco normal lo tienen los formatos con `Formato::lector` (ext4, udf e iso9660);
FAT, NTFS y Btrfs siguen leyendo ahí como antes.

**Discos ópticos** (2026-12-27, escrito, sin compilar ni probar): montar, reconocer y leer uno va por su propio lector,
también el montaje mismo, que se repite hasta que está todo lo que necesita. Un sector que falló se recuerda 10 s
(`MALO_NS`) y contesta el error sin volver a pedirlo; si la operación se topa con otro, el plazo se alarga hasta diez
minutos (`alargar_malos`): con dos sectores malos lentos nunca acabaría. Al desmontar se cortan las lecturas en curso.
Todos los formatos del sistema son `repetible`, también FAT, NTFS y Btrfs (2026-12-27): `Pendiente` les sale tal cual, sin
que lo tomen por un sector malo ni prueben la otra copia. Lo de una óptica no se espera nunca en el hilo del servicio: el
tope de 64 intentos no cuenta para ella (`DE_OPTICA`); el suyo es de 65 536.

### Escritura diferida
Lo escrito se queda sucio en la caché y llega al aparato por cuatro vías:
- **Plazo** (`plazo_ms`, 5000 por omisión): lo sucio más viejo que eso.
- **Exceso** (`maximo_sucio_paginas`, 4096 por omisión): al pasar de ese total,
  lo más viejo se lleva sin esperar el plazo, y quien quiera escribir más se aplaza hasta que baje: va al paso del medio él,
  y no los demás. El plazo y el exceso avanzan por tramos de 0,1 s y entre uno y otro se atiende a los clientes
  ([E-271](../errores/E-271.md)). Lo que espera a la barrera de un formato no pasa de 4 MiB.
- **Petición**: `VACIAR` de un archivo, de un montaje o de todo. Con el archivo van
  otros sucios del volumen, hasta 4 MiB, en la misma transacción; si lo suyo ya
  estaba en el medio, no se confirma lo ajeno ([E-279](../errores/E-279.md)).
- **Desmontar** y **`SUSPENDIENDO`**: todo al medio antes de seguir; en la
  suspensión el servicio da su conformidad (`confirmar`) solo después.
En un montaje de `DISCO` ningún cliente espera por el medio de otro. Un `VACIAR` se contesta cuando su marca llega: primero lo
que ya había en la cola, después el formato asegura el archivo (una confirmación sirve a todos los que esperan) y después
eso. Una petición que solo mira (`solo_mira`) se corre sin esperar al aparato y, si le falta algo, se **aplaza** y se repite
entera cuando llega; a una que cambia algo se le trae antes lo que se sabe que va a necesitar (`calentar`) y después corre
esperando lo poco que falte. Igual las páginas de lo mapeado y los anticipos (dos a la vez, detrás de lo que alguien espera).
A los 64 intentos se corre esperando. Se sigue esperando al desmontar, al dormir, con falta de memoria y en los formatos sin
lector.
Tras cada tramo de vaciado los clientes tienen un turno igual de largo; solo lo
corta quien escribe con lo sucio pasado de su máximo. El aparato no se vacía si no
se le escribió nada desde la última vez ([E-279](../errores/E-279.md)).

Los errores de lo diferido (por ejemplo, `SinEspacio` en un temporal lleno) no
se saben al escribir: se informan en `VACIAR`, se cuentan
(`fallos_de_vaciado`) y se escriben en el diario del servicio; la página
queda sucia hasta que se corrija (se trunca) o se desmonte.
`CONFIGURAR` cambia plazo, tope de sucio, tope de páginas, tope de bloques,
ventana de anticipación y archivos abiertos por conexión (un campo en 0 no
cambia); devuelve la configuración que queda.

### Presión de memoria
Observa `PRESION_MEMORIA` y `MEMORIA_CRITICA` del grupo (re-armado). Con
presión suelta páginas y bloques **limpios** menos usados, y devuelve su memoria al núcleo, hasta que la señal
se apague o no quede nada limpio; si sigue o es crítica, lleva lo sucio al
medio y lo suelta también.

### Archivos mapeados (`mapeos.rs`)
`MAPEAR` crea un objeto de memoria paginado por el servicio
(`Paginador::crear_memoria`) y entrega al cliente una copia con los derechos
recortados: leer, mapear y ejecutar, y escribir si se pidió. Si un archivo se deja
ejecutar lo decide quien lo carga ([E-265](../errores/E-265.md)). Lo que se lee por el mapeo sale de la misma caché de páginas
que las lecturas; lo que se escribe queda sucio en el núcleo y el servicio lo
trae a la caché (y de ahí a la escritura diferida) antes de cualquier lectura,
escritura o vaciado del archivo. Lo escrito con `ESCRIBIR` o por truncar se
invalida del mapeo. Un mapeo cubre el tamaño del archivo al mapearlo
(redondeado a página). Un mapeo escribible exige que el archivo esté abierto
para escribir. `DESMAPEAR` y el cierre de la conexión sueltan el mapeo.
Hay **un objeto por archivo** (volumen y nodo), redimensionable: todos los que
lo mapean comparten las páginas ([E-243](../errores/E-243.md)), crece y se
recorta con el archivo, y se suelta cuando el último uso se va.
A quien recorre el mapeo en secuencia se le entregan de una vez, además de lo que el
núcleo pide, las páginas siguientes que ya están en la caché (hasta 256 KiB), y se
anticipan otras; en un salto se traen después, solo con el servicio desocupado, las 32
que lo rodean. Si no se puede entregar lo de más, se entrega solo lo pedido.

### Protocolo (`protocolo.rs`)
Una petición de 40 bytes (`Peticion`: operación, manija, opciones, permisos y
tres números) más un cuerpo; una respuesta de 40 bytes (`Respuesta`: estado,
error, detalle, cantidad y tres números) más un cuerpo. Operaciones (números
1 a 33): `ABRIR`, `CERRAR`, `LEER`, `ESCRIBIR`, `LEER_MEMORIA`,
`ESCRIBIR_MEMORIA`, `POSICION`, `ATRIBUTOS`, `ATRIBUTOS_RUTA`, `CAMBIAR`,
`CAMBIAR_RUTA`, `LEER_DIRECTORIO`, `CREAR_DIRECTORIO`, `CREAR_SIMBOLICO`,
`LEER_ENLACE`, `ENLAZAR`, `RENOMBRAR`, `BORRAR`, `QUITAR_DIRECTORIO`,
`VACIAR`, `MONTAR`, `DESMONTAR`, `MONTAJES`, `INFO_VOLUMEN`,
`CREAR_CONEXION`, `CREDENCIAL`, `MAPEAR`, `DESMAPEAR`, `ESTADISTICAS`,
`ENERGIA`, `CONFIGURAR`, `ACCESO` y `REVOCAR`. Las rutas se resuelven a partir de una
**base** (un directorio abierto, o `0` = la raíz). **Datos grandes**: `LEER`
y `ESCRIBIR` llevan hasta 32 KiB por el mensaje; `LEER_MEMORIA` y
`ESCRIBIR_MEMORIA` pasan cualquier cantidad por un objeto de memoria adjunto
(el cliente da `desplazamiento` y `largo`). **Errores**: un fallo del servicio
mismo es `estado = -(Error)` (y el cuerpo trae el texto); un fallo de
archivos trae su código en `error` y el detalle de los que lo tienen
(`Corrupto`, `Bloques`…), con el **texto completo** de qué falló y en qué ruta
en el cuerpo ([D-035](../decisiones/D-035.md)). `ESTADISTICAS` devuelve los
contadores de las dos cachés, del formato, del aparato y del servicio.
`ENERGIA` devuelve el informe de energía como los demás servicios.

Operaciones 34 a 43: `RESOLVER` (recorre una ruta sin seguir enlaces y
devuelve a dónde llegó, el enlace o lo que falta; con `ABRIR` además abre o
crea en la misma vuelta), `CREAR_NODO` (tuberías, enchufes y aparatos; estos,
solo con todos los permisos), `LEER_EXTENDIDO`, `FIJAR_EXTENDIDO`,
`LISTAR_EXTENDIDOS` (permisos por espacio de nombres del atributo), `BLOQUEAR`
(candados por tramos o enteros, de la conexión y la manija; se sueltan al
cerrar; nunca se espera en el servicio) y `CREAR_SIN_NOMBRE` (archivo huérfano
que después puede recibir nombre con `ENLAZAR` + `ABIERTO`, en formatos con
`REVIVIR_HUERFANOS`), `UBICAR` (la ruta que tiene ahora algo abierto desde un
directorio que lo contiene, subiendo por sus padres; lo que no es directorio, por
el directorio donde está, y si tiene varios nombres no se sabe y es `NoExiste`;
recorre las entradas de cada uno, así que se pide poco), y `CEDER` y `RECIBIR` (una
conexión cede a propósito algo que tiene abierto y otra lo recibe como punto de
partida, sin leer ni escribir y con sus propios permisos). Lo cedido se
representa con un objeto del núcleo del que el servicio solo guarda el
identificador: sin su manija no se puede recibir, vale una vez y se olvida al
cerrarse lo abierto o su conexión. Si quien recibe tiene otro espacio de nombres,
queda en el montaje que allí muestra lo mismo (`nombres.rs#montaje_para`): el de
su zona solo si está dentro de ella, comprobado por identidad; un archivo que ya
no está en el directorio donde se encontró cuenta como de fuera, y `RENOMBRAR`
actualiza ese directorio en lo que esté abierto. `RESOLVER` con `COMPROBAR` mira
antes que unos directorios abiertos sigan en su ruta; si no, contesta `MOVIDO` y
no hace nada. Ni esa comprobación ni `UBICAR` piden permiso para recorrer la
ruta: solo reconocen lo que quien pide ya tiene abierto, y si no se llega no
dicen por qué. `RESOLVER` con `ABRIR` y `PUNTO` abre como punto de partida
también lo que no es archivo ni directorio, sin leer ni escribir y sin tocar el
aparato; un enlace, solo si está al final y se pide `NO_SEGUIR`. Con la ruta
vacía sobre un enlace abierto contesta `ENLACE` y su destino. `INFO_VOLUMEN` con la
ruta vacía es del propio archivo abierto. Todo esto, de
[E-289](../errores/E-289.md) (2026-12-23, escrito, sin probar en la máquina
real). `RENOMBRAR` admite `SIN_REEMPLAZAR` e `INTERCAMBIAR`;
`ESCRIBIR` en `POSICION_FIN` agrega al final y devuelve dónde quedó. Cada
conexión puede tener 65 536 archivos abiertos. Por un archivo abierto para
escribir se cambia el tamaño sin volver a pedir permiso
([E-244](../errores/E-244.md)).

Una petición con identificador 0 (`canal::SIN_RESPUESTA`) se hace y no se contesta (probado en la máquina real el 2026-12-30).

**Versiones** (operación 44, `VERSIONES`; [E-474](../errores/E-474.md); probado en la máquina real el 2026-12-30): da, para leerla, una memoria de
8 KiB con una cuenta general y 1023 casillas. `ESCRIBIR` y `ESCRIBIR_MEMORIA` suben la casilla de su nodo; toda otra petición que no esté en la lista de
las que no cambian nada (`servicio.rs#no_cambia`) sube la general. Se sube antes de contestar, también si falló. La
caché de páginas sube la casilla cada vez que va al formato por un archivo: al llevarle lo escrito cambian los bloques que ocupa, y al leer, el acceso. `LEER` y `RESOLVER` devuelven en
`detalle` la versión de la casilla, o 0 si lo leído no se puede guardar: el archivo tiene un mapeo escribible, o el volumen no tiene caché de bloques
(en memoria o remoto).

**Huecos** (operación 45, `BUSCAR_DATOS`; [E-487](../errores/E-487.md); 2026-12-31, escrito, sin probar en la máquina real): la primera posición con datos, o con hueco, desde una dada. Pregunta al
formato con `datos_desde`, que por omisión dice que todo son datos; una página sucia siempre lo es.

**Tramos y banderas** (operaciones 46, `CAMBIAR_TRAMO`, y 47, `BANDERAS`; 2026-12-31, escrito, sin probar en la máquina real): soltar, quitar o abrir un tramo de un archivo, y las banderas de `lsattr`. Antes de
cambiar un tramo se lleva al formato todo lo pendiente, también lo de los mapeos, y después se olvida lo que la caché tenía de él.

Al crear, que el nombre ya esté gana a las demás negativas (`operaciones.rs#exigir_lugar`, [E-481](../errores/E-481.md); 2026-12-31, escrito, sin probar en la máquina real).

### Biblioteca cliente (`cliente.rs`)
Desde el 2026-12-28 `cliente.rs`, `protocolo.rs` y `codec.rs` están en
[archivos-cliente](archivos-cliente.md) y aquí se reexportan en las mismas rutas.
`Cliente::nuevo(canal)` (con `con_plazo`; por omisión espera lo que el medio
tarde, [E-276](../errores/E-276.md)) y por ruta: `abrir`, `abrir_lectura`,
`abrir_escritura`, `crear`, `crear_nuevo`, `abrir_directorio`, `leer_todo`,
`escribir_archivo`, `directorio`, `atributos`, `atributos_sin_seguir`,
`cambiar`, `acceso`, `crear_directorio`, `crear_simbolico`, `leer_enlace`,
`enlazar`, `renombrar`, `borrar`, `quitar_directorio`, `vaciar_todo`,
`vaciar_montaje`, `info_volumen`, `montar_memoria`, `montar_temporal`,
`montar_enlazado`, `desmontar`, `desmontar_id`, `montajes`, `crear_conexion`
(con `Cliente::DELEGAR`, `ESPACIO_COPIA`, `ESPACIO_NUEVO`), `clave`, `revocar`,
`revocar_clave`, `credencial`,
`estadisticas`, `energia` y `configurar`. `Archivo<'_>` (se cierra al soltarse)
lee, escribe, posiciona, pide y cambia atributos, trunca, vacía, lista
directorios, abre relativo a sí mismo, lee y escribe de y a un objeto de
memoria y se mapea (`ArchivoMapeado`: el objeto, el tamaño y la clave para
`desmapear`). Los errores son `ErrorServicio` (`Archivos { error, texto }` o
`Sistema(Error)`), con `es(error)` para compararlos.

### Formatos (`formatos.rs`)
Un `Formato` tiene un nombre, `reconocer` (lee solo lo mínimo y dice sí o
no) y `montar` (da un `VolumenMontado`). `formatos_del_sistema()` es el
registro por omisión: `fat`, `ext4`, `btrfs`, `ntfs`, `udf` e `iso9660`, en ese orden. Los dos últimos
**ceden** (`Formato::cede`): solo se prueban si ningún otro reconoce el volumen, y gana el
primero, porque muchos discos traen los dos a la vez. Esos dos se buscan en la última sesión del disco
(`OpcionesMontaje::sesion`). **Sumar un
formato**: agregar su crate a las dependencias de `usuario/archivos/Cargo.toml`
y una entrada `formato_de_crate!` en `formatos_del_sistema()`; el crate debe
cumplir el contrato de montaje de `comun::archivos` (`reconocer`, `montar`,
`Volumen::en_aparato`). Cada formato registrado dice además cómo montar
**explicando** (`FalloMontaje { error, motivo }`: ext4 `montar_explicado`, Btrfs
`montar_explicado`, NTFS `montar_detallado`) y cómo sacar de su volumen la
`Explicacion` (`motivo_solo_lectura`, `avisos`). La vía es general
([D-035](../decisiones/D-035.md)): ante un rechazo, el texto del fallo que recibe
quien montó termina con «motivo: …» (también cuando ningún formato reconoce el
volumen, cuando varios lo reconocen o cuando el formato nombrado no existe). `Envoltura` guarda el volumen del formato y lo
devuelve al aparato al desmontar.

### Credencial por operación
Antes de cada operación que modifica (crear, escribir, truncar, cambiar
atributos, enlazar, renombrar, borrar) y de preguntar `INFO_VOLUMEN`, el
servicio llama `SistemaArchivos::poner_credencial` con la credencial de la
conexión. Lo diferido se lleva al formato con la credencial de **quien
escribió** (la caché de páginas la guarda con lo sucio: `CachePaginas::escritor`;
lo escrito por un mapeo, la de la conexión que lo creó), no la de quien dispare
el vaciado. Así ext4 aplica sus bloques reservados a quien corresponde.

### Sistema en memoria (`memfs.rs`)
`MemFs` implementa `SistemaArchivos` completo con todas las capacidades
(enlaces duros y simbólicos, permisos, dueños, aparatos, tuberías, enchufes,
borrar abiertos, huecos, renombrar atómico, bits especiales), un tope de
bytes y su propia hora. Es la raíz inicial, lo temporal y la raíz de los
espacios nuevos.

**Mediciones** ([medicion](medicion.md), opción de arranque `medir`): sus estadísticas cada 5 s y lo que tarda en traer páginas de lo mapeado.

## Se toca libremente
- El texto de los mensajes de error y del diario.
- Los valores por omisión de `CONFIGURACION_PREDETERMINADA` (plazo, topes,
  ventana) mientras sigan siendo posibles y la sección de pruebas de
  [inicio](inicio.md) siga mostrando lo mismo.
- Agregar operaciones al final del protocolo (con número nuevo), un formato
  nuevo al registro o un método nuevo al cliente.
- La política de qué páginas limpias soltar primero.

## No tocar sin revisar
Cada zona protegida de arriba, por su motivo. En resumen: el protocolo lo
comparten servicio y clientes; `caminar` y `op_crear_conexion` son el control
de acceso; `vaciar_volumen_completo` y `CacheBloques::vaciar` son lo que hace
que un dato guardado esté guardado; `mapeos.rs#atender_paginador` evita el bloqueo del
servicio consigo mismo.

## Dónde tener más cuidado
- **Una operación nueva que cambie algo no va en `no_cambia`**, y lo que cambie contenidos o atributos sin que nadie lo pida tiene que subir una
  versión: si no, los clientes leen lo viejo.
- **Revocar no avisa al cliente**: la conexión revocada se entera cuando hace
  su próxima operación y recibe `Revocada`. Un archivo abierto que tenía queda
  cerrado en el servicio; un mapeo que ya estaba mapeado en su memoria deja de
  tener quien lo pagine (la memoria del cliente se queda con lo que ya estaba
  cargado).
- **Quien reparte conexiones debe guardar la clave de cada una**, o el
  `Cliente` que la creó, para poder revocarla: sin la clave no hay cómo
  señalarla.
- **Una petición se atiende entera antes de la siguiente, o se aplaza y se repite entera**: una operación de `solo_mira` no
  puede dejar nada hecho si devuelve `Pendiente`, ni tragarse ese error. Lo que sí deja algo (la posición del archivo) se
  repone en `atender_peticion`.
- **Lo que se recibe de un mapeo no se puede repetir**: `sincronizar_mapeo` siempre espera las lecturas.
- **Quien resetea un diario depende de `asentar`**: todo lo que va sin prisa tiene que estar en un envío anterior o en ese. Lo
  que esté en la cola y se pueda dejar a medias no cuenta.
- **Con escritor nadie más escribe ni vacía el aparato**: se saltaría el orden de la cola.
- **Un `VACIAR` sin contestar mantiene abierto su archivo**: quien agregue otra forma
  de cerrar una conexión llama antes a `terminar_asegurados_de`.
- **La cola del escritor, el lector y lo que se aplaza** (2026-12-23, [E-306](../errores/E-306.md)): probado en la
  máquina real el 2026-12-23, salvo un diario pendiente al montar.
- **Errores de espacio o de tamaño aparecen al vaciar**, no al escribir
  (escritura diferida): un programa que necesite saberlo pide `VACIAR`.
- **`ABRIR` con `NO_SEGUIR` sobre un enlace simbólico** da
  `DemasiadosSimbolicos` (como `O_NOFOLLOW`), y abrir con `CREAR` un enlace
  simbólico colgante da `YaExiste`: el nombre existe.
- **Las conexiones se observan por nivel**: con una petición sin leer, el puerto no queda vacío nunca. Por
  eso `drenar_paginador` saca hasta una marca propia (`CLAVE_MARCA`) y guarda un paquete por clave ([E-283](../errores/E-283.md)).
- **Un mapeo cubre el tamaño que tenía el archivo**; si crece, hay que volver
  a mapear. No pasar un mapeo del mismo servicio a `LEER_MEMORIA` ni a
  `ESCRIBIR_MEMORIA`.
- **`PAGINADOR_CERRADA` no llega mientras el servicio retiene su manija del
  objeto**: el mapeo se suelta con `DESMAPEAR` o al cerrarse la conexión que
  lo creó.
- **Un volumen sin identificador (o con uno en ceros) y sin identidad de
  aparato no se reconoce como ya montado**: dos montajes de él escribirían cada
  uno por su lado.
- **El sondeo del doble montaje monta una vez de solo lectura** al formato que
  ya está montado en otro punto; es lo que cuesta no escribir nada para saber el
  identificador.
- **La escritura diferida tiene la granularidad del hilo que vigila (unos
  100 ms)**: el plazo no es exacto al milisegundo.
- **El servicio no monta ningún disco por su cuenta**: lo hace quien se lo
  pide. Un disco USB montado que se desconecta deja de leerse y escribirse
  aunque otro aparato reciba su número.
- **`desmontar::PERDIDO` tira lo que no llegó al medio**: solo para un montaje cuyo disco
  ya no existe ni va a volver (`desmontar_perdido`; lo usa el `ancla` si cae `capas`).
- **Un volumen montado de solo lectura no escribe nada** (ni al desmontar);
  una imagen de solo lectura (objeto de memoria sin derecho de escribir) se
  monta así sola.
- **Cada prueba se escribe contra lo que promete esta declaración**: lo que se
  rechaza se prueba como rechazo.

## Pruebas
El origen `DISCO` lo prueba [inicio](inicio.md) en la sección del montaje en
la zona de pruebas de la USB: formatea, monta, escribe, desmonta, vuelve a
montar y relee; y comprueba los rechazos del doble montaje y de una conexión
sin permisos.
La ejerce la sección «servicio de archivos» de [inicio](inicio.md), en la
máquina real de César arrancando desde USB, con discos y volúmenes **en
memoria** (nunca el servicio `disco`). Lanza `archivos.elf` del paquete de
arranque (con su canal, el recurso de energía y el grupo raíz) y comprueba:
- **Conexión inicial y energía**: la credencial es la del dueño de la máquina,
  un solo montaje (la raíz en memoria) y el servicio está suscrito.
- **Raíz en memoria**: crear y leer por cinco rutas equivalentes
  (`.`, `..`, barras repetidas, relativa a un directorio abierto), atributos,
  `..` de la raíz, y los errores de nombres (no existe, no es directorio, ya
  existe, no vacío, es directorio, mover un directorio dentro de sí, nombre
  largo).
- **Enlaces simbólicos**: relativos, absolutos, en medio de la ruta, con `..`,
  `lstat`/`readlink`, colgantes, ciclos y cadenas de más de 40.
- **Enlaces duros, renombrar y abiertos**: dos nombres, el reemplazo del
  destino, mover un directorio, borrar un archivo abierto.
- **Temporal**: cruce de la raíz de un montaje en los dos sentidos, permisos
  de su raíz, información del volumen y el límite de espacio al vaciar.
- **Enlazados y apilados**: bind, solo lectura, `..` desde un bind, apilar dos
  y desmontar de arriba hacia abajo.
- **Desmontar ocupado y diferido**: el error con su texto, el contador de
  abiertos, otro montaje dentro, y que el diferido termina al cerrar lo último.
- **FAT12, FAT16 y FAT32** del paquete de arranque copiadas a memoria propia:
  formato reconocido, los archivos conocidos, `..`, y el rechazo de los
  enlaces simbólicos; propiedad tomada de las opciones; crear, renombrar,
  truncar con hueco, desmontar y volver a montar (todo estaba en la imagen) y
  solo lectura.
- **Permisos de varias credenciales**: lo que debe negarse se niega
  (`SinPermiso`, `SoloLectura`): buscar, listar, leer, escribir, crear, borrar,
  renombrar, enlazar, el bit pegajoso, cambiar permisos, dueño y tiempos,
  montar, desmontar y configurar sin permiso total, y `ACCESO`.
- **Conexiones**: quién puede crear una con otra credencial, la delegada y los
  grupos adicionales.
- **Revocar conexiones**: quién puede (quien la creó o un ascendiente lejano) y
  quién no (hermana, ella misma, descendiente), clave 0 y clave inexistente;
  revocar alcanza a las creadas desde la revocada; toda operación por ellas
  dice `Revocada` con texto claro; los archivos abiertos y el mapeo se
  cierran; la hermana sigue; revocar otra vez no hace nada; al cerrar su
  canal el servicio la olvida.
- **Espacios de nombres**: nuevo, copia, independencia y desaparición al
  cerrar la última conexión.
- **Cachés**: la segunda lectura no va al formato ni al aparato (contadores);
  la caché de bloques atiende metadatos; la lectura anticipada en secuencia
  y no en saltos; el tope de páginas.
- **Escritura diferida**: no llega antes del plazo y llega pasado el plazo; en
  el acto con `VACIAR` por archivo, por montaje y total; al desmontar; y por
  exceso de sucio sin esperar el plazo (se mira la imagen en memoria).
- **Datos grandes por memoria compartida** en los dos sentidos.
- **Mapear un archivo**: lectura por el mapeo, coincidencia con lo escrito por
  `ESCRIBIR`, escritura por el mapeo visible por `LEER`, rechazo de mapear para
  escribir lo abierto solo para leer, y soltado de mapeos al cerrar la
  conexión.
- **ext4, Btrfs y NTFS**: cada uno del paquete de arranque en un disco en
  memoria, montado sin nombrar el formato; recorrerlo, escribir 300 KiB, un
  enlace simbólico y un renombrado sobre un destino existente, desmontar con todo
  al medio y volver a montar comprobando; la reserva de bloques de ext4 según la
  credencial (una común se detiene en la reserva con `SinEspacio`, se descarta
  solo lo que no llegó al medio y el dueño de la máquina y el usuario reservado
  la usan, [E-100](../errores/E-100.md)); el doble montaje rechazado (la misma
  imagen y una copia) y permitido como enlazado; los motivos completos (solo
  lectura por diario externo, el detalle de un ext4 dañado, FAT montada como
  ext4, Btrfs o NTFS, formato desconocido, disco en ceros); y el renombrar
  atómico de FAT sobre archivos y directorios vacíos, con sus errores.
- **Estadísticas** y lista de montajes al final.
