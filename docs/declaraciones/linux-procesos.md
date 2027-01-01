---
id: linux-procesos
tipo: declaracion
capa: personalidad
codigo: usuario/linux/src/procesos.rs, usuario/linux/src/procesos/, usuario/linux/src/memoria.rs, usuario/linux/src/memoria/, usuario/linux/src/hilo.rs, usuario/linux/src/proceso.rs
depende_de: [biblioteca, comun, llamadas, memoria, linux-sistema, linux-archivos, linux-red]
decisiones: [D-011, D-021, D-029, D-031, D-035, D-059, D-065]
errores: [E-308, E-309, E-313, E-314, E-315, E-317, E-442, E-447, E-454, E-457, E-466, E-488, E-489]
zonas_protegidas:
  - ruta: usuario/linux/src/procesos/copia.rs#copiar
    huella: ""
    motivo: Todo acceso a la memoria de un programa pasa por ahí; el reparo tiene que cubrir justo sus instrucciones.
  - ruta: usuario/linux/src/procesos/carga.rs#confirmar
    huella: ""
    motivo: Punto sin retorno de exec; el orden evita dos hilos del núcleo sobre un mismo Hilo.
  - ruta: usuario/linux/src/procesos/fin.rs#salir_hilo
    huella: ""
    motivo: El orden de la salida decide que nadie se quede esperando y que nada toque memoria ya soltada.
  - ruta: usuario/linux/src/memoria/paso.rs#correr_una
    huella: ""
    motivo: Corre una instrucción del programa fuera de su lugar.
  - ruta: usuario/linux/src/procesos/landlock.rs
    huella: ""
    motivo: Es el encierro que un programa se pone a sí mismo; un error lo deja salir sin que nadie lo note.
---

# linux-procesos

## Qué hace y qué promete
- Cada espacio de memoria de Linux (`EspacioLinux`) es un proceso del núcleo en la zona de huéspedes, con las manijas y la zona anfitriona compartidas; cada hilo de Linux, un hilo del núcleo que da vueltas en `bucle`: entrar al programa, atender por qué salió, volver.
- `exec` arma el programa nuevo en otro proceso del núcleo con el viejo intacto. Si falla antes de `confirmar`, el programa sigue igual. Después el mismo `Hilo` (o uno nuevo con el número del proceso, si no era el principal) lo sigue un hilo del núcleo nuevo, que arranca lo último que hace el viejo.
- `fork` clona las zonas privadas con copia al escribir; las compartidas son las mismas. El hijo hereda registros, bases y estado vectorial. Mientras copia, ningún otro hilo de esa memoria corre el programa (`memoria/pausa.rs`, [E-466](../errores/E-466.md); probado en la máquina real el 2026-12-30): el hijo la recibe como estaba en un instante.
- Un hilo solo termina por sí mismo: a los demás se les pide con `morir` y `despertar`. El último deja el proceso en zombi. Los huérfanos van al cosechador más cercano; si no hay, se recogen solos. 
- Proceso 1 (`uno.rs`, [E-447](../errores/E-447.md); probado en la máquina real el 2026-12-31): existe para quien pregunta por él, y no corre nada. Es de root: señalarlo sin permiso da `EPERM`, y con él la señal se acepta sin efecto. Lo que falta: `pidfd_open`, `ptrace` y `process_vm_*` sobre él dan `ESRCH`; sus tiempos y su memoria salen en 0, y lo suyo en `/proc` es de solo lectura.
- `futex`: claves por memoria y desplazamiento en lo compartido, por espacio y dirección en lo privado. Con herencia de prioridad se le presta al dueño por el futex del núcleo.
- Memoria: el núcleo prohíbe escritura y ejecución a la vez. Una zona con las dos alterna página por página en el fallo; si dos hilos se la disputan, la escritura se corre sola, instrucción por instrucción, en `paso`.
- `seccomp` estricto y por filtros BPF, interpretados; lo que un filtro permite sin mirar argumentos se guarda en una tabla. Sin oyente en otro proceso (`NEW_LISTENER` da `EINVAL`).
- Landlock (`landlock.rs`), versión 11 ([E-308](../errores/E-308.md); 2026-12-23, escrito, sin probar en la máquina real). Las reglas son un descriptor; `restrict_self` hace con su copia una capa más del dominio del hilo (16 como mucho), que se hereda, sobrevive a `exec` y no se quita. Algo se permite si lo permiten todas las capas.
  - Archivos: los 17 derechos. Una regla sobre un directorio vale para todo lo que esté debajo, por cualquier montaje; sobre otra cosa, solo para ella. Lo que no está en el árbol (tuberías, `memfd`) no se restringe. Truncar y controlar aparatos se deciden al abrir y viajan con el descriptor.
  - Mover o enlazar entre directorios distintos pide siempre permiso (`EXDEV` si falta), y nada puede ganar derechos al moverse. Montar y desmontar dan `EPERM`.
  - Red: ligar y salir por puerto, TCP y UDP (`EACCES`). Enchufes abstractos y señales hacia fuera del dominio, `EPERM`.
  - Mirar dentro de otro proceso (`ptrace`, su memoria, `pidfd_getfd`, lo privado de `/proc`) solo hacia el mismo dominio o uno de más adentro.
  - Las banderas de registro se aceptan sin efecto: no hay auditoría.
