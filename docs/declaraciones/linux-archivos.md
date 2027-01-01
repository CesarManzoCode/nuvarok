---
id: linux-archivos
tipo: declaracion
capa: personalidad
codigo: usuario/linux/src/archivos
depende_de: [archivos, comun, biblioteca]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-054]
errores: [E-243, E-244, E-277, E-279, E-289, E-302, E-303, E-304, E-305, E-308, E-310, E-311, E-314, E-319, E-442, E-443, E-474, E-478, E-481, E-483, E-486, E-487, E-490]
zonas_protegidas:
  - ruta: usuario/linux/src/archivos/rutas.rs#resolver
    huella: ""
    motivo: "Es por donde pasa toda llamada con una ruta: la raíz del proceso, los montajes, los enlaces simbólicos y los límites de openat2. Un error deja salir de una distribución a Nuvarok o a otra."
  - ruta: usuario/linux/src/archivos/candados.rs#fcntl
    huella: ""
    motivo: "Bases de datos y gestores de paquetes confían en estos candados para no corromper sus datos."
  - ruta: usuario/linux/src/archivos/reales.rs#mapear
    huella: ""
    motivo: "El objeto de memoria de un archivo mapeado se comparte entre quienes lo mapean; soltarlo con una zona viva la deja sin paginador."
---

# linux-archivos

Los archivos de la personalidad de Linux: rutas, montajes, los archivos del
disco (por el [servicio de archivos](archivos.md)), los sistemas en memoria, los
candados y las llamadas al sistema de archivos. `/proc`, `/sys` y `/dev` son de
`virtuales.rs`, con su propia parte.

## Qué hace y qué promete

### Rutas (`rutas.rs`)
- Se resuelven aquí, contra la raíz y el directorio actual del proceso, con los
  montajes del espacio donde está cada lugar: lo abierto sigue en el suyo. Un
  enlace absoluto es relativo a **la raíz del proceso**; `..` desde dentro de
  ella no sale, y desde fuera (un directorio abierto antes del `chroot`) sube
  hasta la del espacio, que nunca se pasa. A lo más 40 enlaces.
- En el disco se pregunta la ruta entera de una vez (`RESOLVER` del servicio):
  `stat` y `open` cuestan una vuelta. Solo se parte donde hay un montaje o un
  enlace. Por ruta no se guarda ningún atributo; de lo abierto, sí (ver Disco).
- `openat2` (`RESOLVE_*`), `O_NOFOLLOW`, `O_PATH`, `O_TMPFILE`, `AT_EMPTY_PATH`.
  `RESOLVE_CACHED` responde `EAGAIN`.
- El directorio actual, la raíz y los `dirfd` se sostienen con una apertura en
  el servicio: siguen siendo el mismo aunque se renombren.
- Renombrar un directorio, mover un montaje o remontarlo se anota con un número
  en los `Montajes` de cada espacio que lo muestra (`Cambio`). Cada `Lugar`
  guarda hasta cuál está al día y, al leerse (`Abierto::lugar`,
  `ContextoRutas::raiz` y `actual`), aplica los que le falten, en orden y una
  sola vez; si no hay ninguno, solo compara un número. Da igual dónde estuviera
  guardado: en una tabla, en un mensaje entre procesos o a medio abrir.
- De lo abierto en el servicio al que le toca un cambio de nombre se le pregunta
  a él dónde está (`UBICAR`): un viaje, una vez por cambio. Si no lo sabe (un
  archivo con varios nombres) se queda la ruta calculada.
- `getcwd` y `/proc/<pid>/cwd` y `root` preguntan siempre, para ver también lo
  que renombró un programa de Nuvarok, y corrigen el lugar guardado
  (`ContextoRutas::actual_preguntado` y `raiz_preguntada`): un viaje, ninguno si
  es la raíz de un montaje.
- `O_PATH` abre en el servicio cualquier nodo del disco como punto de partida
  (`RESOLVER` con `PUNTO`), también un enlace, un enchufe, una tubería o un
  aparato, sin abrir el aparato: `fstat`, `readlinkat(fd, "")`, `fchownat` con
  `AT_EMPTY_PATH` y `/proc/self/fd/N` son de ese nodo aunque lo renombren.
  Cambiar los permisos de un enlace da `EOPNOTSUPP`.
