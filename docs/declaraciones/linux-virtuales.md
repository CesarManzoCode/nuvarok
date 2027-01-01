---
id: linux-virtuales
tipo: declaracion
capa: personalidad
codigo: usuario/linux/src/archivos/virtuales.rs, usuario/linux/src/archivos/virtuales/
depende_de: [biblioteca, estadisticas, sistema, entorno, comun, linux-pantalla, linux-eventos, linux-terminal, linux-red]
decisiones: [D-031, D-035, D-044]
errores: [E-313, E-314, E-317, E-442, E-447, E-448, E-480, E-484, E-486]
zonas_protegidas:
  - ruta: usuario/linux/src/archivos/virtuales/procesos.rs#Quien
    huella: ""
    motivo: "Los nodos guardan números de proceso e hilo, nunca referencias: con referencias, un /proc abierto retendría procesos terminados y sus descriptores."
---

# linux-virtuales

## Qué hace y qué promete
`/proc`, `/sys`, `/dev`, `/run/udev` y `cgroup2` de la personalidad:
`raiz_proc(vista)` (el espacio de procesos cuyos números muestra), `raiz_sys()`,
`raiz_dev()`, `raiz_udev()` y `raiz_cgroup()`. Los árboles son los mismos para todas las distribuciones; lo que
muestran depende del hilo que pregunta.

- `motor.rs`: el único tipo de nodo. El texto se genera al leer desde la
  posición 0 (y se conserva para las lecturas siguientes). Permisos por dueño;
  lo privado de un proceso pide ser él, su usuario o `CAP_SYS_PTRACE`.
  Los enlaces de una carpeta son 2 más las carpetas que tiene (`Carpeta::carpetas`): con los de `task` los programas cuentan
  sus hilos ([E-313](../errores/E-313.md)).
- Solo se puede escribir lo que tiene efecto (`comm`, `oom_score_adj`,
  `loginuid`, `uid_map`, `gid_map`, `setgroups`, `timens_offsets`,
  `kernel/hostname`, `kernel/domainname`, `kernel/yama/ptrace_scope`); lo demás es de solo lectura.
- `maquina.rs`: las cifras de la máquina salen del recurso `Estadisticas`, que
  llega en el mensaje inicial (`papel::RECURSO`, nombre `estadisticas`) y se
  toma con `tomar_recursos`. Sin él, los archivos que lo necesitan dan `EIO` y
  se dice una vez.
- Lo que Nuvarok no mide no se inventa: la carga de `loadavg` es la de ahora en
  los tres plazos; `interrupts` da totales por CPU y por aparato sin repartir;
  no hay intercambio ni fuentes de energía que listar;
  `power/state` va vacío; `read_bytes` y `write_bytes` de `io` son 0.
- `/proc/<pid>/ns` tiene los ocho espacios, que se abren, se preguntan con sus
  `ioctl` y sirven para `setns` ([E-314](../errores/E-314.md); 2026-12-24, escrito, sin probar en la máquina real).
  `unprivileged_userns_clone` dice 1 y `max_user_namespaces`, 63459.
- `/proc/<pid>` abierta sirve de `pidfd` para `pidfd_send_signal` ([E-484](../errores/E-484.md)), su `cwd` dice « (deleted)» si la carpeta ya no está
  ([E-486](../errores/E-486.md)) y su dueño escribe `coredump_filter`, que se hereda (2026-12-31, escrito, sin probar en la máquina real).
- De cada proceso (2026-12-31, escrito, sin probar en la máquina real): `sched`, sin separar cambios voluntarios de forzados; `syscall`, que solo sabe decir `running` y si no da `EAGAIN`; `pagemap`, sin
  número de marco, donde «presente» es que está en memoria aunque el proceso no la haya tocado. `/sys/devices/system/clocksource` dice `tsc` solo si el núcleo lo da por bueno.
- Falta: `stack` y `clear_refs` de un proceso.
- No están `/dev/fuse`, `/dev/kvm`, `/dev/net/tun`, `/dev/loop-control`, `/dev/uinput` ni `/dev/rtc0`.
- Falta: `/proc/<pid>/net` es la red de quien lee, no la de `<pid>`; `cgroup2`
  solo tiene la raíz.