- Yama (`yama.rs`, [E-317](../errores/E-317.md); 2026-12-24, escrito, sin probar en la máquina real): `kernel/yama/ptrace_scope` empieza en 1 y lo cambia root. En 1 solo se entra a los descendientes, a quien lo permitió con `PR_SET_PTRACER` o con `CAP_SYS_PTRACE`; vale para `ptrace`, `process_vm_*` y `pidfd_getfd`. Mirar sin tocar no pasa por aquí.
- El setuid y setgid de un archivo valen para quien ya es root o abre el sudo al ejecutar `sudo` o `su` (`linux-sistema`, [E-309](../errores/E-309.md)); a los demás se les ignora.
- Espacios de nombres (`espacios.rs`), los ocho, con `clone`, `clone3`, `unshare` y `setns` ([E-314](../errores/E-314.md); 2026-12-24, escrito, sin probar en la máquina real): de usuario, montajes ([linux-archivos](linux-archivos.md)), procesos, red, comunicación, nombre de la máquina, grupos de control y tiempo. Cada uno tiene dueño, el espacio de usuario en que se creó: manda sobre él quien tenga la capacidad ahí (`espacios::puede_sobre`).
- Espacio de usuario: da todas las capacidades sobre él y ninguna sobre la distribución. Sus mapas admiten hasta 340 renglones; `setuid` y `setgid` de un archivo no valen dentro. Con él, `chroot` sin ser root.
  - Por dentro cada usuario y grupo tiene un solo número, el de la distribución; se traduce al darlo al programa o recibirlo (`uid_visto`, `uid_global` y los de grupo).
- `setns` (`entrar.rs`) entra por un descriptor de `/proc/<pid>/ns` o por un `pidfd` con varios a la vez, todo o nada. A los de otra distribución, `EPERM`. Un espacio se sostiene abierto o enlazándolo con `mount`.
- Tiempo: los desfases de `CLOCK_MONOTONIC` y `CLOCK_BOOTTIME` se fijan en `timens_offsets` antes de que entre nadie; valen también en el vDSO.
- Lo que falta:
  - Con `CAP_DAC_OVERRIDE` de un espacio de usuario no se pasan los permisos de los archivos del disco: decide `archivos` con la identidad de fuera.
  - Dentro de un espacio de usuario, pasar a otro usuario de su mapa da `EPERM` si quien lo pide no tenía la conexión de root.
  - Los grupos de control son solo la raíz (`0::/`), sin límites ni subgrupos.
- Espacio de procesos ([E-313](../errores/E-313.md); 2026-12-24, escrito, sin probar en la máquina real): cuenta propia desde el 1, uno dentro de otro hasta 32. Con `clone` nace en él el hijo; con `unshare`, los hijos que siguen.
  - Dentro de la personalidad cada proceso, hilo, grupo y sesión tiene un solo número, el de la distribución (`pid`, `tid`). `Proceso::visto` y `Proceso::global` lo traducen al darlo al programa o recibirlo de él: llamadas, señales, credenciales de enchufes, candados, terminales y la palabra de los futex con dueño.
  - El primero no recibe desde dentro lo que no atiende, ni `SIGKILL`; recoge a los huérfanos, y al morir mueren todos los demás y ya no nace nadie (`ENOMEM`). El padre lo ve terminado sin esperar a que los demás acaben.
  - Un `/proc` muestra los números del espacio de quien lo montó; el de la distribución, los de fuera. `NSpid` da los de cada espacio.
- `Ctrl+T` en una terminal en modo canónico escribe en ella qué hace cada proceso de su sesión (`informe.rs`): la llamada en que está su hilo principal, desde cuándo y sobre qué descriptores, cuántos hilos hay en cada llamada, qué tiene en la pantalla y qué llamadas pidió que no existen.
- Lo que no existe contesta como un Linux sin eso: `CLONE_INTO_CGROUP` `EOPNOTSUPP`, `MAP_HUGETLB` `ENOMEM`, elegir el número de un proceso `EPERM`, `kcmp` de epoll `EOPNOTSUPP`.
- `rseq` se registra con `cpu_id` sin iniciar: el núcleo no dice cuándo cambia de procesador a un hilo, y así las bibliotecas toman su camino normal. Una sección marcada se aborta si la corta una señal o una expulsión.