- Con un dominio de Landlock ([linux-procesos](linux-procesos.md)) abrir va en
  dos pasos (`abrir_restringido`): primero se sostiene lo que nombra la ruta,
  como con `O_PATH`, y se le pregunta al servicio dónde está; después se
  comprueba y se abre esa misma apertura. Crear, quitar, renombrar, enlazar,
  truncar y ejecutar sostienen antes su lugar (`sostener`). Son varios viajes
  más, solo para quien se restringió ([E-308](../errores/E-308.md); 2026-12-23,
  escrito, sin probar en la máquina real).
- Al juntarse 256 cambios se corrige todo lo guardado y quedan los últimos 128;
  a lo que le falten más se le pregunta con `UBICAR` (`recortar_cambios`).
- Un cambio de nombre de directorio y su anotación van de uno en uno
  (`RENOMBRANDO`), en el orden del disco. `mount` y `umount` toman ese mismo
  turno tras resolver sus rutas, y las corrigen antes de tocar la lista. Se
  suelta antes de `recortar_cambios`. Los archivos no se anotan: su texto en
  `/proc/<pid>/fd` conserva el nombre con que se abrieron.
- Lo que se resuelve desde uno de ellos se nombra por esa apertura y lo que hay
  que bajar (`Real::bajar`), también tras un enlace, un nombre que falta o un
  `..` que vuelve hacia ella: no depende de su nombre
  ([E-289](../errores/E-289.md); 2026-12-23, escrito, sin probar en la máquina
  real).
- `..` desde el propio directorio abierto sube por su ruta, y la siguiente
  pregunta al servicio comprueba por identidad que siga en ella (`Sitio`,
  `RESOLVER` con `COMPROBAR`); si se movió, se pregunta dónde está (`UBICAR`) y
  se empieza de nuevo. No suma viajes salvo que después no hubiera ninguna
  pregunta al servicio (`../x` al crear, borrar o renombrar, o pasar de ahí a
  un montaje en memoria): entonces es uno. Lo que quedó fuera de su montaje no
  tiene `..`: `ENOENT`.
- Como en Linux, ese `..` solo pide permiso en los directorios que se dejan, no
  en los de más arriba: si por la ruta da `EACCES`, se vuelve a pedir subiendo
  desde la propia apertura (`Paseo::abrir_subida`), con la misma comprobación.
  Es un viaje más, solo en ese caso.
- Con otra credencial que la que lo abrió (también entre la persona y un sudo),
  la conexión que lo abrió se lo cede a la otra la primera vez
  (`Manija::numero_en`, `CEDER` y `RECIBIR`: dos viajes) y se cierra con ella.
  Los permisos al resolver son los de quien lo usa; leer y escribir va siempre
  por la que lo abrió. Si no se puede ceder (revocada, o su espacio de nombres no
  lo muestra), va por su ruta.
- Un nodo así sostiene abierto el directorio del que parte; soltar el último le
  habla al servicio, así que no se suelta con la lista de montajes tomada. Lo
  que baja nunca empieza con `/`: para el servicio sería desde la raíz.

### Montajes (`montajes.rs`)
- Una distribución: su carpeta como raíz, `/home` (las personas de Nuvarok),
  `/nuvarok` (la raíz de Nuvarok), `/proc`, `/sys`, `/dev`, `/dev/pts`, y en
  memoria `/dev/shm`, `/run`, `/run/user/<uid>` y `/tmp`. `/run/dbus` es de la persona, para el socket del bus ([E-319](../errores/E-319.md)).
- La raíz de un montaje del disco es una ruta física: los enlaces de Nuvarok que
  llevan a ella (`/linux`, `/personas`) se siguen al montar
  ([E-277](../errores/E-277.md)).
- `mount` (con `CAP_SYS_ADMIN` sobre el espacio de montajes): enlazados, mover,
  remontar, tmpfs, proc, sysfs, cgroup2, devtmpfs y devpts; los demás tipos,
  `ENODEV`.
