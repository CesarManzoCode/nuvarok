---
id: linux-procesos
tipo: declaracion
capa: personalidad
codigo: usuario/linux/src/procesos.rs, usuario/linux/src/procesos/, usuario/linux/src/memoria.rs, usuario/linux/src/memoria/, usuario/linux/src/hilo.rs, usuario/linux/src/proceso.rs
depende_de: [biblioteca, comun, llamadas, memoria, linux-sistema, linux-archivos, linux-red]
decisiones: [D-011, D-021, D-029, D-031, D-035, D-059]
errores: [E-308, E-309]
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
- `fork` clona las zonas privadas con copia al escribir; las compartidas son las mismas. El hijo hereda registros, bases y estado vectorial.
- Un hilo solo termina por sí mismo: a los demás se les pide con `morir` y `despertar`. El último deja el proceso en zombi. Los huérfanos van al cosechador más cercano; si no hay, se recogen solos (no hay proceso 1).
- `futex`: claves por memoria y desplazamiento en lo compartido, por espacio y dirección en lo privado. Con herencia de prioridad se le presta al dueño por el futex del núcleo.
- Memoria: el núcleo prohíbe escritura y ejecución a la vez. Una zona con las dos alterna página por página en el fallo; si dos hilos se la disputan, la escritura se corre sola, instrucción por instrucción, en `paso`.
- `seccomp` estricto y por filtros BPF, interpretados; lo que un filtro permite sin mirar argumentos se guarda en una tabla. Sin oyente en otro proceso (`NEW_LISTENER` da `EINVAL`).
- Landlock (`landlock.rs`), versión 11 ([E-308](../errores/E-308.md); 2026-12-23, escrito, sin probar en la máquina real). Las reglas son un descriptor; `restrict_self` hace con su copia una capa más del dominio del hilo (16 como mucho), que se hereda, sobrevive a `exec` y no se quita. Algo se permite si lo permiten todas las capas.
  - Archivos: los 17 derechos. Una regla sobre un directorio vale para todo lo que esté debajo, por cualquier montaje; sobre otra cosa, solo para ella. Lo que no está en el árbol (tuberías, `memfd`) no se restringe. Truncar y controlar aparatos se deciden al abrir y viajan con el descriptor.
  - Mover o enlazar entre directorios distintos pide siempre permiso (`EXDEV` si falta), y nada puede ganar derechos al moverse. Montar y desmontar dan `EPERM`.
  - Red: ligar y salir por puerto, TCP y UDP (`EACCES`). Enchufes abstractos y señales hacia fuera del dominio, `EPERM`.
  - Mirar dentro de otro proceso (`ptrace`, su memoria, `pidfd_getfd`, lo privado de `/proc`) solo hacia el mismo dominio o uno de más adentro.
  - Las banderas de registro se aceptan sin efecto: no hay auditoría.
- El setuid y setgid de un archivo valen para quien ya es root o abre el sudo al ejecutar `sudo` o `su` (`linux-sistema`, [E-309](../errores/E-309.md)); a los demás se les ignora.
- Espacios de nombres (`espacios.rs`), con `clone`, `clone3` y `unshare`: de usuario, de red y de comunicación. El de usuario da todas las capacidades sobre él y ninguna sobre la distribución; su mapa admite un solo renglón, el de quien lo creó con su mismo número (los identificadores no se traducen), y `setuid` y `setgid` de un archivo no valen dentro. Con él, `chroot` sin ser root.
- Los demás espacios dan `EPERM`. `unshare(CLONE_NEWPID)` se acepta, pero después crear un proceso da `ENOMEM`, como en uno cuyo primer proceso ya murió. `setns` no entra en ninguno.
- `Ctrl+T` en una terminal en modo canónico escribe en ella qué hace cada proceso de su sesión (`informe.rs`): la llamada en que está su hilo principal, desde cuándo y sobre qué descriptores, cuántos hilos hay en cada llamada, qué tiene en la pantalla y qué llamadas pidió que no existen.
- Lo que no existe contesta como un Linux sin eso: `CLONE_INTO_CGROUP` `EOPNOTSUPP`, `MAP_HUGETLB` `ENOMEM`, elegir el número de un proceso `EPERM`, `kcmp` de epoll `EOPNOTSUPP`.
- `rseq` se registra con `cpu_id` sin iniciar: el núcleo no dice cuándo cambia de procesador a un hilo, y así las bibliotecas toman su camino normal. Una sección marcada se aborta si la corta una señal o una expulsión.

**Mediciones** ([medicion](medicion.md), opción de arranque `medir`): cuánto tarda cada llamada de Linux y cada traída de memoria, cada llamada de más de 5 ms que no sea de esperar, y qué programa corre en cada proceso.

## Se toca libremente
Los topes y el azar de `carga` y `zonas`, lo que `prctl` solo guarda y devuelve, los errores de lo que no existe.

## No tocar sin revisar
- `copiar`: devuelve cuántos bytes pudo, exacto; `leer_cadena` y los `iovec` dependen de eso.
- `confirmar` y `relevar`: desde que se arranca el hilo nuevo, el viejo no vuelve a tocar el `Hilo`.
- `salir_hilo`: primero lo que toca memoria del programa (`limpiar_tid`, lista robusta), después soltar la memoria, después los descriptores y al final salir de las tablas.
- `landlock.rs`: se comprueba lo que ya se sostiene abierto, y se usa eso mismo; comprobar una ruta y después volver a resolverla deja cambiarla en medio.
- `correr_una`: la copia de la instrucción corrige `rip`, la dirección que deja un `call` y los registros que presta.

## Dónde tener más cuidado
- `informe::empezar` corre en cada llamada y lee el reloj, que sin TSC confiable es otra entrada al núcleo. Las de `INMEDIATAS` (la hora, la identidad, `sched_yield`) no lo leen y se muestran como recién empezadas: ahí solo va una que nunca espere (2026-12-23, sin probar en la máquina real).
- `exec` lee de una vez hasta 4096 bytes del principio (`PRINCIPIO`) y de ahí saca la tabla de segmentos y la ruta del intérprete si caen dentro; qué es el archivo se decide con los primeros 256 (`CABECERA`). El archivo se mapea con su primer segmento y los demás usan el mismo `Objeto` (`Pedido::objeto`), menos el que tenga los permisos del anterior, que lo pide aparte para seguir siendo otra zona en `/proc/PID/maps` (2026-12-23, sin probar en la máquina real).
- Quien crea un hilo vuelve a mirar `saliendo` y `ejecutando` después de ponerlo en la lista: el que los cuenta pudo no verlo.
- `EspacioLinux::entrar` y `salir` cuentan los hilos; con el último se vacía la zona de huéspedes, aunque `/proc` tenga todavía el objeto.
- No se pregunta el tamaño de un archivo ni se suelta uno con el candado de las zonas tomado: puede contestar otra pieza.
- Un archivo mapeado que creció se vuelve a mapear en el fallo; antes de eso, pasar de su fin da `SIGBUS`.
- La tabla de descriptores compartida se separa sin cerrar nada (`separar_descriptores`): cerrar soltaría los candados de archivo del proceso.

- `Credenciales::puede` es siempre sobre la distribución y dentro de un espacio de usuario da falso; solo lo que es del propio espacio pregunta `puede_en_su_espacio`. Cambiar una por otra deja que un programa aislado mande fuera.
- Quien mira dentro de otro proceso (`ptrace`, su memoria, lo privado de `/proc`) pasa también por `espacios::alcanza` y `landlock::alcanza`.

## Pruebas
Ninguna automática todavía; se prueba con los programas de una distribución.