- `uno.rs`: `/proc/1` ([E-447](../errores/E-447.md); probado en la máquina real el 2026-12-31).
- `vivos.rs`: los aparatos de la máquina ([E-448](../errores/E-448.md); probado en la máquina real el 2026-12-31, menos `dmi`): PCI,
  USB, discos y particiones, gráficas y monitores, sensores y `dmi`, con sus fichas de `udev`, `/proc/partitions` y
  `/proc/diskstats`. PCI y la temperatura del procesador salen de las estadísticas del núcleo; lo demás, de
  `sistema::orden::APARATOS`. Un disco conserva su nombre (`sda`, `nvme0n1`) mientras siga conectado.
- `Mezcla` junta en una carpeta de `/sys` lo fijo y lo vivo: solo se pregunta por los aparatos al listarla o al buscar algo
  que no está en lo fijo, para que leer `/sys/devices/system/cpu` no espere a un disco.
- Lo que falta de los aparatos de la máquina:
  - En `/dev` no están los discos, los USB ni las gráficas: abrir `/dev/sda` o `/dev/bus/usb/…` da `ENOENT`, y
    `/sys/class/drm/card*` no lleva `dev`.
  - `config` de PCI da los 64 bytes de la cabecera, no las capacidades; no hay `driver`, `rom` ni velocidad del enlace, y la
    ROM sale en ceros en `resource`.
  - `stat` y `diskstats` solo cuentan sectores, de discos enteros; las demás cuentas van en 0, y todas en los que atiende `usb`.
  - Solo particiones GPT. No se dice qué sistema de archivos tiene cada una (`lsblk -f` lo deja vacío).
  - En la máquina de César `dmi` no aparece ([E-480](../errores/E-480.md)).
  - `dmi` no tiene las series ni el identificador del equipo.
  - No hay avisos de `uevent` al conectar algo: aparece al volver a mirar.
- `/proc/sysvipc` sale de `eventos::proc_sysvipc`, según la distribución.
- Abrir `/proc/<pid>/fd/N` de algo sin ruta: una tubería da otro extremo, una
  terminal se vuelve a abrir, un socket y los descriptores anónimos dan `ENXIO`.
- `aparatos.rs` es la única lista de aparatos: los de `APARATOS` (la clase sale
  del nombre y del mayor), la tarjeta de sonido, la temperatura y las
  interfaces (los de la máquina, en `vivos.rs`). De ella salen `/sys/devices` (con `uevent`, `subsystem`, `dev`),
  `class`, `bus`, `dev/char` y `udev.rs`. Hoy no hay aparatos de entrada.
- `udev.rs`: sin demonio ni `control`; `data/` y `tags/seat/` para lo que lee
  `libudev`. Las interfaces van como `n<número>`.
- `asound.rs`: `/proc/asound`, solo si hay tarjeta; los flujos se preguntan con
  `sonido::informe`.
- `/dev/kmsg` es el registro de lo que los programas escriben en él, no el del
  núcleo.
- `/sys/class/net` (la del espacio de red de quien lee, [E-442](../errores/E-442.md)): nombres y contadores de `red::proc_net("dev")`; los
  atributos (`address`, `mtu`…) de `red::proc_net("sys/<interfaz>/<nombre>")`,
  y los que `red` no dé no aparecen.

## Se toca libremente
Qué archivos hay y su texto; la tabla de `sysctl.rs`; las banderas de CPU.

## No tocar sin revisar
`procesos.rs#Quien`: guardar `Arc<Proceso>` o `Arc<Hilo>` en un nodo retiene
procesos terminados y puede cerrar un ciclo con su tabla de descriptores.

## Dónde tener más cuidado
- Un generador puede correr mientras el lector tiene tomada la posición de su
  descriptor: nada de aquí espera por la posición de un `Abierto`.
- Ningún candado queda tomado al copiar a la memoria del programa.
- `/sys` y `/proc/asound` se arman al montar: la tarjeta se registra antes
  (`sonido::arrancar`). Un aparato registrado después no aparece en `/sys`.
- Depende de otras partes: `EspacioLinux::{mapas, cuentas, leer_ajena,
  escribir_ajena}`, `rutas::resolver`, `Terminal::{numero, grupo_frente}`,
  `Proceso::{auxv, ejecutable, argumentos, entorno}`.

## Pruebas
Ninguna escrita.