- Espacio de montajes ([E-314](../errores/E-314.md); 2026-12-24, escrito, sin probar en la máquina real): un
  `Montajes` es un espacio, y `ContextoRutas::montajes` dice en cuál está cada
  hilo; `montajes::todos()` los da todos. `CLONE_NEWNS` copia el de quien lo pide.
  - Son un árbol por `padre`. Lo que se monta donde ya hay algo queda encima.
  - Compartido, esclavo, privado y sin enlazar: lo que se monta o desmonta en uno
    compartido se repite en sus pares y esclavos (`Montajes::repartir`).
  - En la copia de otro usuario lo heredado no se puede quitar suelto (`atado`)
    ni perder sus restricciones (`fijas`), y lo que se monte en ella no sale.
  - `/proc` y `/sys` solo se montan ahí si ya se ven enteros.
  - `pivot_root` vale en una copia; en el espacio de la distribución, `EINVAL`.
  - `nodev` se cumple al abrir un aparato, y `nosymfollow` al seguir un enlace (`ELOOP`).
- `mount_setattr` ([E-443](../errores/E-443.md); probado en la máquina real con Brave, 2026-12-29): opciones y reparto
  de un montaje o de él y los de debajo, todos o ninguno (`Montajes::cambiar_opciones`, que también usa remontar).
  `bwrap` no funciona sin ella. `statfs` informa las opciones del montaje.
- Crear y buscar (probado en la máquina real el 2026-12-31): el nombre que ya está gana a cualquier otra negativa ([E-481](../errores/E-481.md)); lo recién creado se abre con
  `Nodo::abrir_creado`, sin mirar sus permisos ([E-483](../errores/E-483.md)); `getcwd` de una carpeta borrada da `ENOENT` ([E-486](../errores/E-486.md)); `SEEK_DATA` y `SEEK_HOLE` dicen
  dónde están los huecos ([E-487](../errores/E-487.md)). `banderas.rs` atiende `lsattr` y `chattr`.
- Lo que falta:
  - `chattr` solo pone y quita `A` y `d`. Poner `i` o `a` da `EOPNOTSUPP` a propósito: nadie las cumple aquí, tampoco las que ya trae un disco. `lsattr` las muestra todas.
  - Quitar o abrir un tramo con `fallocate` (`-c`, `-i`) solo se hace en ext4; en los demás, `EOPNOTSUPP`, y perforar (`-p`) escribe ceros sin soltar bloques.
  - Montar por descriptores (`open_tree`, `move_mount`, `fsopen`, `fsconfig`, `fsmount`, `fspick`) responde `ENOSYS`,
    igual que `statmount` y `listmount`.
  - `mount_setattr` con `MOUNT_ATTR_IDMAP` da `EINVAL`: ningún sistema de archivos de aquí enseña otros dueños.
  - Pasar un montaje a solo lectura no mira si hay archivos abiertos para escribir (`EBUSY`).
  - Las opciones de horas (`noatime`, `nodiratime`, `relatime`) se guardan y se muestran, pero no cambian nada.
  - Al desmontar no se mira si están ocupadas las copias repartidas.
  - Borrar un directorio no quita lo que otro espacio tenga montado en él.
  - Si `/etc/mtab` es un archivo, muestra siempre los montajes de la
    distribución.
- El número de un montaje no se repite entre espacios, tampoco el de sus
  raíces, y lo conserva al remontarse, moverse o cambiar de sitio: es lo que lo
  identifica. Lo ya abierto ve las opciones nuevas.
- Cada uno sabe qué sistema de archivos muestra y desde dónde (`sistema` y
  `dentro`): un directorio renombrado se corrige por todos los montajes que lo
  muestran, en todos los espacios, con lo que tengan montado debajo.
- Un enlazado sostiene abierto su origen: sigue siendo ese directorio aunque se
  renombre.

### Disco (`reales.rs`)
- Cada apertura usa la conexión de la credencial del proceso: los permisos los
  comprueba el servicio.
- Lo reservado al dueño o a root (`NoPermitido`) es `EPERM`; lo que niegan los bits (`SinPermiso`), `EACCES`: `fakeroot`, con el
  que empaqueta `makepkg`, solo pasa por alto el primero ([E-311](../errores/E-311.md); 2026-12-24, escrito, sin probar en la
  máquina real).
- Hasta 32 KiB van en el mensaje; lo mayor, en memorias prestadas de 1 MiB.
- Lo que se guarda entre llamadas ([E-474](../errores/E-474.md); probado en la máquina real el 2026-12-30): los atributos de cada cosa abierta
  y, de las lecturas de hasta 8 KiB que van en secuencia, bloques de 32 KiB, 256 como mucho, comunes a todos los programas de la distribución. Todo lleva
  la versión con que lo dio el servicio y antes de usarse se compara con la de ahora (`archivos-cliente`, `versiones`): lo que otro cambió se ve
  enseguida. Lo que falta: abrir y `stat` por ruta siguen siendo un viaje cada uno; cerrar se manda sin esperar respuesta.
