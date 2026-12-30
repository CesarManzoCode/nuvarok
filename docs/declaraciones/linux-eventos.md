---
id: linux-eventos
tipo: declaracion
capa: personalidad
codigo: usuario/linux/src/eventos.rs
depende_de: [biblioteca]
decisiones: [D-016, D-017, D-021, D-031, D-035, D-044, D-054]
errores: [E-263, E-314, E-462]
zonas_protegidas:
  - ruta: usuario/linux/src/eventos/epoll.rs#cosechar
    huella: ""
    motivo: "No perder avisos entre hilos y que esperar cueste lo listo."
---

# linux-eventos

## Qué hace y qué promete
Esperas y comunicación entre procesos de Linux dentro de `linux.elf`
(`usuario/linux/src/eventos/`): tuberías y FIFO con `splice`, `tee` y
`vmsplice`; `poll`, `select` y `epoll`; `eventfd`, `timerfd`, `signalfd`,
`pidfd`, `inotify`, `memfd_create`; AIO; memoria, semáforos y mensajes de
System V y colas POSIX, separados por distribución (`Mundo`) y por espacio de
comunicación (`CLONE_NEWIPC`). `fanotify` da
`EPERM` e `io_uring` `ENOSYS`.

Las demás partes tienen que llamar: `abrir_fifo` y `reabrir_tubo` (archivos),
`avisos_archivos::avisar` tras cada cambio, `pidfd` y `proceso_de`,
`al_morir` (al terminar un proceso), `al_soltar_espacio` (al salir o hacer
`exec`), `al_copiar_espacio` (`fork`), `al_desmapear` (`munmap`) y
`proc_sysvipc` (`/proc/sysvipc`).

`avisar` recibe el montaje: las vigilancias de `inotify` son por lo que hay
dentro del sistema de archivos (`Montaje::clave`), así que un cambio en lo
compartido (`/home`, `/nuvarok`) avisa a todas las distribuciones (E-263) y a
todos los montajes que lo muestran ([E-314](../errores/E-314.md); 2026-12-24, escrito, sin probar en la máquina real).
Los usuarios de System V y de las colas POSIX se traducen con el mapa del espacio
de usuario.

Al abrir una FIFO se espera al otro lado; una tubería de `pipe`, reabierta por `/dev/fd/N`,
`/proc/self/fd/N` o `/dev/stdin`, no espera nunca (`Tubo::con_nombre`, [E-462](../errores/E-462.md); 2026-12-30, sin
probar en la máquina real).

Límites conocidos:
- `mq_notify` con `SIGEV_THREAD` da `ENOSYS` (pide netlink).
- `EPOLLEXCLUSIVE` se valida pero despierta a todos.

## Se toca libremente
Límites, textos de `/proc` y órdenes nuevas de `ctl`.

## No tocar sin revisar
`cosechar`: el interés sale de la lista antes de mirar su archivo, para que un
aviso simultáneo lo vuelva a meter.

## Dónde tener más cuidado
- `poll` y `select` miran primero los archivos y solo arman las colas si van a
  dormir (`sondeo::sondear`, `esperar_mirado`). Un plazo de cero o menos es
  `base::VENCIDO` y no lee el reloj: se compara con `ya_vencio`, y nadie puede
  tomarlo como la hora en que se pidió (2026-12-23, sin probar en la máquina
  real).
- `Cola::despertar` llama a `Interes::avisar` y `Sondeo::avisar` en el hilo que
  avisa: no pueden consultar el archivo ni dormir.
- Las colas de `signalfd` son las señales de quien mira (`base::colas_de`), no
  `Archivo::colas`.
- Ninguna copia de la memoria del programa puede dejar un tubo a medias: lo que
  no se entregó se devuelve.

## Pruebas
`prueba-linux eventos`: tuberías (también reabiertas), `epoll`, `eventfd`, `timerfd` y `signalfd`.
