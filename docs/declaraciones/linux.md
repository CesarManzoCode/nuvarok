---
id: linux
tipo: declaracion
capa: personalidad
codigo: usuario/linux/src/main.rs, usuario/linux/src/servicio.rs, usuario/linux/src/mundo.rs, usuario/linux/src/aplicaciones.rs, usuario/linux/src/contexto.rs, usuario/linux/src/despacho.rs, usuario/linux/src/espera.rs, usuario/linux/src/reactor.rs, usuario/linux/src/archivo.rs, usuario/linux/src/descriptores.rs, usuario/linux/src/usuario.rs, usuario/linux/src/errno.rs
depende_de: [avisos, llamadas, biblioteca, entorno, sistema, ancla, archivos, usuarios, configuracion, distribuciones, linux-procesos, linux-senales, linux-archivos, linux-virtuales, linux-eventos, linux-terminal, linux-red, linux-sistema, linux-pantalla]
decisiones: [D-011, D-016, D-017, D-020, D-021, D-022, D-028, D-029, D-031, D-034, D-035, D-044, D-054, D-057, D-058, D-060]
errores: [E-265, E-278, E-288, E-309, E-319, E-446]
zonas_protegidas:
  - ruta: usuario/linux/src/servicio.rs#ejecutar
    huella: ""
    motivo: Decide si un programa corre como root (de su distribución con el sudo, de la máquina con el super sudo) o como la persona.
  - ruta: usuario/linux/src/servicio.rs#al_morir
    huella: ""
    motivo: Tras un pánico la memoria compartida quedó a medias; ningún programa puede seguir sobre ella.
  - ruta: usuario/linux/src/usuario.rs
    huella: ""
    motivo: Única puerta a la memoria de los programas.
---

# linux

## Qué hace y qué promete
`linux.elf` corre los programas de Linux tal cual: atiende sus llamadas al sistema con lo que dan el núcleo y los servicios.
Nada de Linux vive fuera de aquí y de `distribuciones` (D-021, D-031, D-054).

- Es una personalidad que el usuario elige (P-13, `sistema.personalidad`); si no la elige, no se carga.
- Una instancia por sesión, que `sistema` lanza cuando hace falta y vuelve a lanzar si murió. Recibe el
  grupo de la sesión (`papel::GRUPO_RAIZ`), del que saca uno propio para sus programas, y el recurso «estadisticas».
- Toda la personalidad es la zona anfitriona de un proceso con huésped. Cada espacio de memoria de Linux es otro proceso del
  núcleo que comparte esa zona y la tabla de manijas (I-011); cada hilo de Linux es un hilo del núcleo.
- `servicio`: las órdenes de `entorno::linux` (ejecutar, buscar, listar aplicaciones, completar, releer, estrenar). Cada trabajo
  tiene su hilo; al cerrarse su canal se cuelga su grupo (`SIGHUP`).
- `mundo`: una distribución (`/linux/<id>/`) con sus montajes, sus cuentas y su idioma. La persona aparece en
  `/etc/passwd` y `/etc/group` con lo suyo superpuesto. Solo corre lo de una distribución cuyo `.conf` dice que está
  lista.
- `ESTRENAR` la pide `distribuciones` al terminar de instalar ([D-057](../decisiones/D-057.md)), con una conexión que es root solo ahí:
  escribe las cuentas, corre las órdenes de `al_estrenar` y prueba que el gestor de paquetes conteste `--version` como la
  persona. Lo que falte se intenta la primera vez que alguien llega como root. Las hechas se anotan en
  `/linux/<id>/var/lib/nuvarok/estrenadas`; en un `.conf` viejo pueden estar como `estrenada`.
- Las personas se ven en `/home`, la distribución en `/` y el resto de Nuvarok en `/nuvarok`: todas comparten los archivos
  del usuario y la pantalla (D-044).
- Quien llega con el sudo es root de esa distribución y en lo demás es la persona; con el super sudo levantado, root en
  toda la máquina; si no, es la persona ([D-058](../decisiones/D-058.md)). El sudo dura lo que el trabajo: lo que deje corriendo pierde el acceso
  a los archivos al terminar. La guarda de los varios gestores (D-028) la pone
  `distribuciones` con `ancla`.