- Los mapeos de un archivo comparten un objeto de memoria con `read` y `write`;
  se desmapea en el servicio cuando ninguna zona lo sostiene.
- Cuánto se le pregunta al servicio (2026-12-23, escrito, sin probar en la
  máquina real): `readlink` de lo que no es un enlace se contesta con la
  resolución que lo encontró, y `rename` con el mismo directorio escrito en las
  dos rutas lo resuelve una vez. Mapear sí le pregunta siempre, aunque el
  archivo ya esté mapeado: así una conexión revocada recibe su rechazo.
- `getdents` toma la lista al empezar y las posiciones no cambian hasta
  rebobinar.
- FIFO y aparatos son nodos del disco: la FIFO la abre `eventos`, el aparato
  sale de `virtuales::APARATOS` por mayor y menor (`ENXIO` si no está). Abrir un
  enchufe del disco da `ENXIO`.
- Atributos extendidos, nodos especiales, `O_TMPFILE` y borrar abiertos: lo que
  dé el formato; si no, el error del servicio.

### En memoria (`memoria_temporal.rs`)
tmpfs completo (permisos, enlaces, huecos, atributos extendidos, `mmap`
compartido) con un tope de 8 GiB por instancia; `memfd` con sellos. Los bloques de un archivo, lo usado y el tope cuentan
lo que ocupa (`Contenido::contar`), no su tamaño ([E-490](../errores/E-490.md); 2026-12-31, escrito, sin probar en la máquina real).
Lo que falta: lo que se escribe por un mapeo no tiene tope y se anota hasta la siguiente operación sobre el archivo; `fallocate` con
`-n` no reserva más allá del final.

### Candados (`candados.rs`)
`flock`, POSIX (por proceso, con partir y unir rangos, `EDEADLK`, espera) y OFD,
sueltos al cerrar y al morir (`al_morir`). En el disco, la unión de los de la
sesión se refleja en el servicio (`BLOQUEAR`) y así valen contra otras
sesiones; la espera contra otra sesión vuelve a probar cada 50 ms. Sin
arriendos (`F_SETLEASE` da `EINVAL`).

### Llamadas (`llamadas.rs`)
Todo lo que `despacho.rs` manda a `archivos`, con los errores de Linux y los
avisos de `inotify`. Sin equivalente y por eso con su error: clonar tramos
(`EOPNOTSUPP`), `name_to_handle_at` (`EOPNOTSUPP`), `quotactl_fd`,
`cachestat`, `statmount`, `listmount` (`ENOSYS`). `fadvise` y `readahead` no
hacen nada. `sync_file_range` solo asegura si pide escribir y esperar a que termine
([E-279](../errores/E-279.md)).

`symlink`, `link` y `mknod` sobre `a/` dan `EEXIST` si `a` ya está y `ENOENT`
solo si falta: de eso depende `ln` ([E-310](../errores/E-310.md); probado en la
máquina real por César el 2026-12-24).

## Se toca libremente
- Los tamaños de las memorias de transferencia, el tope de tmpfs y el intervalo
  de reintento de candados.

## No tocar sin revisar
Las zonas de arriba, por su motivo.

## Dónde tener más cuidado
- El servicio atiende una petición cada vez: nada de aquí debe pedirle que
  espere (los candados se prueban, no se esperan allí).
- No llamar a código de otra parte ni al servicio con la lista de montajes o
  las tablas de candados tomadas.
- No tomar la lista de montajes con los cambios (`Montajes::cambios`) tomados: el
  orden es la lista y después los cambios. Un montaje viejo se suelta después de
  soltar la lista.
- No leer la raíz, el directorio actual ni el lugar de algo abierto con uno de
  esos candados tomado: ponerlos al día puede hablarle al servicio.
- Quien mapea guarda el `Arc` de la memoria mientras exista la zona: de eso
  depende cuándo se desmapea.
- Todo cambio de la lista de montajes se hace con el turno de
  `rutas::RENOMBRANDO`, y los lugares se corrigen después de tomarlo.
- `sync` solo vacía lo del servicio; los sistemas en memoria no tienen qué.

## Pruebas
Ninguna propia todavía: se ejerce al correr los programas de una distribución.
