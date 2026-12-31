---
id: linux-sistema
tipo: declaracion
capa: personalidad
codigo: usuario/linux/src/sistema.rs, usuario/linux/src/sistema/, usuario/linux/src/procesos/planificacion.rs
depende_de: [biblioteca, comun, archivos, entorno, configuracion, sistema, ancla]
decisiones: [D-016, D-021, D-031, D-044, D-058]
errores: [E-309, E-312, E-314]
zonas_protegidas:
  - ruta: usuario/linux/src/sistema/sudo.rs#elevar
    huella: ""
    motivo: Decide qué programa de la persona llega a ser root de la distribución.
  - ruta: usuario/linux/src/sistema/identidad.rs#conectar
    huella: ""
    motivo: Decide con qué identidad se llega a los archivos.
  - ruta: usuario/linux/src/sistema/vdso.rs#global_asm
    huella: ""
    motivo: Corre dentro de cada programa y depende de la forma de PaginaTiempo.
---

# linux-sistema

## Qué hace y qué promete
- Credenciales de cada hilo con las reglas de Linux (uid, gid, grupos, capacidades). La conexión con `archivos` de `Credenciales` lleva siempre la identidad de `fsuid`, `fsgid` y grupos: con la del dueño se sacan las demás (una por identidad, mientras viva la del dueño); sin ella solo existe la de la persona.
- `sudo.rs`: al ejecutar el `sudo` o el `su` de la distribución se pide en la terminal de control la contraseña de la persona (en la
  sesión del dueño, la clave del super sudo), hasta tres veces, y `ancla` da root solo en esa distribución ([E-309](../errores/E-309.md)). Se recuerda
  5 minutos desde el último uso en esa terminal y sesión; `sudo -k` lo olvida y `sudo -n` no pregunta. `sudo` sigue sabiendo quién lo
  llamó; `su` corre como si lo llamara root. Para que el `sudo` no pregunte otra vez se escribe `/etc/sudoers.d/nuvarok`. Sin terminal,
  con `no_new_privs`, seguido por otro programa o en un espacio de usuario, el setuid se ignora (2026-12-24, escrito, sin probar en la máquina real).
- `energia.rs`: `reboot`, `poweroff`, `halt` y `shutdown` superpuestos en `/usr/local/bin`, porque los de la distribución le hablan a
  systemd; escriben en `/dev/nuvarok-energia` y `sistema` comprueba el derecho de la persona. `reboot(2)` hace lo mismo con
  `CAP_SYS_BOOT`. Desde un espacio de usuario no se puede ([E-312](../errores/E-312.md); `reboot` y `poweroff`, probados en la
  máquina real, dicho por César el 2026-12-31).
- El nombre de la máquina y el del dominio son del espacio de nombres del hilo; en uno propio se cambian con `sethostname` y
  `setdomainname`. Los usuarios y grupos que se dan o se reciben se traducen con el mapa del espacio de usuario ([E-314](../errores/E-314.md); 2026-12-24, escrito, sin probar en la máquina real).
- Tiempo, esperas, límites, uso de recursos, nombre de la máquina y azar. Lo administrativo que Nuvarok no da a Linux contesta el error de un Linux sin permiso (`EPERM`) o sin esa parte (`ENOSYS`, `EOPNOTSUPP`). La hora de la máquina y el registro del núcleo no se tocan desde Linux.
- vDSO propio (`__vdso_*`, `LINUX_2.6`) con la página de tiempo del núcleo; sin TSC confiable hace la llamada.
- Prioridades, políticas y afinidad puestas en el hilo del núcleo. `SCHED_DEADLINE` corre como FIFO 99; `ioprio` se guarda y se devuelve, el núcleo no ordena la entrada y salida.

## Se toca libremente
Los valores informativos (`uname`, `sysinfo`, `adjtimex`) y los errores de lo administrativo.

## No tocar sin revisar
- `conectar`: una identidad de más o una caché mal indexada da archivos ajenos.
- `elevar`: solo vale el archivo de la raíz de la distribución, de root y setuid. La conexión con `ancla` vive en `Credenciales::sudo`: al soltarse la última, `ancla` retira los permisos.
- El vDSO: el código se copia en bloque y solo puede referirse a sí mismo y a la página que está 0x2000 bytes atrás; la manija que se mapea no permite escribir.

## Dónde tener más cuidado
- El núcleo no hereda prioridad ni afinidad: quien crea un hilo llama a `planificacion::heredar`, y quien le pone hilo del núcleo (también en `exec`), a `planificacion::aplicar`.
- No se llama a un servicio con el candado de la sesión tomado.

## Pruebas
Ninguna automática todavía; se prueba con los programas de una distribución.
