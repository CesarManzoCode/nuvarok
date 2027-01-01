---
id: linux-red
tipo: declaracion
capa: personalidad
codigo: usuario/linux/src/red.rs y usuario/linux/src/red/
depende_de: [linux, linux-procesos, red, biblioteca]
decisiones: [D-011, D-016, D-017, D-022, D-029, D-031, D-035, D-054]
errores: [E-308, E-314, E-316, E-442, E-485]
zonas_protegidas:
  - ruta: usuario/linux/src/red/unix.rs#recolectar
    huella: ""
    motivo: "Vacía las colas de sockets que solo se nombran entre sí desde mensajes sin recibir. Si cuenta de menos una referencia de fuera, borra los datos de un socket que un programa todavía usa."
---

# linux-red

## Qué hace y qué promete
Las llamadas de sockets de Linux (`red::atender`) y los archivos de `/proc/net`
y `resolv.conf`. Los errores son los que da Linux.

- **Internet** (`inet/`): TCP, UDP y sockets de ping sobre el servicio
  [red](red.md), alcanzado por `contexto().red`. Sin ese canal dan `ENETDOWN`.
  Los sockets crudos y `AF_PACKET` dan `EPERM`. `connect` sin espera da
  `EINPROGRESS` y deja el resultado en `SO_ERROR`. Lo que llega lo mueve el
  reactor a una cola propia, así que `poll`, `MSG_PEEK` y los plazos son exactos.
  Las opciones que el servicio tiene (sin retraso, keepalive, búferes, TTL,
  grupos, atadura a interfaz) actúan; las que solo afinan se guardan y se
  devuelven; las demás dan `ENOPROTOOPT`.
- **Locales** (`unix.rs`): flujo, datagrama y paquetes en orden, con nodo en el
  árbol, nombre abstracto (por distribución; los que empiezan con `nuvarok` son
  de todas) o sin nombre; `SCM_RIGHTS`, credenciales, `SO_PEERCRED`,
  `SO_PEERPIDFD`. Funcionan sin el servicio de red.
- **Netlink** (`netlink.rs`): `NETLINK_ROUTE` de consulta (enlaces, direcciones,
  rutas y vecinos, con sus volcados y avisos de cambios); cambiar la red de
  la distribución por aquí da `EPERM`. `KOBJECT_UEVENT` no avisa nada. Las demás familias,
  `EPROTONOSUPPORT`.
- **Espacio de red aparte** (`CLONE_NEWNET`, `aislado.rs`;
  [E-442](../errores/E-442.md); lo que usa `bwrap`, probado en la máquina real con Brave, 2026-12-29; TCP y UDP dentro, sin probar):
  solo `lo`, que empieza apagada y sin direcciones. Encenderla le pone
  127.0.0.1/8 (si no tiene otra IPv4) y ::1. Con `CAP_NET_ADMIN` sobre su dueño
  se cambia por netlink (`RTM_NEWLINK`, `RTM_SETLINK`, `RTM_NEWADDR`,
  `RTM_DELADDR`) y por ioctl (`SIOCSIFFLAGS`, `ADDR`, `NETMASK`, `MTU`). Hay TCP
  y UDP dentro del espacio, sin pasar por el servicio; lo que no es de `lo` da
  `ENETUNREACH`. `/proc/net` y `/sys/class/net` muestran el espacio de quien
  lee, y los nombres abstractos y los puertos de netlink son propios. Un socket
  sigue siendo del espacio donde se creó (`Comun::red`). Tiene dueño y se entra en él
  con `setns` ([linux-procesos](linux-procesos.md), [E-314](../errores/E-314.md); 2026-12-24, escrito, sin probar en la máquina real).
- **Landlock** ([linux-procesos](linux-procesos.md)): se comprueba el puerto al
  ligar, conectar y mandar datagramas con destino, y de los locales, quién creó
  el enchufe al que se le habla (`Comun::dominio_creador`)
  ([E-308](../errores/E-308.md); 2026-12-23, escrito, sin probar en la máquina
  real).