- Un trabajo sin argumentos es la terminal de la persona: la shell que tiene en `/etc/passwd`, de entrada en la consola y
  corriente en una ventana ([D-060](../decisiones/D-060.md)). En cada distribución hay superpuesto un `/usr/local/bin/nuvarok` (probado en la máquina real el 2026-12-31).
- `despacho` reparte cada número a la parte que lo atiende. Lo que no existe contesta como un Linux que no lo tiene.
- `espera` y `reactor`: todo lo que se espera es una `Cola`; lo que avisa el núcleo llega a ellas por un solo puerto.

Lo que la personalidad dice en la terminal de un trabajo espera lugar hasta 30 s. ([E-288](../errores/E-288.md); 2026-12-23, escrito, sin probar en la máquina real).

**D-Bus** (`buses.rs`, [E-319](../errores/E-319.md); probado en la máquina real el 2026-12-31). La personalidad escucha en
`/run/dbus/system_bus_socket` y `/run/user/<uid>/bus` y, con la primera conexión, arranca el `dbus-daemon` de la distribución con
el socket ya abierto (`LISTEN_FDS`), como la persona. Si termina, lo arranca la conexión siguiente; si duró menos de 5 s, se cierran
las que esperaban. Sin `/usr/bin/dbus-daemon` no hay buses. A los programas de root no se les da el de la sesión.
- Avisos (`avisos.rs`; 2026-12-31; en la máquina real se probó poner, quitar y saber por qué se cerró, y falta elegir una acción): la personalidad entra al bus de la sesión como un programa más y atiende `org.freedesktop.Notifications`, sin quitárselo
  a quien ya lo tenga y dejando que otro lo tome. Pone, reemplaza y quita avisos del escritorio, y dice qué acción se eligió y por qué se cerró cada uno. El marcado se quita. Lo que llega es de
  programas cualesquiera: `avisos/codec.rs` comprueba cada largo antes de usarlo.
- Lo que falta de los avisos: la imagen que viene en el mensaje (`image-data`), los iconos que están en `/tmp` y `transient`.
- Lo que falta: el bus de la máquina no arranca servicios (contesta que no existen), porque los suyos piden root o systemd; y
  `dbus-broker` no se usa, porque necesita systemd.

**Archivos iniciales** (`esqueleto.rs`, [E-446](../errores/E-446.md); probado en la máquina real el 2026-12-31): lo de `/etc/skel`
se copia a la carpeta personal una vez por distribución, sin pisar nada; la marca queda en `~/.local/state/nuvarok/esqueleto/`.

## Se toca libremente
Los textos, el entorno de fábrica de un trabajo y cómo se buscan las aplicaciones.

## No tocar sin revisar
- `ejecutar`: root sale solo de la conexión con `ancla` que trae el trabajo, nunca de lo que diga el trabajo.
  La otra entrada es `sistema::sudo` (`linux-sistema`), que también pasa por `ancla`.
- `al_morir`: no toma candados ni pide memoria, y si el pánico fue en un hilo de un programa termina primero el proceso
  principal, porque el grupo se lleva también al hilo que lo pide.
- `usuario`: la memoria del programa puede desaparecer en cualquier momento; toda copia pasa por el reparo de fallos.

## Dónde tener más cuidado
- Lo que la personalidad escribe por su cuenta en la terminal acaba en `\r\n`: ahí `\n` solo baja
  ([E-278](../errores/E-278.md)).
- Todos los programas de la sesión comparten la memoria de la personalidad: un pánico los termina a todos. Con datos de
  un programa, cuentas comprobadas y ningún índice sin revisar.
- Nadie termina un proceso del núcleo desde fuera mientras la personalidad siga: se le pide al hilo que muera y él sale,
  para que no deje un candado tomado.
- No se duerme con un candado tomado (la excepción es la posición de un abierto).
- El estado vectorial es el del programa: la personalidad se compila sin esos registros. Lo que decide permisos de
  memoria lo separa el núcleo (E-249).

## Pruebas
La sección «linux» de `inicio`. En la máquina real (dicho por César el 2026-12-29), con Arch: git 2.98.0 y Claude Code 2.1.358
se instalaron y funcionan, y Claude Code corrió git sobre un repositorio; desde el navegador se usó Claude y se le envió un archivo.