**Mediciones** ([medicion](medicion.md)): cuánto tarda cada llamada de Linux y cada traída de memoria, cada llamada de más de 5 ms que no sea de esperar, y qué programa corre en cada proceso, que se vuelve a decir en cada grabación.

- Direcciones ([E-488](../errores/E-488.md); 2026-12-31, escrito, sin probar en la máquina real): un programa llega a `0x7fff_ffff_f000`, menos un hueco en medio, de `0x7c00…` a `0x7e00…`, donde vive la
  personalidad. `usuario::tramo` es la única frontera: toda dirección del programa pasa por ella, por `comprobar` o por `cabe`. Un mapeo anónimo privado de más de 8 TiB sale en varias zonas.
  Lo que falta: uno compartido o un `mremap` de más de 16 TiB da `ENOMEM`.

## Se toca libremente
Los topes y el azar de `carga` y `zonas`, lo que `prctl` solo guarda y devuelve, los errores de lo que no existe.

## No tocar sin revisar
- `copiar`: devuelve cuántos bytes pudo, exacto; `leer_cadena` y los `iovec` dependen de eso.
- `confirmar` y `relevar`: desde que se arranca el hilo nuevo, el viejo no vuelve a tocar el `Hilo`.
- `salir_hilo`: primero lo que toca memoria del programa (`limpiar_tid`, lista robusta), después soltar la memoria, después los descriptores y al final salir de las tablas.
- `landlock.rs`: se comprueba lo que ya se sostiene abierto, y se usa eso mismo; comprobar una ruta y después volver a resolverla deja cambiarla en medio.
- `correr_una`: la copia de la instrucción corrige `rip`, la dirección que deja un `call` y los registros que presta.

## Dónde tener más cuidado
- Las ranuras (`entorno::linux::RANURAS`) las usan `sistema` y `linux.elf`, y el núcleo tiene que aceptarlas: los tres van en la misma imagen.
- `FIN` no es múltiplo de tres ni de seis páginas: lo que se calcule como una fracción suya se alinea.
- `informe::empezar` corre en cada llamada y lee el reloj, que sin TSC confiable es otra entrada al núcleo. Las de `INMEDIATAS` (la hora, la identidad, `sched_yield`) no lo leen y se muestran como recién empezadas: ahí solo va una que nunca espere (2026-12-23, sin probar en la máquina real).
- `exec` lee de una vez hasta 4096 bytes del principio (`PRINCIPIO`) y de ahí saca la tabla de segmentos y la ruta del intérprete si caen dentro; qué es el archivo se decide con los primeros 256 (`CABECERA`). El archivo se mapea con su primer segmento y los demás usan el mismo `Objeto` (`Pedido::objeto`), menos el que tenga los permisos del anterior, que lo pide aparte para seguir siendo otra zona en `/proc/PID/maps` (2026-12-23, sin probar en la máquina real).
- Quien crea un hilo vuelve a mirar `saliendo` y `ejecutando` después de ponerlo en la lista: el que los cuenta pudo no verlo.
- `EspacioLinux::entrar` y `salir` cuentan los hilos; con el último se vacía la zona de huéspedes, aunque `/proc` tenga todavía el objeto.
- `Hilo::en_programa` se pone antes de mirar la pausa, y quien detiene la pone antes de mirar a los hilos: al revés, uno se escapa. Todo `huesped_entrar` va entre `al_entrar` y `al_salir`, o con el candado `paso`.
- No se pregunta el tamaño de un archivo ni se suelta uno con el candado de las zonas tomado: puede contestar otra pieza.
- Un archivo mapeado que creció se vuelve a mapear en el fallo; antes de eso, pasar de su fin da `SIGBUS`.
- La tabla de descriptores compartida se separa sin cerrar nada (`separar_descriptores`): cerrar soltaría los candados de archivo del proceso.

- `Credenciales::puede` es siempre sobre la distribución y dentro de un espacio de usuario da falso; solo lo que es del propio espacio pregunta `puede_en_su_espacio`. Cambiar una por otra deja que un programa aislado mande fuera.
- Un número que llega de un programa pasa por `global` antes de buscarse en `TABLA`, y uno que se le da, por `visto`; el de un hijo se traduce antes de recogerlo, porque después ya no nombra a nadie.
- Lo mismo con usuarios y grupos: por `uid_global` o `gid_global` al entrar y `uid_visto` o `gid_visto` al salir.
- Quien mira dentro de otro proceso (`ptrace`, su memoria, lo privado de `/proc`) pasa también por `espacios::alcanza` y `landlock::alcanza`.

## Pruebas
Ninguna automática todavía; se prueba con los programas de una distribución. El 2026-12-30 `construir.sh` construyó la imagen entera de Nuvarok
dentro de Nuvarok, en la máquina real ([I-141](../investigacion/propia/I-141.md)).