- **Filtros** (`filtro.rs`, [E-316](../errores/E-316.md); 2026-12-24, escrito, sin probar en la máquina real): `SO_ATTACH_FILTER`,
  `SO_DETACH_FILTER` y `SO_LOCK_FILTER` con BPF clásico, en netlink, locales de datagramas o paquetes, UDP (con su cabecera
  delante) y ecos. En los locales de flujo se guarda sin efecto, como en Linux.
- **Interfaces** (`interfaces.rs`): `lo` es la 1 y las demás su id más 1; los
  ioctl `SIOCGIF*`.
- **Para la personalidad misma**: `escuchar_interno(mundo, ruta)` da una
  `Escucha` cuyas `ConexionInterna` leen y escriben con descriptores sin ser un
  proceso de Linux, con una `Cola` que despierta. Conectar funciona por la ruta
  aunque no haya nodo; `crear_nodos_internos(hilo)` pone los nodos.

**Ver las conexiones** (`netlink/diag.rs`, [E-485](../errores/E-485.md); 2026-12-31, escrito, sin probar en la máquina real): `NETLINK_SOCK_DIAG` lista TCP, UDP y locales, con filtro, para
`ss`. Lo que falta: cerrar una conexión ajena (`SOCK_DESTROY`), la forma vieja (`TCPDIAG_GETSOCK`), el nodo de los locales, las que esperan en `TIME_WAIT`, lo detallado de TCP en otro espacio de
red y filtrar por aparato, marca o `cgroup`. `ip rule` y `tc qdisc` dan `EOPNOTSUPP`.

Lo que falta de los filtros: en TCP dan `ENOPROTOOPT` (los segmentos los ve el servicio); leerlo con `getsockopt`,
`ENOPROTOOPT`; los que miran cabeceras de red o de enlace o atributos de netlink, `EINVAL`; `SO_ATTACH_BPF`, `ENOPROTOOPT`.

Lo que falta de un espacio de red aparte: crear otras interfaces (`veth`, `dummy`), cambiarle el nombre a `lo`, y rutas y
vecinos por netlink, `EOPNOTSUPP`; grupos de difusión, `ENODEV`; sockets de ping, `EACCES`, y crudos, `EPERM`.
`/proc/net/snmp` no es por espacio.

`IP_RETOPTS` (que pide `ping`) y `IP_RECVOPTS` se aceptan, pero las opciones de los paquetes recibidos no se entregan.

No hay: datos urgentes (`MSG_OOB`), cola de errores (`MSG_ERRQUEUE`, `IP_RECVERR`),
segmentación UDP, TLS en el transporte ni otro control de congestión que el del
servicio.

## Se toca libremente
- Los textos de `/proc/net`.
- Qué opciones de afinar se aceptan y sus valores por omisión.
- Los límites de colas, ecos y descriptores en vuelo.

## No tocar sin revisar
- `unix.rs#recolectar`: ver la zona protegida.

## Dónde tener más cuidado
- **Nunca dos candados de `Buzon` a la vez** y nunca soltar un descriptor con un
  candado tomado: cerrar un socket toma los de su par.
- **El candado de `EspacioRed::lazo` va antes que el de `Comun::op`**, nunca al
  revés, y no se avisa por netlink (`netlink::cambio`) con él tomado.
- **El reactor entrega las respuestas y los datos**: un observador no puede
  esperar al servicio.
- **Puertos y nombres son de la sesión**: el choque de puertos TCP se mira aquí
  antes de ligar; el definitivo lo decide el servicio al escuchar o conectar.
- Los sockets de la personalidad se conocen por el lugar de su ruta
  (`interno_en`), así que se llega a ellos por un enlazado de su carpeta en otro
  espacio de montajes. Con la raíz o los montajes cambiados, una ruta que no se
  resuelve no llega.
- En la máquina real, Firefox en Debian hizo una búsqueda (dicho por César el
  2026-12-23). Lo demás no se ha comprobado por separado.

## Pruebas
No tiene.
